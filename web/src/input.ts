// Turning the phone's keyboard and scroll gestures into the daemon's input
// messages. Pure functions, unit-tested; main.ts wires them to the DOM.

import type { ClientMessage } from "./protocol/ClientMessage";
import type { Direction } from "./protocol/Direction";

/**
 * What changed between two values of the hidden text field: characters to
 * erase from the end, then text to type. Phone keyboards rewrite the word
 * being composed (autocorrect, prediction) instead of sending keys, so the
 * difference of the field's text is the only reliable signal.
 */
export function diffText(before: string, after: string): { erase: number; insert: string } {
  const a = Array.from(before);
  const b = Array.from(after);
  let common = 0;
  while (common < a.length && common < b.length && a[common] === b[common]) {
    common += 1;
  }
  return { erase: a.length - common, insert: b.slice(common).join("") };
}

/** The messages that turn the text on the PC from `before` into `after`. */
export function textMessages(before: string, after: string): ClientMessage[] {
  const { erase, insert } = diffText(before, after);
  const messages: ClientMessage[] = [];
  for (let i = 0; i < erase; i += 1) {
    messages.push({ type: "key", keys: "BackSpace" });
  }
  if (insert.length > 0) {
    messages.push({ type: "text", text: insert });
  }
  return messages;
}

/** Keys the text field cannot carry, by `KeyboardEvent.key`. */
const SPECIAL_KEYS: Record<string, string> = {
  Enter: "Return",
  Tab: "Tab",
  Escape: "Escape",
  Backspace: "BackSpace",
  Delete: "Delete",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  ArrowUp: "Up",
  ArrowDown: "Down",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
};

export interface KeyLike {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}

/**
 * The key combination a key press stands for, when it is not plain text: a
 * special key (Enter, arrows), or anything with Ctrl, Alt or Meta held (a
 * hardware keyboard on the phone). Null for text, which goes through the
 * field.
 */
export function keyCombination(event: KeyLike): string | null {
  const special = SPECIAL_KEYS[event.key];
  const modified = event.ctrlKey || event.altKey || event.metaKey;
  if (special === undefined && !(modified && Array.from(event.key).length === 1)) {
    return null;
  }
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("ctrl");
  if (event.altKey) parts.push("alt");
  if (event.metaKey) parts.push("super");
  if (event.shiftKey && special !== undefined) parts.push("shift");
  parts.push(special ?? (event.key === "+" ? "plus" : event.key.toLowerCase()));
  return parts.join("+");
}

/** CSS pixels of two-finger movement per wheel notch. */
export const PIXELS_PER_NOTCH = 40;

/**
 * Collects two-finger movement into whole wheel notches. Scrolling follows
 * the fingers, as on any touch screen: fingers moving up show what is
 * below.
 */
export class ScrollAccumulator {
  private x = 0;
  private y = 0;

  add(delta: { x: number; y: number }): { direction: Direction; amount: number }[] {
    this.x += delta.x;
    this.y += delta.y;
    const out: { direction: Direction; amount: number }[] = [];
    const take = (value: number, positive: Direction, negative: Direction): number => {
      const notches = Math.trunc(value / PIXELS_PER_NOTCH);
      if (notches !== 0) {
        out.push({ direction: notches > 0 ? positive : negative, amount: Math.min(30, Math.abs(notches)) });
      }
      return value - notches * PIXELS_PER_NOTCH;
    };
    this.y = take(this.y, "up", "down");
    this.x = take(this.x, "left", "right");
    return out;
  }

  reset(): void {
    this.x = 0;
    this.y = 0;
  }
}
