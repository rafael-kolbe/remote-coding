// The chat's DOM: the panel beside the screen, the folder picker and the
// list of messages. The rules (what each event does to the chat) live in
// chat.ts, tested; this only draws them and sends what the person does.

import {
  type ChatState,
  type Entry,
  MODE_LABELS,
  applyEvent,
  folderName,
  initialChat,
  sessionDate,
  waiting,
} from "./chat";
import { type Block, type Inline, parseMarkdown } from "./markdown";
import type { ChatCommand } from "./protocol/ChatCommand";
import type { ChatEvent } from "./protocol/ChatEvent";
import type { ChatMode } from "./protocol/ChatMode";
import type { SessionSummary } from "./protocol/SessionSummary";
import { Dictation, browserRecognition } from "./voice";

export interface ChatView {
  /** An event from the PC. */
  handle(event: ChatEvent): void;
}

export interface ChatHooks {
  /** Sends a chat command; false when it could not go (no connection,
   * control off), which the caller already told the person. */
  send(command: ChatCommand): boolean;
  /** The panel opened or closed: the screen's room changed. */
  layoutChanged(): void;
  /** A short message over the screen. */
  showError(message: string): void;
}

/** How close to the bottom of the list still counts as reading the end:
 * new text then scrolls into view; further up, the person is reading back. */
const FOLLOW_PX = 48;

function byId<T extends HTMLElement>(id: string, type: new () => T): T {
  const found = document.getElementById(id);
  if (!(found instanceof type)) throw new Error(`#${id} missing`);
  return found;
}

/** Elements for Markdown read by markdown.ts: text nodes only, never HTML. */
function inlineNodes(pieces: Inline[]): Node[] {
  return pieces.map((piece) => {
    switch (piece.kind) {
      case "text":
        return document.createTextNode(piece.text);
      case "code": {
        const code = document.createElement("code");
        code.textContent = piece.text;
        return code;
      }
      case "strong":
      case "em": {
        const element = document.createElement(piece.kind);
        element.append(...inlineNodes(piece.children));
        return element;
      }
      case "link": {
        const link = document.createElement("a");
        link.href = piece.href;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        link.append(...inlineNodes(piece.children));
        return link;
      }
    }
  });
}

function blockElement(block: Block): HTMLElement {
  const filled = <K extends keyof HTMLElementTagNameMap>(tag: K, pieces: Inline[]): HTMLElementTagNameMap[K] => {
    const element = document.createElement(tag);
    element.append(...inlineNodes(pieces));
    return element;
  };
  switch (block.kind) {
    case "paragraph":
      return filled("p", block.content);
    case "heading":
      // Small headings: a chat bubble has no room for big ones.
      return filled(block.level <= 2 ? "h3" : "h4", block.content);
    case "quote":
      return filled("blockquote", block.content);
    case "list": {
      const list = document.createElement(block.ordered ? "ol" : "ul");
      for (const item of block.items) list.append(filled("li", item));
      return list;
    }
    case "code": {
      const pre = document.createElement("pre");
      const code = document.createElement("code");
      code.textContent = block.text;
      pre.append(code);
      return pre;
    }
    case "table": {
      // In its own box, which scrolls sideways when the table is wide.
      const box = document.createElement("div");
      box.className = "table";
      const table = document.createElement("table");
      const head = document.createElement("tr");
      for (const cell of block.head) head.append(filled("th", cell));
      table.createTHead().append(head);
      const body = table.createTBody();
      for (const row of block.rows) {
        const line = document.createElement("tr");
        for (const cell of row) line.append(filled("td", cell));
        body.append(line);
      }
      box.append(table);
      return box;
    }
  }
}

