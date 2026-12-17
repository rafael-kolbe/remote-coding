// The chat's DOM: the panel beside the screen, the folder picker and the
// list of messages. The rules (what each event does to the chat) live in
// chat.ts, tested; this only draws them and sends what the person does.

import {
  type AccountView,
  type ChatState,
  type Entry,
  MODE_LABELS,
  accountView,
  modelLabel,
  applyEvent,
  folderName,
  initialChat,
  sessionDate,
  waiting,
} from "./chat";
import { type IconName, icon } from "./icons";
import { type Block, type Inline, parseMarkdown } from "./markdown";
import type { ChatCommand } from "./protocol/ChatCommand";
import type { ChatEvent } from "./protocol/ChatEvent";
import type { ChatMode } from "./protocol/ChatMode";
import type { SessionSummary } from "./protocol/SessionSummary";
import {
  Dictation,
  type Engine,
  Recording,
  browserRecognition,
  browserRecording,
  engineInUse,
  joinSpoken,
  toBase64,
} from "./voice";
import { Waveform, elapsed } from "./waveform";

export interface ChatView {
  /** An event from the PC. */
  handle(event: ChatEvent): void;
}

export interface ChatHooks {
  /** Sends a chat command; false when it could not go (no connection,
   * control off), which the caller already told the person. */
  send(command: ChatCommand): boolean;
  /** Sends a question the app asks on its own, saying nothing when it
   * cannot go. */
  ask(command: ChatCommand): void;
  /** The panel opened or closed: the screen's room changed. */
  layoutChanged(): void;
  /** A short message over the screen. */
  showError(message: string): void;
}

/** Where the mode of the last chat is kept: a new chat starts with it, and
 * the open chat's header is the one place it changes. */
const MODE_KEY = "chat-mode";

