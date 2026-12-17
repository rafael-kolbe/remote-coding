// What part of the PC's screen the phone shows, and how big: zoom, pan and
// the mapping from a touch on the canvas to a pixel of the screen.
//
// Everything is in screen pixels, the unit the daemon's input messages use
// (see ServerMessage "view"). Frames are only a texture stretched over the
// screen area, so a frame of any size draws and maps the same way.

import type { ServerMessage } from "./protocol/ServerMessage";

/** The geometry the daemon announced in its latest "view" message. */
export type View = Extract<ServerMessage, { type: "view" }>;

export interface Point {
  x: number;
  y: number;
}

/** The canvas in CSS pixels, and device pixels per CSS pixel. */
export interface Canvas {
  width: number;
  height: number;
  pixelRatio: number;
}

/**
 * The phone's view of the screen: `scale` CSS pixels per screen pixel, and
 * `origin`, the screen point at the canvas's top-left corner.
 */
export interface Viewport {
  scale: number;
  origin: Point;
}

/** The deepest zoom: 4 device pixels per screen pixel. */
const MAX_DEVICE_PIXELS_PER_SCREEN_PIXEL = 4;

/** The scale at which the whole screen area fits the canvas. */
export function fitScale(view: View, canvas: Canvas): number {
  return Math.min(canvas.width / view.screen_width, canvas.height / view.screen_height);
}

/** The scale at which one screen pixel is one device pixel ("100%"). */
export function actualScale(canvas: Canvas): number {
  return 1 / canvas.pixelRatio;
}

function scaleLimits(view: View, canvas: Canvas): [number, number] {
  const fit = fitScale(view, canvas);
  return [fit, Math.max(fit, MAX_DEVICE_PIXELS_PER_SCREEN_PIXEL / canvas.pixelRatio)];
}

/**
 * `viewport` with its scale within limits and its origin moved so the screen
 * covers the canvas where it can: no panning past the edges, and centred on
 * the axes where it is smaller than the canvas.
 *
 * Also the way back from a bad state: a canvas with no area (it can collapse
 * for a moment while the keyboard opens or the app goes to the background)
 * gives a zero fit scale, divisions by zero, and an origin of NaN or
 * Infinity that no pan or pinch would ever move again. Such values are
 * replaced, and an empty canvas leaves a sane viewport untouched.
 */
export function clamp(viewport: Viewport, view: View, canvas: Canvas): Viewport {
  const sane = (value: number, fallback: number): number => (Number.isFinite(value) ? value : fallback);
  const validScale = Number.isFinite(viewport.scale) && viewport.scale > 0;
  if (canvas.width < 1 || canvas.height < 1) {
    return {
      scale: validScale ? viewport.scale : 1,
      origin: { x: sane(viewport.origin.x, view.screen_x), y: sane(viewport.origin.y, view.screen_y) },
    };
  }
  const [min, max] = scaleLimits(view, canvas);
  const scale = Math.min(max, Math.max(min, validScale ? viewport.scale : min));
  const axis = (wanted: number, start: number, length: number, canvasLength: number): number => {
    const origin = sane(wanted, start);
    const visible = canvasLength / scale;
    if (visible >= length) {
      return start - (visible - length) / 2;
    }
    return Math.min(start + length - visible, Math.max(start, origin));
  };
  return {
    scale,
    origin: {
      x: axis(viewport.origin.x, view.screen_x, view.screen_width, canvas.width),
      y: axis(viewport.origin.y, view.screen_y, view.screen_height, canvas.height),
    },
  };
}

/** The whole screen, fitted and centred. */
export function fitted(view: View, canvas: Canvas): Viewport {
  return clamp({ scale: fitScale(view, canvas), origin: { x: view.screen_x, y: view.screen_y } }, view, canvas);
}

/** The screen point under a canvas point. */
export function toScreen(viewport: Viewport, canvasPoint: Point): Point {
  return {
    x: viewport.origin.x + canvasPoint.x / viewport.scale,
    y: viewport.origin.y + canvasPoint.y / viewport.scale,
  };
}

