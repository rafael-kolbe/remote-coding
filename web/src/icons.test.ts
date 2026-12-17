import { describe, expect, it } from "vitest";
import page from "../index.html?raw";
import { isIconName } from "./icons";

describe("icons", () => {
  it("has every icon the page asks for", () => {
    const asked = [...page.matchAll(/data-icon="([^"]*)"/g)].map((match) => match[1] ?? "");
    expect(asked.length).toBeGreaterThan(10);
    expect(asked.filter((name) => !isIconName(name))).toEqual([]);
  });

  it("leaves no emoji or symbol glyph on the page's buttons", () => {
    const buttons = [...page.matchAll(/<button[^>]*>([^<]*)</g)].map((match) => match[1] ?? "");
    expect(buttons.filter((text) => /\p{Extended_Pictographic}|[\u2190-\u2BFF]/u.test(text))).toEqual([]);
  });

  it("knows its own names only", () => {
    expect(isIconName("mic")).toBe(true);
    expect(isIconName("escape")).toBe(true);
    expect(isIconName("toString")).toBe(false);
    expect(isIconName("")).toBe(false);
  });
});