function lastMode(): ChatMode {
  return localStorage.getItem(MODE_KEY) === "auto" ? "auto" : "ask";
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
  const modeButton = byId("chat-mode", HTMLButtonElement);
  const modeLabel = byId("chat-mode-label", HTMLSpanElement);
  const picker = byId("chat-picker", HTMLDivElement);
  const pickerPath = byId("picker-path", HTMLDivElement);
  const pickerList = byId("picker-list", HTMLDivElement);
  const pickerEnd = byId("picker-end", HTMLButtonElement);
  const pickerOpen = byId("picker-open", HTMLButtonElement);
  const pickerOpenLabel = byId("picker-open-label", HTMLSpanElement);
  const pickerSessions = byId("picker-sessions", HTMLButtonElement);
  const log = byId("chat-log", HTMLDivElement);
  const form = byId("chat-form", HTMLFormElement);
  const input = byId("chat-input", HTMLTextAreaElement);
  const stop = byId("chat-stop", HTMLButtonElement);
  const mic = byId("chat-mic", HTMLButtonElement);
  const voiceBar = byId("chat-voice", HTMLDivElement);
  const voiceTime = byId("voice-time", HTMLSpanElement);
  const voiceDone = byId("voice-done", HTMLButtonElement);
  const voiceCancel = byId("voice-cancel", HTMLButtonElement);
  const voiceWhisper = byId("voice-whisper", HTMLButtonElement);
  const voiceGoogle = byId("voice-google", HTMLButtonElement);
  const voiceDetail = byId("voice-detail", HTMLParagraphElement);
  const accountButton = byId("claude-account", HTMLButtonElement);
  const accountTitle = byId("account-title", HTMLSpanElement);
  const accountPlan = byId("account-plan", HTMLSpanElement);
  const usageBars = byId("usage-bars", HTMLDivElement);
  const accountNote = byId("account-note", HTMLParagraphElement);
  const usageRefresh = byId("claude-usage-refresh", HTMLButtonElement);
  const modelSelect = byId("claude-model", HTMLSelectElement);

  let state: ChatState = initialChat();
  /** The entries drawn, and their elements, to redraw only what changed. */
  let drawn: Entry[] = [];
  let elements: HTMLElement[] = [];
  /** The folder the picker shows. */
  let pickerFolder: string | null = null;

  function fitInput(): void {
    input.style.height = "";
    input.style.height = `${String(Math.min(input.scrollHeight, 120))}px`;
  }

  // --- The microphone: Google in the browser, or Whisper on the PC. ---

  const listening = (on: boolean): void => {
    mic.classList.toggle("on", on);
    mic.setAttribute("aria-pressed", String(on));
  };
  const waveform = new Waveform(byId("voice-wave", HTMLCanvasElement), (ms) => {
    voiceTime.textContent = elapsed(ms);
  });
  /** The bar a recording for Whisper shows instead of the text box:
   * recording (its bars live), transcribing (still, waiting for the PC),
   * or gone. */
  const showVoice = (phase: "recording" | "transcribing" | null): void => {
    voiceBar.hidden = phase === null;
    form.classList.toggle("recording", phase === "recording");
    form.classList.toggle("transcribing", phase === "transcribing");
    voiceDone.disabled = phase === "transcribing";
    if (phase === "recording") voiceTime.textContent = elapsed(0);
    if (phase === "transcribing") voiceTime.textContent = "Transcrevendo…";
    if (phase !== "recording") waveform.stop();
  };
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
          listening,
          failed: (message) => hooks.showError(message),
        });
  const devices = browserRecording();
  /** A recording sent to the PC, its text not back yet. */
  let transcribing = false;
  const setTranscribing = (on: boolean): void => {
    transcribing = on;
    showVoice(on ? "transcribing" : null);
  };
  const recording =
    devices === null
      ? null
      : new Recording(devices, {
          // Stopped, the bar waits for the recording on its way to the PC;
          // a cancel or a failure takes it away.
          listening: (on) => {
            listening(on);
            showVoice(on ? "recording" : "transcribing");
          },
          heard: (stream) => waveform.start(stream),
          recorded: (audio, mime) => {
            setTranscribing(true);
            void audio.arrayBuffer().then((buffer) => {
              const audioText = toBase64(new Uint8Array(buffer));
              if (!hooks.send({ op: "transcribe", audio: audioText, mime })) setTranscribing(false);
            });
          },
          failed: (message) => {
            showVoice(null);
            hooks.showError(message);
          },
        });
  voiceDone.addEventListener("click", () => recording?.stop());
  voiceCancel.addEventListener("click", () => {
    recording?.cancel();
    showVoice(null);
  });
  let whisper = { available: false, detail: "verificando…" };
  const stored = localStorage.getItem("voice-engine");
  let chosen: Engine | null = stored === "google" || stored === "whisper" ? stored : null;
  const engine = (): Engine | null =>
    engineInUse(chosen, dictation !== null, whisper.available && recording !== null);

  function stopVoice(): void {
    dictation?.stop();
    recording?.stop();
  }

  function drawVoice(): void {
    const using = engine();
    mic.hidden = using === null;
    mic.title = using === "whisper" ? "Falar (Whisper, no PC)" : "Falar (Google)";
    voiceWhisper.disabled = !whisper.available || recording === null;
    voiceGoogle.disabled = dictation === null;
    for (const [button, name] of [
      [voiceWhisper, "whisper"],
      [voiceGoogle, "google"],
    ] as const) {
      button.classList.toggle("on", using === name);
      button.setAttribute("aria-checked", String(using === name));
    }
    voiceDetail.textContent = whisper.available
      ? `Whisper roda no PC (${whisper.detail}): o áudio não sai dele.`
      : `Whisper: ${whisper.detail}`;
  }
  drawVoice();

  for (const [button, name] of [
    [voiceWhisper, "whisper"],
    [voiceGoogle, "google"],
  ] as const) {
    button.addEventListener("click", () => {
      stopVoice();
      chosen = name;
      localStorage.setItem("voice-engine", name);
      drawVoice();
    });
  }

  mic.addEventListener("click", () => {
    if (transcribing) return;
    if (engine() === "whisper" && recording !== null) {
      if (recording.active) recording.stop();
      else void recording.start();
    } else if (dictation !== null) {
      if (dictation.active) dictation.stop();
      else dictation.start();
    }
  });

  // --- The PC's Claude account. ---

  accountButton.addEventListener("click", () => {
    const go = window.confirm(
      "Trocar a conta do Claude neste PC?\n\n" +
        "O login abre no navegador do PC: termine por lá, pela tela. Ele entra com a conta " +
        "logada no claude.ai desse navegador; para outra, saia dela no navegador antes, " +
        "ou informe o e-mail a seguir.\n\n" +
        "Todo o Claude Code do PC passa para a conta nova, e o chat aberto se encerra.",
    );
    if (!go) return;
    const email = window.prompt("E-mail da outra conta (opcional):", "");
    if (email === null) return;
    const typed = email.trim();
    hooks.send({ op: "switch_account", email: typed === "" ? null : typed });
  });

  function drawAccount(view: AccountView): void {
    accountTitle.textContent = view.title;
    accountPlan.hidden = view.plan === null;
    accountPlan.textContent = view.plan ?? "";
    usageBars.replaceChildren(
      ...view.bars.map((bar) => {
        const row = document.createElement("div");
        row.className = "usage";
        const head = document.createElement("div");
        head.className = "usage-head";
        const label = document.createElement("span");
        label.textContent = bar.label;
        const percent = document.createElement("strong");
        percent.textContent = `${String(bar.percent)}%`;
        head.append(label, percent);
        const track = document.createElement("div");
        track.className = "usage-track";
        const fill = document.createElement("div");
        fill.className = "usage-fill";
        // Amber, then red, as the window runs out.
        fill.classList.toggle("high", bar.percent >= 75);
        fill.classList.toggle("full", bar.percent >= 95);
        fill.style.width = `${String(Math.min(100, Math.max(0, bar.percent)))}%`;
        track.append(fill);
        const resets = document.createElement("small");
        resets.textContent = bar.resets;
        row.append(head, track, resets);
        return row;
      }),
    );
    accountNote.textContent = view.note;
  }

  // Spins until the new usage (or an error) comes back.
  usageRefresh.addEventListener("click", () => {
    if (usageRefresh.classList.contains("busy")) return;
    if (hooks.send({ op: "refresh_usage" })) usageRefresh.classList.add("busy");
  });

  // The PC answers with every phone's new list; until then the choice
  // shown is the one asked for.
  modelSelect.addEventListener("change", () => {
    if (modelSelect.value !== "") hooks.send({ op: "set_model", model: modelSelect.value });
  });

  function drawModels(event: Extract<ChatEvent, { kind: "models" }>): void {
    modelSelect.replaceChildren(
      ...(event.models.length === 0
        ? [new Option("indisponível", "")]
        : event.models.map((model) => new Option(modelLabel(model), model.value))),
    );
    modelSelect.value = event.current;
    modelSelect.disabled = event.models.length === 0;
  }

  // Fresh answers each time the menu opens.
  byId("menu-button", HTMLButtonElement).addEventListener("click", () => {
    hooks.ask({ op: "voice_status" });
    hooks.ask({ op: "account" });
    hooks.ask({ op: "models" });
  });

  function setShown(shown: boolean): void {
    if (!shown) stopVoice();
    else hooks.ask({ op: "voice_status" });
    panel.hidden = !shown;
    document.body.classList.toggle("chatting", shown);
    toolbarButton.classList.toggle("on", shown);
    toolbarButton.setAttribute("aria-pressed", String(shown));
    hooks.layoutChanged();
    if (shown && !state.open) showPicker(true);
    else if (shown) toEnd();
  }

  /** The chat opens at its last message. While the list was hidden (the
   * panel closed, the picker over it) it had no height, so the scroll kept
   * by draw() meant nothing: it is set again once it has its size. */
  function toEnd(): void {
    requestAnimationFrame(() => {
      log.scrollTop = log.scrollHeight;
    });
  }

  /** Shows the picker (the folders, or a folder's conversations when
   * `sessionsOf` is given), or the chat again. */
  function showPicker(shown: boolean, sessionsOf: string | null = null): void {
    picker.hidden = !shown;
    log.hidden = shown;
    form.hidden = shown;
    if (!shown) {
      toEnd();
      return;
    }
    if (sessionsOf !== null) hooks.send({ op: "sessions", cwd: sessionsOf });
    else hooks.send({ op: "list_dirs", path: pickerFolder ?? state.cwd });
  }

  function pickerItem(
    glyph: IconName,
    label: string,
    onClick: () => void,
    className = "",
    detail = "",
  ): void {
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = label;
    button.append(icon(glyph, 18), name);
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
    if (parent !== null) pickerItem("corner-left-up", "Voltar", go(parent), "up");
    for (const name of dirs) pickerItem("folder", name, go(`${path.replace(/\/$/, "")}/${name}`));
    if (dirs.length === 0) pickerNote("Nenhuma pasta aqui.");
    pickerOpenLabel.textContent = "Abrir chat aqui";
    pickerSessions.hidden = false;
    pickerEnd.hidden = !state.open;
  }

  function drawSessions(cwd: string, sessions: SessionSummary[]): void {
    pickerFolder = cwd;
    pickerPath.textContent = `Conversas em ${cwd}`;
    pickerList.replaceChildren();
    pickerItem("corner-left-up", "Pastas", () => hooks.send({ op: "list_dirs", path: cwd }), "up");
    const now = new Date();
    for (const session of sessions) {
      const current = state.open && session.id === state.sessionId;
      pickerItem(
        "message-square",
        session.title,
        () => {
          if (current) showPicker(false);
          else hooks.send({ op: "open", cwd, mode: lastMode(), resume: session.id });
        },
        current ? "session current" : "session",
        current ? "aberta agora" : sessionDate(session.updated, now),
      );
    }
    if (sessions.length === 0) pickerNote("Nenhuma conversa nesta pasta.");
    pickerOpenLabel.textContent = "Nova conversa";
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
        box.append(icon("wrench", 13), entry.summary === "" ? entry.label : `${entry.label}: ${entry.summary}`);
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
          answered.append(icon(entry.allowed ? "check" : "x", 14), entry.allowed ? "Permitido" : "Negado");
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
    modeButton.hidden = !state.open || state.mode === null;
    modeLabel.textContent = state.mode === null ? "" : MODE_LABELS[state.mode];
    modeButton.classList.toggle("auto", state.mode === "auto");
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
    hooks.send({ op: "open", cwd: pickerFolder, mode: lastMode(), resume: null });
  });
  pickerEnd.addEventListener("click", () => hooks.send({ op: "close" }));
  modeButton.addEventListener("click", () => {
    if (state.open) hooks.send({ op: "set_mode", mode: state.mode === "auto" ? "ask" : "auto" });
  });
  stop.addEventListener("click", () => hooks.send({ op: "interrupt" }));

  function submit(): void {
    // What was heard so far goes; nothing said after it lands in the next
    // message. A recording for Whisper is sent to it instead: its text comes
    // back to the box, to send then.
    if (recording?.active === true) {
      recording.stop();
      return;
    }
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
    stopVoice();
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
      if (event.kind === "voice") {
        whisper = { available: event.whisper, detail: event.detail };
        drawVoice();
        return;
      }
      if (event.kind === "models") {
        drawModels(event);
        return;
      }
      if (event.kind === "transcript") {
        setTranscribing(false);
        if (event.text === "") hooks.showError("Não ouvi nada.");
        else {
          input.value = joinSpoken(input.value, event.text);
          fitInput();
        }
        return;
      }
      if (event.kind === "account") {
        usageRefresh.classList.remove("busy");
        accountButton.disabled = event.switching;
        drawAccount(accountView(event, new Date()));
        return;
      }
      if (event.kind === "error" && transcribing) setTranscribing(false);
      if (event.kind === "error") usageRefresh.classList.remove("busy");
      if (event.kind === "error") hooks.showError(event.message);
      if (event.kind === "closed" && event.reason !== null) hooks.showError(`Chat encerrado: ${event.reason}`);
      const wasOpen = state.open;
      state = applyEvent(state, event);
      // Kept from the PC's word, not the tap: a chat opened or switched on
      // another phone counts too.
      if ((event.kind === "opened" || event.kind === "mode") && state.mode !== null) {
        localStorage.setItem(MODE_KEY, state.mode);
      }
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