/**
 * The screen pixel under a canvas point, for an input message, or null when
 * the point is off the screen area (a touch on the margin around it).
 */
export function screenPixel(viewport: Viewport, view: View, canvasPoint: Point): Point | null {
  const point = toScreen(viewport, canvasPoint);
  const x = Math.floor(point.x);
  const y = Math.floor(point.y);
  const inside =
    x >= view.screen_x &&
    y >= view.screen_y &&
    x < view.screen_x + view.screen_width &&
    y < view.screen_y + view.screen_height;
  return inside ? { x, y } : null;
}

/** Zooms by `factor`, keeping the screen point under `anchor` in place. */
export function zoomAt(viewport: Viewport, view: View, canvas: Canvas, anchor: Point, factor: number): Viewport {
  const under = toScreen(viewport, anchor);
  const scale = viewport.scale * factor;
  return clamp(
    { scale, origin: { x: under.x - anchor.x / scale, y: under.y - anchor.y / scale } },
    view,
    canvas,
  );
}

/** Moves the view with a finger: the content follows it by `delta` CSS pixels. */
export function pan(viewport: Viewport, view: View, canvas: Canvas, delta: Point): Viewport {
  return clamp(
    {
      scale: viewport.scale,
      origin: {
        x: viewport.origin.x - delta.x / viewport.scale,
        y: viewport.origin.y - delta.y / viewport.scale,
      },
    },
    view,
    canvas,
  );
}

/**
 * Room kept between a revealed point and the canvas edge, in CSS pixels:
 * enough to clear the toolbar (44 px buttons, 8 px from the edge).
 */
export const REVEAL_MARGIN = 64;

/**
 * The view moved as little as possible to show screen point `target` on the
 * canvas, with a margin; zoom unchanged. Used when the keyboard opens and
 * the canvas shrinks: the field just tapped must stay in sight.
 */
export function reveal(viewport: Viewport, view: View, canvas: Canvas, target: Point): Viewport {
  const axis = (origin: number, point: number, length: number): number => {
    const margin = Math.min(REVEAL_MARGIN, length / 2) / viewport.scale;
    const visible = length / viewport.scale;
    if (point - margin < origin) return point - margin;
    if (point + margin > origin + visible) return point + margin - visible;
    return origin;
  };
  return clamp(
    {
      scale: viewport.scale,
      origin: {
        x: axis(viewport.origin.x, target.x, canvas.width),
        y: axis(viewport.origin.y, target.y, canvas.height),
      },
    },
    view,
    canvas,
  );
}

/**
 * Double tap: from a fitted view to 100% around the tapped point, from any
 * zoom back to fitted.
 */
export function toggleZoom(viewport: Viewport, view: View, canvas: Canvas, anchor: Point): Viewport {
  const fit = fitScale(view, canvas);
  if (viewport.scale > fit * 1.01) {
    return fitted(view, canvas);
  }
  return zoomAt(viewport, view, canvas, anchor, Math.max(actualScale(canvas), fit) / viewport.scale);
}

/**
 * The largest frame worth receiving at this zoom: the screen at the
 * resolution the phone displays it, in device pixels, never above the
 * screen itself (the daemon never scales up anyway).
 */
export function wantedFrameSize(viewport: Viewport, view: View, canvas: Canvas): { width: number; height: number } {
  const devicePerScreen = Math.min(1, viewport.scale * canvas.pixelRatio);
  return {
    width: Math.ceil(view.screen_width * devicePerScreen),
    height: Math.ceil(view.screen_height * devicePerScreen),
  };
}

/** Where to draw the frame on the canvas, in CSS pixels. */
export function frameRect(viewport: Viewport, view: View): { x: number; y: number; width: number; height: number } {
  return {
    x: (view.screen_x - viewport.origin.x) * viewport.scale,
    y: (view.screen_y - viewport.origin.y) * viewport.scale,
    width: view.screen_width * viewport.scale,
    height: view.screen_height * viewport.scale,
  };
}
