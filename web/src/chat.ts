// The chat with Claude Code on the PC, as the phone shows it: the events the
// PC sends (see ChatEvent in the protocol crate) folded into the list of
// entries on screen. No DOM here, so every rule is tested; chat-view.ts draws.

import type { ChatEvent } from "./protocol/ChatEvent";
import type { ChatMode } from "./protocol/ChatMode";
import type { ModelOption } from "./protocol/ModelOption";

export type Entry =
  | { kind: "user"; text: string }
  | { kind: "claude"; text: string }
  | { kind: "tool"; label: string; summary: string }
  | { kind: "permission"; requestId: string; label: string; summary: string; allowed: boolean | null }
  | { kind: "note"; text: string; error: boolean };

export interface ChatState {
  /** Whether a chat runs on the PC. */
  open: boolean;
  /** Its folder. */
  cwd: string | null;
  mode: ChatMode | null;
  /** Its session, to continue it later. */
  sessionId: string | null;
  /** Whether Claude is answering (a message went and its turn has not ended). */
  busy: boolean;
  entries: Entry[];
}

export function initialChat(): ChatState {
  return { open: false, cwd: null, mode: null, sessionId: null, busy: false, entries: [] };
}

export const MODE_LABELS: Record<ChatMode, string> = {
  ask: "Ask",
  auto: "Auto",
};

/** A tool's name as a person reads it: the desktop tools by what they do,
 * other MCP tools by server and tool, Claude Code's own as they are. */
export function toolLabel(name: string): string {
  const mcp = /^mcp__(.+?)__(.+)$/.exec(name);
  if (mcp === null) return name;
  const [, server, tool] = mcp;
  return server === "desktop" ? `Desktop: ${tool ?? ""}` : `${server ?? ""}: ${tool ?? ""}`;
}

/** The last folder of a path, for the chat's header. */
export function folderName(path: string): string {
  const parts = path.split("/").filter((part) => part !== "");
  return parts[parts.length - 1] ?? "/";
}

/** When a conversation last changed, as its list shows it: the time today,
 * "ontem", or the date (with the year when not this one). `now` and
 * `updated` in the phone's time zone, through `Date`. */
export function sessionDate(updated: number, now: Date): string {
  const when = new Date(updated * 1000);
  const two = (n: number): string => String(n).padStart(2, "0");
  const day = (date: Date): number => new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
  const days = Math.round((day(now) - day(when)) / 86_400_000);
  if (days === 0) return `${two(when.getHours())}:${two(when.getMinutes())}`;
  if (days === 1) return "ontem";
  const date = `${two(when.getDate())}/${two(when.getMonth() + 1)}`;
  return when.getFullYear() === now.getFullYear() ? date : `${date}/${String(when.getFullYear())}`;
}

/** `state` after `event`. Answers to one phone's questions (folders,
 * conversations, voice, the account) are not the chat's: they leave the
 * state as it is. */
export function applyEvent(state: ChatState, event: ChatEvent): ChatState {
  switch (event.kind) {
    case "opened":
      return { ...initialChat(), open: true, cwd: event.cwd, mode: event.mode };
    case "session":
      return { ...state, sessionId: event.session_id };
    case "mode":
      return { ...state, mode: event.mode };
    case "user_text":
      return { ...state, busy: true, entries: [...state.entries, { kind: "user", text: event.text }] };
    case "text": {
      const last = state.entries[state.entries.length - 1];
      if (last?.kind === "claude") {
        return { ...state, entries: [...state.entries.slice(0, -1), { kind: "claude", text: last.text + event.text }] };
      }
      return { ...state, entries: [...state.entries, { kind: "claude", text: event.text }] };
    }
    case "tool":
      return {
        ...state,
        entries: [...state.entries, { kind: "tool", label: toolLabel(event.name), summary: event.summary }],
      };
    case "permission":
      return {
        ...state,
        entries: [
          ...state.entries,
          {
            kind: "permission",
            requestId: event.request_id,
            label: toolLabel(event.tool),
            summary: event.summary,
            allowed: null,
          },
        ],
      };
    case "answered":
      return {
        ...state,
        entries: state.entries.map((entry) =>
          entry.kind === "permission" && entry.requestId === event.request_id
            ? { ...entry, allowed: event.allowed }
            : entry,
        ),
      };
    case "turn_end":
      return {
        ...state,
        busy: false,
        entries:
          event.error === null ? state.entries : [...state.entries, { kind: "note", text: event.error, error: true }],
      };
    case "closed":
      return {
        ...state,
        open: false,
        busy: false,
        entries: [
          ...state.entries,
          {
            kind: "note",
            text: event.reason === null ? "Chat encerrado." : `Chat encerrado: ${event.reason}`,
            error: event.reason !== null,
          },
        ],
      };
    case "error":
      return { ...state, entries: [...state.entries, { kind: "note", text: event.message, error: true }] };
    case "dirs":
    case "sessions":
    case "voice":
    case "transcript":
    case "account":
    case "models":
      return state;
  }
}

/** Permission requests still waiting for an answer. */
export function waiting(state: ChatState): number {
  return state.entries.filter((entry) => entry.kind === "permission" && entry.allowed === null).length;
}

const WEEKDAYS = ["dom", "seg", "ter", "qua", "qui", "sex", "sáb"];

/** When a usage window starts over: the time today, else the weekday too. */
export function resetTime(resetsAt: number, now: Date): string {
  const when = new Date(resetsAt * 1000);
  const two = (n: number): string => String(n).padStart(2, "0");
  const time = `${two(when.getHours())}:${two(when.getMinutes())}`;
  return when.toDateString() === now.toDateString() ? time : `${WEEKDAYS[when.getDay()] ?? ""} ${time}`;
}

/** A model as the menu's list says it: its name, and the model it stands
 * for when the name does not say ("Padrão · Opus 5.5"). */
export function modelLabel(model: ModelOption): string {
  const name = model.value === "default" ? "Padrão" : model.name;
  const version = model.description.split(" · ")[0]?.trim() ?? "";
  return version === "" || version === name ? name : `${name} · ${version}`;
}

/** One usage window as the menu draws it: a bar and when it starts over. */
export interface UsageBar {
  label: string;
  percent: number;
  resets: string;
}

/** The menu's card for the PC's Claude account and its plan's usage. */
export interface AccountView {
  /** The e-mail, or what stands in its place. */
  title: string;
  plan: string | null;
  bars: UsageBar[];
  /** Below the bars: when the usage was read, or how to read it. */
  note: string;
}

export function accountView(account: Extract<ChatEvent, { kind: "account" }>, now: Date): AccountView {
  if (account.switching) {
    return { title: "Login em andamento", plan: null, bars: [], note: "Termine no navegador do PC." };
  }
  if (account.email === null) {
    return { title: "Conta desconhecida", plan: null, bars: [], note: "O chat está ligado no PC?" };
  }
  const bars: UsageBar[] = [];
  for (const [label, window] of [
    ["Sessão (5 h)", account.five_hour],
    ["Semana", account.seven_day],
  ] as const) {
    if (window !== null) {
      bars.push({ label, percent: window.percent, resets: `renova ${resetTime(window.resets_at, now)}` });
    }
  }
  const note =
    account.usage_at === null
      ? "Toque em atualizar para ler o uso do plano."
      : `Uso lido: ${sessionDate(account.usage_at, now)}`;
  return { title: account.email, plan: account.plan, bars, note };
}
