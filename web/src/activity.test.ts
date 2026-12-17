import { describe, expect, it } from "vitest";
import { SHOW_DONE_MS, activityText } from "./activity";

const activity = (tool: string, detail: string | null, running: boolean) => ({ tool, detail, running });

describe("activityText", () => {
  it("says what Claude is doing while a tool runs", () => {
    expect(activityText(activity("click", null, true), 0)).toBe("Claude está clicando…");
    expect(activityText(activity("paste", "120", true), 0)).toBe("Claude está colando 120 caracteres…");
    expect(activityText(activity("open_app", "Slack", true), 0)).toBe("Claude está abrindo Slack…");
  });

  it("keeps a running tool in view however long it takes", () => {
    expect(activityText(activity("type", "5000", true), 10 * SHOW_DONE_MS)).toBe(
      "Claude está digitando 5000 caracteres…",
    );
  });

  it("says what Claude did, and how long ago, until it is old", () => {
    expect(activityText(activity("key", "ctrl+s", false), 4_400)).toBe("Claude apertou ctrl+s · há 4 s");
    expect(activityText(activity("screenshot", null, false), 59_000)).toBe("Claude olhou a tela · há 59 s");
    expect(activityText(activity("screenshot", null, false), SHOW_DONE_MS)).toBeNull();
  });

  it("reads well without a detail, with one character, and for unknown tools", () => {
    expect(activityText(activity("type", null, true), 0)).toBe("Claude está digitando texto…");
    expect(activityText(activity("open_url", null, true), 0)).toBe("Claude está abrindo algo…");
    expect(activityText(activity("type", "1", false), 0)).toBe("Claude digitou 1 caractere · há 0 s");
    expect(activityText(activity("zoom", null, true), 0)).toBe("Claude está usando zoom…");
  });
});
