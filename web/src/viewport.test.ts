import { describe, expect, it } from "vitest";
import {
  type Canvas,
  type View,
  clamp,
  fitted,
  frameRect,
  pan,
  REVEAL_MARGIN,
  reveal,
  screenPixel,
  toggleZoom,
  wantedFrameSize,
  zoomAt,
} from "./viewport";

function view(width: number, height: number, x = 0, y = 0): View {
  return {
    type: "view",
    screen_x: x,
    screen_y: y,
    screen_width: width,
    screen_height: height,
    image_width: 1280,
    image_height: 720,
  };
}

// A phone in portrait: 400x800 CSS pixels at 3 device pixels each.
const phone: Canvas = { width: 400, height: 800, pixelRatio: 3 };

describe("fitted", () => {
  it("fits the screen and centres it vertically", () => {
    const viewport = fitted(view(1920, 1080), phone);
    expect(viewport.scale).toBeCloseTo(400 / 1920);
    const rect = frameRect(viewport, view(1920, 1080));
    expect(rect.x).toBeCloseTo(0);
    expect(rect.width).toBeCloseTo(400);
    expect(rect.y).toBeCloseTo((800 - 225) / 2);
  });
});

describe("screenPixel", () => {
  it("maps canvas corners of a fitted view to screen corners", () => {
    const v = view(1920, 1080);
    const viewport = fitted(v, phone);
    const top = (800 - 225) / 2;
    expect(screenPixel(viewport, v, { x: 0, y: top })).toEqual({ x: 0, y: 0 });
    expect(screenPixel(viewport, v, { x: 399.99, y: top + 224.99 })).toEqual({ x: 1919, y: 1079 });
  });

  it("refuses touches on the margin around the screen", () => {
    const v = view(1920, 1080);
    expect(screenPixel(fitted(v, phone), v, { x: 200, y: 10 })).toBeNull();
  });

  it("adds the offset of a screen area that does not start at zero", () => {
    const v = view(1280, 1024, 1920, 0);
    const viewport = fitted(v, phone);
    const rect = frameRect(viewport, v);
    expect(screenPixel(viewport, v, { x: rect.x, y: rect.y })).toEqual({ x: 1920, y: 0 });
  });
});

describe("zoom and pan", () => {
  it("keeps the point under the fingers in place", () => {
    const v = view(1920, 1080);
    const start = fitted(v, phone);
    const anchor = { x: 100, y: 400 };
    const before = screenPixel(start, v, anchor);
    const zoomed = zoomAt(start, v, phone, anchor, 3);
    expect(zoomed.scale).toBeCloseTo(start.scale * 3);
    expect(screenPixel(zoomed, v, anchor)).toEqual(before);
  });

  it("never zooms out past fit nor in past four device pixels per screen pixel", () => {
    const v = view(1920, 1080);
    const start = fitted(v, phone);
    expect(zoomAt(start, v, phone, { x: 0, y: 0 }, 0.1).scale).toBeCloseTo(start.scale);
    expect(zoomAt(start, v, phone, { x: 0, y: 0 }, 1000).scale).toBeCloseTo(4 / 3);
  });

  it("stops panning at the edges of the screen", () => {
    const v = view(1920, 1080);
    const zoomed = clamp({ scale: 1, origin: { x: 0, y: 0 } }, v, phone);
    expect(pan(zoomed, v, phone, { x: 500, y: 500 }).origin).toEqual({ x: 0, y: 0 });
    const far = pan(zoomed, v, phone, { x: -100000, y: -100000 });
    expect(far.origin).toEqual({ x: 1920 - 400, y: 1080 - 800 });
  });
});

describe("toggleZoom", () => {
  it("goes to 100% around the tap and back to fitted", () => {
    const v = view(1920, 1080);
    const start = fitted(v, phone);
    const anchor = { x: 200, y: 400 };
    const actual = toggleZoom(start, v, phone, anchor);
    expect(actual.scale).toBeCloseTo(1 / 3);
    expect(screenPixel(actual, v, anchor)).toEqual(screenPixel(start, v, anchor));
    expect(toggleZoom(actual, v, phone, anchor)).toEqual(start);
  });
});

describe("wantedFrameSize", () => {
  it("asks for the device resolution of the screen, never above the screen", () => {
    const v = view(1920, 1080);
    expect(wantedFrameSize(fitted(v, phone), v, phone)).toEqual({ width: 1200, height: 675 });
    const deep = zoomAt(fitted(v, phone), v, phone, { x: 0, y: 0 }, 100);
    expect(wantedFrameSize(deep, v, phone)).toEqual({ width: 1920, height: 1080 });
  });
});

describe("reveal", () => {
  const v = view(1920, 1080);
  // Zoomed to 1 CSS px per screen px, top-left of the screen in view.
  const zoomed = { scale: 1, origin: { x: 0, y: 0 } };

  it("leaves the view alone when the point is already in sight", () => {
    const viewport = clamp(zoomed, v, phone);
    expect(reveal(viewport, v, phone, { x: 200, y: 400 })).toEqual(viewport);
  });

  it("moves the view up when the keyboard hides the point", () => {
    // The keyboard took the bottom half: 400 CSS px of canvas left.
    const shrunk = { width: 400, height: 400, pixelRatio: 3 };
    const viewport = clamp({ scale: 1, origin: { x: 0, y: 0 } }, v, shrunk);
    const target = { x: 200, y: 700 };
    const moved = reveal(viewport, v, shrunk, target);
    expect(moved.scale).toBe(1);
    expect(moved.origin.y).toBe(700 + REVEAL_MARGIN - 400);
    const onCanvas = (target.y - moved.origin.y) * moved.scale;
    expect(onCanvas).toBeGreaterThan(0);
    expect(onCanvas).toBeLessThan(400);
  });

  it("never pans past the edge of the screen", () => {
    const viewport = clamp(zoomed, v, phone);
    expect(reveal(viewport, v, phone, { x: 1919, y: 1079 }).origin).toEqual({ x: 1920 - 400, y: 1080 - 800 });
  });
});
