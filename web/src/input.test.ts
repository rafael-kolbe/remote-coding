import { describe, expect, it } from "vitest";
import { ScrollAccumulator, PIXELS_PER_NOTCH, diffText, keyCombination, textMessages } from "./input";

describe("diffText", () => {
  it("finds appended, erased and rewritten text", () => {
    expect(diffText("", "olá")).toEqual({ erase: 0, insert: "olá" });
    expect(diffText("hel", "he")).toEqual({ erase: 1, insert: "" });
    // Autocorrect rewriting the word being typed.
    expect(diffText("teh", "the ")).toEqual({ erase: 2, insert: "he " });
  });

  it("counts characters, not UTF-16 units", () => {
    expect(diffText("a😀", "a")).toEqual({ erase: 1, insert: "" });
  });
});

describe("textMessages", () => {
  it("erases with BackSpace and types the rest", () => {
    expect(textMessages("teh", "the")).toEqual([
      { type: "key", keys: "BackSpace" },
      { type: "key", keys: "BackSpace" },
      { type: "text", text: "he" },
    ]);
    expect(textMessages("same", "same")).toEqual([]);
  });
});

describe("keyCombination", () => {
  const key = (k: string, mods: Partial<{ ctrlKey: boolean; altKey: boolean; metaKey: boolean; shiftKey: boolean }> = {}) => ({
    key: k,
    ctrlKey: false,
    altKey: false,
    metaKey: false,
    shiftKey: false,
    ...mods,
  });

  it("maps special keys and leaves text to the field", () => {
    expect(keyCombination(key("Enter"))).toBe("Return");
    expect(keyCombination(key("ArrowLeft", { shiftKey: true }))).toBe("shift+Left");
    expect(keyCombination(key("a"))).toBeNull();
    expect(keyCombination(key("A", { shiftKey: true }))).toBeNull();
  });

  it("sends shortcuts from a hardware keyboard", () => {
    expect(keyCombination(key("C", { ctrlKey: true, shiftKey: true }))).toBe("ctrl+c");
    expect(keyCombination(key("+", { ctrlKey: true }))).toBe("ctrl+plus");
    expect(keyCombination(key("Tab", { altKey: true }))).toBe("alt+Tab");
  });
});

describe("ScrollAccumulator", () => {
  it("turns finger movement into notches that follow the fingers", () => {
    const scroll = new ScrollAccumulator();
    expect(scroll.add({ x: 0, y: -(PIXELS_PER_NOTCH - 1) })).toEqual([]);
    expect(scroll.add({ x: 0, y: -1 })).toEqual([{ direction: "down", amount: 1 }]);
    expect(scroll.add({ x: 0, y: PIXELS_PER_NOTCH * 3 })).toEqual([{ direction: "up", amount: 3 }]);
    expect(scroll.add({ x: -PIXELS_PER_NOTCH, y: 0 })).toEqual([{ direction: "right", amount: 1 }]);
  });

  it("caps a single burst at the daemon's limit", () => {
    const scroll = new ScrollAccumulator();
    expect(scroll.add({ x: 0, y: PIXELS_PER_NOTCH * 100 })).toEqual([{ direction: "up", amount: 30 }]);
  });
});
