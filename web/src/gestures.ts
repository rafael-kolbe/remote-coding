// Touches to intentions. One finger: tap = click, long press = right click,
// drag = pan the view, double tap = zoom fit <-> 100%. Two fingers: pinch =
// zoom, moving together = scroll on the PC.
//
// A plain state machine with explicit timestamps and no DOM, so every
// gesture is unit-tested; main.ts feeds it pointer events and a timer.

import type { Point } from "./viewport";

export type Gesture =
  | { kind: "tap"; at: Point }
  | { kind: "doubleTap"; at: Point }
  | { kind: "longPress"; at: Point }
  | { kind: "pan"; delta: Point }
  | { kind: "pinch"; center: Point; factor: number }
  | { kind: "scroll"; at: Point; delta: Point }
  | { kind: "settled" };

/** Movement (CSS px) a finger may make and still tap. */
export const TAP_SLOP = 10;
/** Holding this long (ms) without moving is a long press. */
export const LONG_PRESS_MS = 500;
/** A second tap within this time (ms) and distance (px) is a double tap. */
export const DOUBLE_TAP_MS = 300;
const DOUBLE_TAP_SLOP = 30;
/** Change in finger distance that makes two fingers a pinch. */
const PINCH_RATIO = 0.08;
/** Movement of two fingers together that makes them a scroll. */
const SCROLL_SLOP = 12;

type Finger = { id: number; at: Point };

type State =
  | { kind: "idle" }
  | {
      kind: "one";
      id: number;
      start: Point;
      last: Point;
      since: number;
      mode: "press" | "pan" | "held";
    }
  | {
      kind: "two";
      fingers: [Finger, Finger];
      startDistance: number;
      startCenter: Point;
      mode: "undecided" | "pinch" | "scroll";
    }
  // A gesture ended early (a finger lifted, a third came): wait for all up.
  | { kind: "draining"; down: Set<number> };

function distance(a: Point, b: Point): number {
  return Math.hypot(a.x - b.x, a.y - b.y);
}

function center(a: Point, b: Point): Point {
  return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
}

export class Gestures {
  private state: State = { kind: "idle" };
  private lastTap: { at: Point; time: number } | null = null;

  /** A finger touched down at `at`, `time` ms. */
  down(id: number, at: Point, time: number): Gesture[] {
    const state = this.state;
    switch (state.kind) {
      case "idle":
        this.state = { kind: "one", id, start: at, last: at, since: time, mode: "press" };
        return [];
      case "one": {
        if (state.mode !== "press") {
          // Second finger during a pan: becomes a pinch/scroll from here.
          const settled: Gesture[] = state.mode === "pan" ? [{ kind: "settled" }] : [];
          this.startTwo({ id: state.id, at: state.last }, { id, at });
          return settled;
        }
        this.startTwo({ id: state.id, at: state.last }, { id, at });
        return [];
      }
      case "two":
        this.state = { kind: "draining", down: new Set([state.fingers[0].id, state.fingers[1].id, id]) };
        return state.mode === "undecided" ? [] : [{ kind: "settled" }];
      case "draining":
        state.down.add(id);
        return [];
    }
  }

  private startTwo(a: Finger, b: Finger): void {
    this.state = {
      kind: "two",
      fingers: [a, b],
      startDistance: Math.max(1, distance(a.at, b.at)),
      startCenter: center(a.at, b.at),
      mode: "undecided",
    };
  }

  /** A finger moved to `at`. */
  move(id: number, at: Point, _time: number): Gesture[] {
    const state = this.state;
    if (state.kind === "one" && state.id === id) {
      if (state.mode === "press" && distance(at, state.start) > TAP_SLOP) {
        state.mode = "pan";
      }
      if (state.mode !== "pan") {
        return [];
      }
      const delta = { x: at.x - state.last.x, y: at.y - state.last.y };
      state.last = at;
      return [{ kind: "pan", delta }];
    }
    if (state.kind !== "two") {
      return [];
    }
    const index = state.fingers.findIndex((finger) => finger.id === id);
    const finger = state.fingers[index];
    if (finger === undefined) {
      return [];
    }
    const [a, b] = state.fingers;
    const before = { distance: distance(a.at, b.at), center: center(a.at, b.at) };
    finger.at = at;
    const after = { distance: distance(a.at, b.at), center: center(a.at, b.at) };
    if (state.mode === "undecided") {
      if (Math.abs(after.distance / state.startDistance - 1) > PINCH_RATIO) {
        state.mode = "pinch";
      } else if (distance(after.center, state.startCenter) > SCROLL_SLOP) {
        state.mode = "scroll";
      } else {
        return [];
      }
    }
    const delta = { x: after.center.x - before.center.x, y: after.center.y - before.center.y };
    if (state.mode === "pinch") {
      return [
        { kind: "pinch", center: after.center, factor: after.distance / Math.max(1, before.distance) },
        { kind: "pan", delta },
      ];
    }
    return [{ kind: "scroll", at: after.center, delta }];
  }

  /** A finger lifted at `at`. */
  up(id: number, at: Point, time: number): Gesture[] {
    const state = this.state;
    switch (state.kind) {
      case "idle":
        return [];
      case "one": {
        if (state.id !== id) {
          return [];
        }
        this.state = { kind: "idle" };
        if (state.mode === "pan") {
          return [{ kind: "settled" }];
        }
        if (state.mode === "held") {
          return [];
        }
        const previous = this.lastTap;
        if (previous && time - previous.time <= DOUBLE_TAP_MS && distance(previous.at, at) <= DOUBLE_TAP_SLOP) {
          this.lastTap = null;
          return [{ kind: "doubleTap", at }];
        }
        this.lastTap = { at, time };
        return [{ kind: "tap", at: state.start }];
      }
      case "two": {
        const others = state.fingers.filter((finger) => finger.id !== id).map((finger) => finger.id);
        this.state = others.length > 0 ? { kind: "draining", down: new Set(others) } : { kind: "idle" };
        return state.mode === "pinch" ? [{ kind: "settled" }] : [];
      }
      case "draining":
        state.down.delete(id);
        if (state.down.size === 0) {
          this.state = { kind: "idle" };
        }
        return [];
    }
  }

  /** The browser took the touch away (a system gesture): forget it. */
  cancel(id: number): Gesture[] {
    if (this.state.kind === "one" && this.state.id === id) {
      const panning = this.state.mode === "pan";
      this.state = { kind: "idle" };
      return panning ? [{ kind: "settled" }] : [];
    }
    return this.up(id, { x: 0, y: 0 }, Number.NEGATIVE_INFINITY).filter((g) => g.kind === "settled");
  }

  /** Time passed with no event: fires the long press when it is due. */
  tick(time: number): Gesture[] {
    const state = this.state;
    if (state.kind === "one" && state.mode === "press" && time - state.since >= LONG_PRESS_MS) {
      state.mode = "held";
      return [{ kind: "longPress", at: state.start }];
    }
    return [];
  }
}
