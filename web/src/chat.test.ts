import { describe, expect, it } from "vitest";
import { type ChatState, applyEvent, folderName, initialChat, sessionDate, toolLabel, waiting } from "./chat";
import type { ChatEvent } from "./protocol/ChatEvent";

const run = (events: ChatEvent[], from: ChatState = initialChat()): ChatState => events.reduce(applyEvent, from);

const opened: ChatEvent = { kind: "opened", cwd: "/home/me/projetos/alpha", mode: "ask" };

describe("applyEvent", () => {
  it("folds a turn: the message, the answer in pieces, the end", () => {
    const state = run([
      opened,
      { kind: "session", session_id: "s1" },
      { kind: "user_text", text: "oi" },
      { kind: "text", text: "Ol" },
      { kind: "text", text: "á!" },
    ]);
    expect(state.busy).toBe(true);
    expect(state.sessionId).toBe("s1");
    expect(state.entries).toEqual([
      { kind: "user", text: "oi" },
      { kind: "claude", text: "Olá!" },
    ]);
    expect(applyEvent(state, { kind: "turn_end", error: null }).busy).toBe(false);
  });

  it("keeps answers on either side of a tool apart", () => {
    const state = run([
      opened,
      { kind: "text", text: "Vou ver." },
      { kind: "tool", name: "Bash", summary: "ls" },
      { kind: "text", text: "Pronto." },
    ]);
    expect(state.entries.map((entry) => entry.kind)).toEqual(["claude", "tool", "claude"]);
  });

  it("marks a permission request when it is answered", () => {
    let state = run([opened, { kind: "permission", request_id: "p1", tool: "Bash", summary: "touch b" }]);
    expect(waiting(state)).toBe(1);
    state = applyEvent(state, { kind: "answered", request_id: "p1", allowed: false });
    expect(waiting(state)).toBe(0);
    expect(state.entries[0]).toMatchObject({ kind: "permission", allowed: false, label: "Bash" });
  });

  it("says why a turn or the chat ended badly", () => {
    const state = run([
      opened,
      { kind: "user_text", text: "x" },
      { kind: "turn_end", error: "Interrompido." },
      { kind: "closed", reason: "o Claude Code saiu (1)" },
    ]);
    expect(state.open).toBe(false);
    expect(state.entries.slice(1)).toEqual([
      { kind: "note", text: "Interrompido.", error: true },
      { kind: "note", text: "Chat encerrado: o Claude Code saiu (1)", error: true },
    ]);
  });

  it("starts over on a new chat and leaves folder listings to the picker", () => {
    const old = run([opened, { kind: "user_text", text: "x" }]);
    const listed = applyEvent(old, { kind: "dirs", path: "/home/me", parent: null, dirs: [] });
    expect(listed).toBe(old);
    const fresh = applyEvent(old, { kind: "opened", cwd: "/home/me/b", mode: "auto" });
    expect(fresh).toMatchObject({ open: true, cwd: "/home/me/b", mode: "auto", busy: false, entries: [] });
  });
});

describe("labels", () => {
  it("names tools as a person reads them", () => {
    expect(toolLabel("Bash")).toBe("Bash");
    expect(toolLabel("mcp__desktop__click")).toBe("Desktop: click");
    expect(toolLabel("mcp__claude_ai_Gmail__search")).toBe("claude_ai_Gmail: search");
  });

  it("takes the last folder of a path", () => {
    expect(folderName("/home/me/projetos/alpha")).toBe("alpha");
    expect(folderName("/home/me/")).toBe("me");
    expect(folderName("/")).toBe("/");
  });
});

describe("sessionDate", () => {
  // Local times: the test reads the same in any time zone.
  const at = (year: number, month: number, day: number, hour = 12, minute = 0): number =>
    new Date(year, month - 1, day, hour, minute).getTime() / 1000;
  const now = new Date(2026, 11, 17, 9, 30);

  it("says the time today, yesterday, the date, and the year when not this one", () => {
    expect(sessionDate(at(2026, 12, 17, 0, 5), now)).toBe("00:05");
    expect(sessionDate(at(2026, 12, 16, 23, 59), now)).toBe("ontem");
    expect(sessionDate(at(2026, 12, 1), now)).toBe("01/12");
    expect(sessionDate(at(2025, 12, 31), now)).toBe("31/12/2025");
  });

  it("leaves conversations out of the chat", () => {
    const state = run([opened]);
    expect(applyEvent(state, { kind: "sessions", cwd: "/home/me", sessions: [] })).toBe(state);
  });
});
