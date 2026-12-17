import { describe, expect, it } from "vitest";
import { DOUBLE_TAP_MS, Gestures, LONG_PRESS_MS, TAP_SLOP } from "./gestures";

const at = (x: number, y: number) => ({ x, y });

describe("one finger", () => {
  it("taps where it touched down", () => {
    const g = new Gestures();
    expect(g.down(1, at(10, 20), 0)).toEqual([]);
    expect(g.move(1, at(13, 22), 50)).toEqual([]);
    expect(g.up(1, at(13, 22), 100)).toEqual([{ kind: "tap", at: at(10, 20) }]);
  });

  it("a second quick tap nearby is a double tap, a slow one a new tap", () => {
    const g = new Gestures();
    g.down(1, at(10, 10), 0);
    g.up(1, at(10, 10), 50);
    g.down(2, at(15, 12), 150);
    expect(g.up(2, at(15, 12), 200)).toEqual([{ kind: "doubleTap", at: at(15, 12) }]);
    // After a double tap, the next tap starts over.
    g.down(3, at(15, 12), 1000);
    expect(g.up(3, at(15, 12), 1050)).toEqual([{ kind: "tap", at: at(15, 12) }]);
    // Too late after it: another plain tap.
    const late = 1050 + DOUBLE_TAP_MS + 1;
    g.down(4, at(15, 12), late);
    expect(g.up(4, at(15, 12), late + 10)).toEqual([{ kind: "tap", at: at(15, 12) }]);
  });

  it("holding still is a long press, with no tap after it", () => {
    const g = new Gestures();
    g.down(1, at(5, 5), 0);
    expect(g.tick(LONG_PRESS_MS - 1)).toEqual([]);
    expect(g.tick(LONG_PRESS_MS)).toEqual([{ kind: "longPress", at: at(5, 5) }]);
    expect(g.tick(LONG_PRESS_MS * 2)).toEqual([]);
    expect(g.up(1, at(5, 5), LONG_PRESS_MS * 2)).toEqual([]);
  });

  it("moving beyond the slop pans, and never taps or long-presses", () => {
    const g = new Gestures();
    g.down(1, at(0, 0), 0);
    expect(g.move(1, at(TAP_SLOP + 5, 0), 10)).toEqual([{ kind: "pan", delta: at(TAP_SLOP + 5, 0) }]);
    expect(g.move(1, at(TAP_SLOP + 5, 7), 20)).toEqual([{ kind: "pan", delta: at(0, 7) }]);
    expect(g.tick(LONG_PRESS_MS * 2)).toEqual([]);
    expect(g.up(1, at(30, 7), LONG_PRESS_MS * 2)).toEqual([{ kind: "settled" }]);
  });
});

describe("two fingers", () => {
  it("spreading apart is a pinch that zooms in", () => {
    const g = new Gestures();
    g.down(1, at(100, 100), 0);
    g.down(2, at(200, 100), 10);
    const events = g.move(2, at(250, 100), 20);
    expect(events[0]).toMatchObject({ kind: "pinch" });
    const pinch = events[0];
    if (pinch?.kind !== "pinch") throw new Error("expected a pinch");
    expect(pinch.factor).toBeCloseTo(1.5);
    expect(g.up(1, at(100, 100), 30)).toEqual([{ kind: "settled" }]);
    // The other finger lifting later does nothing more, and no tap.
    expect(g.up(2, at(250, 100), 40)).toEqual([]);
  });

  it("moving together is a scroll at their centre", () => {
    const g = new Gestures();
    g.down(1, at(100, 300), 0);
    g.down(2, at(200, 300), 10);
    expect(g.move(1, at(100, 280), 20)).toEqual([]);
    const events = g.move(2, at(200, 280), 30);
    expect(events).toEqual([{ kind: "scroll", at: at(150, 280), delta: at(0, -10) }]);
    expect(g.up(1, at(100, 280), 40)).toEqual([]);
    expect(g.up(2, at(200, 280), 50)).toEqual([]);
  });

  it("a third finger ends the gesture until every finger is up", () => {
    const g = new Gestures();
    g.down(1, at(0, 0), 0);
    g.down(2, at(100, 0), 0);
    g.down(3, at(50, 50), 0);
    expect(g.move(1, at(500, 500), 10)).toEqual([]);
    g.up(1, at(0, 0), 20);
    g.up(2, at(0, 0), 20);
    expect(g.up(3, at(0, 0), 20)).toEqual([]);
    g.down(4, at(1, 1), 30);
    expect(g.up(4, at(1, 1), 40)).toEqual([{ kind: "tap", at: at(1, 1) }]);
  });
});

describe("cancel", () => {
  it("forgets a touch without tapping", () => {
    const g = new Gestures();
    g.down(1, at(1, 1), 0);
    expect(g.cancel(1)).toEqual([]);
    g.down(2, at(1, 1), 10);
    expect(g.up(2, at(1, 1), 20)).toEqual([{ kind: "tap", at: at(1, 1) }]);
  });
});

describe("drag mode", () => {
  function dragging(): Gestures {
    const g = new Gestures();
    g.dragMode = true;
    return g;
  }

  it("turns a one-finger move into a drag from where it touched down", () => {
    const g = dragging();
    g.down(1, at(10, 10), 0);
    expect(g.move(1, at(12, 11), 10)).toEqual([]);
    const past = 10 + TAP_SLOP + 1;
    expect(g.move(1, at(past, 10), 20)).toEqual([
      { kind: "dragStart", at: at(10, 10) },
      { kind: "dragMove", at: at(past, 10) },
    ]);
    expect(g.move(1, at(40, 50), 30)).toEqual([{ kind: "dragMove", at: at(40, 50) }]);
    expect(g.up(1, at(41, 51), 40)).toEqual([{ kind: "dragEnd", at: at(41, 51) }]);
  });

  it("keeps taps and long presses as they are", () => {
    const g = dragging();
    g.down(1, at(10, 10), 0);
    expect(g.up(1, at(11, 10), 50)).toEqual([{ kind: "tap", at: at(10, 10) }]);
    g.down(2, at(100, 100), 1000);
    expect(g.tick(1000 + LONG_PRESS_MS)).toEqual([{ kind: "longPress", at: at(100, 100) }]);
    expect(g.move(2, at(200, 200), 1600)).toEqual([]);
    expect(g.up(2, at(200, 200), 1700)).toEqual([]);
  });

  it("ends the drag when a second finger comes or the touch is taken away", () => {
    const g = dragging();
    g.down(1, at(0, 0), 0);
    g.move(1, at(50, 0), 10);
    expect(g.down(2, at(100, 100), 20)).toEqual([{ kind: "dragEnd", at: at(50, 0) }]);
    const h = dragging();
    h.down(1, at(0, 0), 0);
    h.move(1, at(50, 0), 10);
    expect(h.cancel(1)).toEqual([{ kind: "dragEnd", at: at(50, 0) }]);
  });

  it("pans the view when off", () => {
    const g = new Gestures();
    g.down(1, at(0, 0), 0);
    expect(g.move(1, at(50, 0), 10)).toEqual([{ kind: "pan", delta: at(50, 0) }]);
  });
});