export function setupChat(hooks: ChatHooks): ChatView {
  const panel = byId("chat", HTMLElement);
  const toolbarButton = byId("chat-button", HTMLButtonElement);
  const folder = byId("chat-folder", HTMLSpanElement);
  const modeLabel = byId("chat-mode", HTMLSpanElement);
  const picker = byId("chat-picker", HTMLDivElement);
  const pickerPath = byId("picker-path", HTMLDivElement);
  const pickerList = byId("picker-list", HTMLDivElement);
  const pickerMode = byId("picker-mode", HTMLSelectElement);
  const pickerEnd = byId("picker-end", HTMLButtonElement);
  const pickerOpen = byId("picker-open", HTMLButtonElement);
  const pickerSessions = byId("picker-sessions", HTMLButtonElement);
  const log = byId("chat-log", HTMLDivElement);
  const form = byId("chat-form", HTMLFormElement);
  const input = byId("chat-input", HTMLTextAreaElement);
  const stop = byId("chat-stop", HTMLButtonElement);
  const mic = byId("chat-mic", HTMLButtonElement);

  let state: ChatState = initialChat();
  /** The entries drawn, and their elements, to redraw only what changed. */
  let drawn: Entry[] = [];
  let elements: HTMLElement[] = [];
  /** The folder the picker shows. */
  let pickerFolder: string | null = null;

  for (const [mode, label] of Object.entries(MODE_LABELS)) {
    pickerMode.add(new Option(label, mode));
  }

  function fitInput(): void {
    input.style.height = "";
    input.style.height = `${String(Math.min(input.scrollHeight, 120))}px`;
  }

  const recognition = browserRecognition();
  const dictation =
    recognition === null
      ? null
      : new Dictation(recognition, {
          read: () => input.value,
          write: (text) => {
            input.value = text;
            fitInput();
          },
          listening: (on) => {
            mic.classList.toggle("on", on);
            mic.setAttribute("aria-pressed", String(on));
          },
          failed: (message) => hooks.showError(message),
        });
  mic.hidden = dictation === null;
  mic.addEventListener("click", () => {
    if (dictation === null) return;
    if (dictation.active) dictation.stop();
    else dictation.start();
  });

  function setShown(shown: boolean): void {
    if (!shown) dictation?.stop();
    panel.hidden = !shown;
    document.body.classList.toggle("chatting", shown);
    toolbarButton.classList.toggle("on", shown);
    toolbarButton.setAttribute("aria-pressed", String(shown));
    hooks.layoutChanged();
    if (shown && !state.open) showPicker(true);
  }

  /** Shows the picker (the folders, or a folder's conversations when
   * `sessionsOf` is given), or the chat again. */
  function showPicker(shown: boolean, sessionsOf: string | null = null): void {
    picker.hidden = !shown;
    log.hidden = shown;
    form.hidden = shown;
    if (!shown) return;
    if (sessionsOf !== null) hooks.send({ op: "sessions", cwd: sessionsOf });
    else hooks.send({ op: "list_dirs", path: pickerFolder ?? state.cwd });
  }

  function pickerItem(label: string, onClick: () => void, className = "", detail = ""): void {
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    button.textContent = label;
    if (detail !== "") {
      const small = document.createElement("small");
      small.textContent = detail;
      button.append(small);
    }
    button.addEventListener("click", onClick);
    pickerList.append(button);
  }

  function pickerNote(text: string): void {
    const note = document.createElement("p");
    note.textContent = text;
    pickerList.append(note);
  }

  function drawPicker(path: string, parent: string | null, dirs: string[]): void {
    pickerFolder = path;
    pickerPath.textContent = path;
    pickerList.replaceChildren();
    const go = (target: string) => () => hooks.send({ op: "list_dirs", path: target });
    if (parent !== null) pickerItem("⬆ voltar", go(parent), "up");
    for (const name of dirs) pickerItem(`📁 ${name}`, go(`${path.replace(/\/$/, "")}/${name}`));
    if (dirs.length === 0) pickerNote("Nenhuma pasta aqui.");
    pickerOpen.textContent = "Abrir chat aqui";
    pickerSessions.hidden = false;
    pickerEnd.hidden = !state.open;
  }

  function drawSessions(cwd: string, sessions: SessionSummary[]): void {
    pickerFolder = cwd;
    pickerPath.textContent = `Conversas em ${cwd}`;
    pickerList.replaceChildren();
    pickerItem("⬆ pastas", () => hooks.send({ op: "list_dirs", path: cwd }), "up");
    const now = new Date();
    for (const session of sessions) {
      const current = state.open && session.id === state.sessionId;
      pickerItem(
        session.title,
        () => {
          if (current) showPicker(false);
          else hooks.send({ op: "open", cwd, mode: pickerMode.value as ChatMode, resume: session.id });
        },
        "session",
        current ? "aberta agora" : sessionDate(session.updated, now),
      );
    }
    if (sessions.length === 0) pickerNote("Nenhuma conversa nesta pasta.");
    pickerOpen.textContent = "Nova conversa";
    pickerSessions.hidden = true;
    pickerEnd.hidden = !state.open;
  }

  function entryElement(entry: Entry): HTMLElement {
    const box = document.createElement("div");
    box.className = `entry ${entry.kind}`;
    switch (entry.kind) {
      case "user":
        box.textContent = entry.text;
        break;
      case "claude":
        box.append(...parseMarkdown(entry.text).map(blockElement));
        break;
      case "tool":
        box.textContent = entry.summary === "" ? `🔧 ${entry.label}` : `🔧 ${entry.label}: ${entry.summary}`;
        break;
      case "note":
        box.textContent = entry.text;
        box.classList.toggle("error", entry.error);
        break;
      case "permission": {
        const what = document.createElement("p");
        what.textContent = `O Claude quer usar ${entry.label}${entry.summary === "" ? "" : `: ${entry.summary}`}`;
        box.append(what);
        if (entry.allowed === null) {
          const buttons = document.createElement("div");
          buttons.className = "answer";
          for (const [label, allow] of [
            ["Permitir", true],
            ["Negar", false],
          ] as const) {
            const button = document.createElement("button");
            button.type = "button";
            button.textContent = label;
            button.className = allow ? "allow" : "deny";
            button.addEventListener("click", () =>
              hooks.send({ op: "answer", request_id: entry.requestId, allow }),
            );
            buttons.append(button);
          }
          box.append(buttons);
        } else {
          const answered = document.createElement("p");
          answered.className = "answered";
          answered.textContent = entry.allowed ? "✓ Permitido" : "✗ Negado";
          box.append(answered);
        }
        break;
      }
    }
    return box;
  }

  function draw(): void {
    const following = log.scrollHeight - log.scrollTop - log.clientHeight < FOLLOW_PX;
    const entries = state.entries;
    // Entries are replaced, never changed in place: a different object is a
    // changed entry. A new chat replaces them all.
    for (let i = 0; i < entries.length; i++) {
      const entry = entries[i];
      if (entry === undefined || entry === drawn[i]) continue;
      const element = entryElement(entry);
      const old = elements[i];
      if (old === undefined) log.append(element);
      else old.replaceWith(element);
      elements[i] = element;
    }
    for (const extra of elements.splice(entries.length)) extra.remove();
    drawn = entries;
    if (following) log.scrollTop = log.scrollHeight;

    folder.textContent = state.cwd === null ? "Chat" : folderName(state.cwd);
    folder.title = state.cwd ?? "";
    modeLabel.textContent = state.mode === null ? "" : MODE_LABELS[state.mode];
    stop.hidden = !state.busy;
    toolbarButton.classList.toggle("alert", waiting(state) > 0);
  }

  toolbarButton.addEventListener("click", () => setShown(panel.hidden !== false));
  byId("chat-hide", HTMLButtonElement).addEventListener("click", () => setShown(false));
  byId("chat-folders", HTMLButtonElement).addEventListener("click", () => {
    // Back to the chat when one is open; the picker otherwise stays.
    showPicker(picker.hidden !== false || !state.open);
  });
  byId("chat-sessions", HTMLButtonElement).addEventListener("click", () => {
    const folderOfChat = state.cwd ?? pickerFolder;
    if (folderOfChat === null) showPicker(true);
    else showPicker(true, folderOfChat);
  });
  pickerSessions.addEventListener("click", () => {
    if (pickerFolder !== null) showPicker(true, pickerFolder);
  });
  pickerOpen.addEventListener("click", () => {
    if (pickerFolder === null) return;
    hooks.send({ op: "open", cwd: pickerFolder, mode: pickerMode.value as ChatMode, resume: null });
  });
  pickerEnd.addEventListener("click", () => hooks.send({ op: "close" }));
  stop.addEventListener("click", () => hooks.send({ op: "interrupt" }));

  function submit(): void {
    // What was heard so far goes; nothing said after it lands in the next message.
    dictation?.stop();
    const text = input.value.trim();
    if (text === "") return;
    if (!state.open) {
      hooks.showError("Nenhum chat aberto: escolha uma pasta.");
      return;
    }
    if (hooks.send({ op: "send", text })) {
      input.value = "";
      input.style.height = "";
    }
  }
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    submit();
  });
  // Enter sends, as in chat apps; Shift+Enter (a hardware keyboard) breaks the line.
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      submit();
    }
  });
  // Grows with the message, up to a few lines. Typing stops the dictation,
  // which would otherwise write over the fix (only typing fires "input").
  input.addEventListener("input", () => {
    dictation?.stop();
    fitInput();
  });

  return {
    handle(event) {
      if (event.kind === "dirs") {
        drawPicker(event.path, event.parent, event.dirs);
        return;
      }
      if (event.kind === "sessions") {
        drawSessions(event.cwd, event.sessions);
        return;
      }
      if (event.kind === "error") hooks.showError(event.message);
      if (event.kind === "closed" && event.reason !== null) hooks.showError(`Chat encerrado: ${event.reason}`);
      const wasOpen = state.open;
      state = applyEvent(state, event);
      if (event.kind === "opened") {
        drawn = [];
        elements = [];
        log.replaceChildren();
        // A chat just opened (from this phone or another): show it.
        if (!panel.hidden) showPicker(false);
      }
      if (wasOpen && !state.open && !panel.hidden) showPicker(true);
      draw();
    },
  };
}
