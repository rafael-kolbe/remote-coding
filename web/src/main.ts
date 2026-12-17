// The page: wires the canvas, the pointer events, the keyboard and the
// toolbar to the pure modules (viewport, gestures, input) and the
// connection. Logic worth testing lives in those modules, not here.

import "./style.css";
import { activityText } from "./activity";
import { setupChat } from "./chat-view";
import { placeIcons } from "./icons";
import { AuthApi, endMessage, pairCodeFrom, stepMessage, switchLabel } from "./auth";
import { Connection, isLocal, LOCAL_HELP, statusText, type Status } from "./connection";
import { type Gesture, Gestures } from "./gestures";
import { newBuildServed, reloadAllowed } from "./update";
import { ScrollAccumulator, keyCombination, textMessages } from "./input";
import type { ClaudeActivity } from "./protocol/ClaudeActivity";
import type { ClientMessage } from "./protocol/ClientMessage";
import {
  type Canvas,
  type View,
  type Viewport,
  clamp,
  fitted,
  frameRect,
  pan,
  reveal,
  screenPixel,
  wantedFrameSize,
  zoomAt,
} from "./viewport";

/** JPEG quality asked of the daemon: sharp text, a fraction of PNG's size. */
const QUALITY = 70;
/** Wait after the last zoom change before asking for a new frame size. */
const CONFIGURE_DELAY_MS = 250;
/** How often to check for a long press while a finger is down. */
const TICK_MS = 50;

function element<T extends HTMLElement>(id: string, type: new () => T): T {
  const found = document.getElementById(id);
  if (!(found instanceof type)) {
    throw new Error(`#${id} is missing from index.html`);
  }
  return found;
}

// The buttons' icons (icons.ts), in place of index.html's holders.
placeIcons();

const canvas = element("screen", HTMLCanvasElement);
const keys = element("keys", HTMLTextAreaElement);
const status = element("status", HTMLDivElement);
const toast = element("toast", HTMLDivElement);
const authPanel = element("auth", HTMLElement);
const authMessage = element("auth-message", HTMLParagraphElement);
const authNote = element("auth-note", HTMLParagraphElement);
const loginForm = element("login", HTMLFormElement);
const codeInput = element("code", HTMLInputElement);
const viewOnly = element("view-only", HTMLDivElement);
const activityLine = element("activity", HTMLDivElement);
const context = canvas.getContext("2d");
if (context === null) {
  throw new Error("no 2D canvas");
}

let view: View | null = null;
let viewport: Viewport | null = null;
let frame: ImageBitmap | null = null;
let frameSequence = 0;
let shownSequence = 0;
/** The screen point of the last tap: where the user is about to type. */
let lastTap: { x: number; y: number } | null = null;
let lastConfigure = { width: 0, height: 0 };
let configureTimer: ReturnType<typeof setTimeout> | null = null;
let toastTimer: ReturnType<typeof setTimeout> | null = null;
const gestures = new Gestures();
const scroll = new ScrollAccumulator();

function canvasInfo(): Canvas {
  return { width: canvas.clientWidth, height: canvas.clientHeight, pixelRatio: window.devicePixelRatio || 1 };
}

function draw(): void {
  if (context === null) return;
  const info = canvasInfo();
  context.setTransform(1, 0, 0, 1, 0, 0);
  context.fillStyle = "#000";
  context.fillRect(0, 0, canvas.width, canvas.height);
  if (view === null || viewport === null || frame === null) return;
  context.setTransform(info.pixelRatio, 0, 0, info.pixelRatio, 0, 0);
  context.imageSmoothingQuality = "high";
  const rect = frameRect(viewport, view);
  context.drawImage(frame, rect.x, rect.y, rect.width, rect.height);
}

/** Whether the PC lets this phone control it (the daemon says on connect). */
let controlAllowed = true;

function send(message: ClientMessage): void {
  if (!controlAllowed) {
    showError("Controle desligado no PC: só visualização.");
    return;
  }
  connection.send(message);
}

/** Asks for frames as sharp as the current zoom shows, if that changed enough. */
function configure(force = false): void {
  if (view === null || viewport === null) return;
  const wanted = wantedFrameSize(viewport, view, canvasInfo());
  const change = Math.abs(wanted.width - lastConfigure.width) / Math.max(1, lastConfigure.width);
  if (!force && change < 0.1) return;
  if (sendConfigure(wanted)) {
    lastConfigure = wanted;
  }
}

function sendConfigure(size: { width: number; height: number }): boolean {
  return connection.send({ type: "configure", max_width: size.width, max_height: size.height, quality: QUALITY });
}

function configureSoon(): void {
  if (configureTimer !== null) clearTimeout(configureTimer);
  configureTimer = setTimeout(() => configure(), CONFIGURE_DELAY_MS);
}

function resize(): void {
  const info = canvasInfo();
  canvas.width = Math.round(info.width * info.pixelRatio);
  canvas.height = Math.round(info.height * info.pixelRatio);
  if (view !== null) {
    viewport = viewport === null ? fitted(view, info) : clamp(viewport, view, info);
    // The keyboard opening shrinks the canvas: keep the tapped field in view.
    if (lastTap !== null) viewport = reveal(viewport, view, info, lastTap);
  }
  draw();
  configureSoon();
}

function showError(message: string): void {
  toast.textContent = message;
  toast.hidden = false;
  if (toastTimer !== null) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    toast.hidden = true;
  }, 3000);
}

/** This page's script: names the build, to notice a newer one. */
const runningBuild = document.querySelector<HTMLScriptElement>('script[type="module"]')?.getAttribute("src") ?? null;
/** Kept across the reload itself, to keep reloads from looping. */
const LAST_RELOAD_KEY = "remote-coding:last-reload";

/** Through adb, a long drop gets advice on what to check on the phone. */
const local = isLocal(location.hostname);
let linkStatus: Status = "connecting";
/** When the link last went down; null while it is up. */
let downSince: number | null = null;

/** Claude's latest desktop action and when it arrived. */
let lastActivity: { activity: ClaudeActivity; at: number } | null = null;

function showActivity(): void {
  const text = lastActivity === null ? null : activityText(lastActivity.activity, Date.now() - lastActivity.at);
  if (text === null) lastActivity = null;
  activityLine.hidden = text === null;
  activityLine.textContent = text ?? "";
  activityLine.classList.toggle("running", lastActivity?.activity.running ?? false);
}

// "há 12 s" counts up, and a finished action hides once it is old.
setInterval(() => {
  if (lastActivity !== null) showActivity();
}, 1000);

function showStatus(): void {
  status.textContent = statusText(linkStatus, local, downSince === null ? 0 : Date.now() - downSince);
}

// The advice appears while retries keep failing, with no new status to
// trigger it.
setInterval(() => {
  if (downSince !== null) showStatus();
}, 5000);

function setStatus(value: Status): void {
  if (value === "open" && runningBuild !== null) {
    // Connected (after a deploy, or opening): reload if the build changed.
    void newBuildServed(runningBuild, () =>
      fetch("/", { cache: "no-store" }).then((response) => {
        if (!response.ok) throw new Error(`index: ${String(response.status)}`);
        return response.text();
      }),
    ).then((changed) => {
      const stored = sessionStorage.getItem(LAST_RELOAD_KEY);
      const now = Date.now();
      if (changed && reloadAllowed(stored === null ? null : Number(stored), now)) {
        sessionStorage.setItem(LAST_RELOAD_KEY, String(now));
        location.reload();
      }
    });
  }
  if (value === "closed" && streaming) {
    // A drop, or the PC refusing the stream (session gone): find out which.
    void refresh();
  }
  status.className = value;
  linkStatus = value;
  if (value === "open") {
    downSince = null;
  } else {
    downSince ??= Date.now();
  }
  showStatus();
  if (value === "open") {
    // A new connection starts with the daemon's default size: ask again.
    lastConfigure = { width: 0, height: 0 };
    configure(true);
  }
}

const connection = new Connection(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`, {
  status: setStatus,
  message(message) {
    if (message.type === "error") {
      showError(message.message);
      return;
    }
    if (message.type === "control") {
      controlAllowed = message.allowed;
      viewOnly.hidden = message.allowed;
      return;
    }
    if (message.type === "chat") {
      chat.handle(message.event);
      return;
    }
    if (message.type === "activity") {
      lastActivity = { activity: message.activity, at: Date.now() };
      showActivity();
      return;
    }
    if (message.type === "ended") {
      stopStreaming();
      void refresh(endMessage(message.reason));
      return;
    }
    const screenChanged =
      view === null || view.screen_width !== message.screen_width || view.screen_height !== message.screen_height;
    view = message;
    const info = canvasInfo();
    viewport = screenChanged || viewport === null ? fitted(view, info) : clamp(viewport, view, info);
    configureSoon();
  },
  frame(jpeg) {
    // Decoding is asynchronous: a slow decode must not draw over a newer one.
    const sequence = ++frameSequence;
    void createImageBitmap(jpeg).then((bitmap) => {
      if (sequence < shownSequence) {
        bitmap.close();
        return;
      }
      shownSequence = sequence;
      frame?.close();
      frame = bitmap;
      draw();
    });
  },
});

function pointAt(event: MouseEvent): { x: number; y: number } {
  const bounds = canvas.getBoundingClientRect();
  return { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
}

/** Where a drag in progress holds the button; null when none is. */
let dragAt: { x: number; y: number } | null = null;
/** A move waiting for the next animation frame. */
let dragMoveFrame: number | null = null;

const dragModeButton = element("drag-mode", HTMLButtonElement);
dragModeButton.addEventListener("click", () => {
  gestures.dragMode = !gestures.dragMode;
  dragModeButton.classList.toggle("on", gestures.dragMode);
  dragModeButton.setAttribute("aria-pressed", String(gestures.dragMode));
  dragModeButton.title = gestures.dragMode ? "Um dedo arrasta no PC" : "Um dedo move a vista";
  showError(gestures.dragMode ? "Um dedo arrasta no PC (dois dedos: zoom)" : "Um dedo move a vista");
});

function act(gesture: Gesture): void {
  if (view === null || viewport === null) return;
  const info = canvasInfo();
  switch (gesture.kind) {
    case "tap": {
      const target = screenPixel(viewport, view, gesture.at);
      if (target === null) return;
      lastTap = target;
      send({ type: "click", ...target, button: "left", count: 1 });
      return;
    }
    case "longPress": {
      const target = screenPixel(viewport, view, gesture.at);
      if (target === null) return;
      navigator.vibrate?.(30);
      send({ type: "click", ...target, button: "right", count: 1 });
      return;
    }
    case "doubleTap": {
      // The first tap already clicked: one more click on that same pixel,
      // within the PC's double-click time, makes the double click (a click
      // of two would make three).
      const target = lastTap ?? screenPixel(viewport, view, gesture.at);
      if (target === null) return;
      send({ type: "click", ...target, button: "left", count: 1 });
      return;
    }
    case "pan":
      // Moving the view by hand: it now shows what the user chose.
      lastTap = null;
      viewport = pan(viewport, view, info, gesture.delta);
      draw();
      return;
    case "dragStart": {
      const target = screenPixel(viewport, view, gesture.at);
      // Started off the picture (the black bars): nothing to grab.
      dragAt = target;
      if (target !== null) send({ type: "press", ...target, button: "left" });
      return;
    }
    case "dragMove": {
      const target = screenPixel(viewport, view, gesture.at);
      if (dragAt === null || target === null) return;
      dragAt = target;
      // At most one move per frame: touch events come faster than the
      // screen is redrawn, and every move costs a round of X input.
      dragMoveFrame ??= requestAnimationFrame(() => {
        dragMoveFrame = null;
        if (dragAt !== null) send({ type: "move", ...dragAt });
      });
      return;
    }
    case "dragEnd": {
      if (dragMoveFrame !== null) cancelAnimationFrame(dragMoveFrame);
      dragMoveFrame = null;
      const target = screenPixel(viewport, view, gesture.at) ?? dragAt;
      if (dragAt !== null && target !== null) send({ type: "release", ...target, button: "left" });
      dragAt = null;
      return;
    }
    case "pinch":
      lastTap = null;
      viewport = zoomAt(viewport, view, info, gesture.center, gesture.factor);
      draw();
      return;
    case "scroll": {
      const target = screenPixel(viewport, view, gesture.at);
      for (const notch of scroll.add(gesture.delta)) {
        if (target !== null) send({ type: "scroll", ...target, direction: notch.direction, amount: notch.amount });
      }
      return;
    }
    case "settled":
      scroll.reset();
      configureSoon();
      return;
  }
}

let ticker: ReturnType<typeof setInterval> | null = null;
/** Pointers currently down; the long-press ticker runs only while any is. */
const down = new Set<number>();

function run(found: Gesture[]): void {
  for (const gesture of found) act(gesture);
}

canvas.addEventListener("pointerdown", (event) => {
  canvas.setPointerCapture(event.pointerId);
  down.add(event.pointerId);
  run(gestures.down(event.pointerId, pointAt(event), event.timeStamp));
  ticker ??= setInterval(() => run(gestures.tick(performance.now())), TICK_MS);
});
canvas.addEventListener("pointermove", (event) => {
  run(gestures.move(event.pointerId, pointAt(event), event.timeStamp));
});
const lifted = (event: PointerEvent, cancelled: boolean): void => {
  run(cancelled ? gestures.cancel(event.pointerId) : gestures.up(event.pointerId, pointAt(event), event.timeStamp));
  down.delete(event.pointerId);
  if (ticker !== null && down.size === 0) {
    clearInterval(ticker);
    ticker = null;
  }
};
canvas.addEventListener("pointerup", (event) => lifted(event, false));
canvas.addEventListener("pointercancel", (event) => lifted(event, true));
canvas.addEventListener("contextmenu", (event) => event.preventDefault());

// A mouse wheel (the page opened on a computer) scrolls the PC directly.
canvas.addEventListener(
  "wheel",
  (event) => {
    event.preventDefault();
    if (view === null || viewport === null) return;
    const target = screenPixel(viewport, view, pointAt(event));
    if (target === null || event.deltaY === 0) return;
    send({ type: "scroll", ...target, direction: event.deltaY > 0 ? "down" : "up", amount: 1 });
  },
  { passive: false },
);

// The phone keyboard writes into the hidden field; what changes is sent.
let typed = "";
keys.addEventListener("input", () => {
  for (const message of textMessages(typed, keys.value)) send(message);
  typed = keys.value;
});
keys.addEventListener("compositionend", () => {
  // The word is final: start the next one from an empty field, so the
  // field never grows and a later rewrite cannot reach old text.
  if (keys.value.endsWith(" ")) {
    keys.value = "";
    typed = "";
  }
});
keys.addEventListener("keydown", (event) => {
  const combination = keyCombination(event);
  if (combination === null) return;
  // Backspace with text in the field is a change of the field (handled by
  // "input"); on an empty field there is no change to see, so send it.
  if (combination === "BackSpace" && keys.value !== "") return;
  event.preventDefault();
  send({ type: "key", keys: combination });
  if (combination === "Return") {
    keys.value = "";
    typed = "";
  }
});

element("kbd", HTMLButtonElement).addEventListener("click", () => {
  keys.value = "";
  typed = "";
  // Android's back closes the keyboard but leaves the field focused, and
  // focusing a focused field does not reopen it.
  keys.blur();
  keys.focus();
});
element("esc", HTMLButtonElement).addEventListener("click", () => send({ type: "key", keys: "Escape" }));
element("super", HTMLButtonElement).addEventListener("click", () => send({ type: "key", keys: "super" }));
element("fit", HTMLButtonElement).addEventListener("click", () => {
  if (view === null) return;
  lastTap = null;
  viewport = fitted(view, canvasInfo());
  draw();
  configureSoon();
});

// Hides the browser's own bars, which take most of a phone held sideways.
// The installed app opens like this already (manifest: fullscreen), so it
// has no use for the button.
const fullButton = element("full", HTMLButtonElement);
// Checked once, at load: later, the button's own fullscreen matches
// display-mode too, and the button must stay to leave it.
const installed = window.matchMedia("(display-mode: fullscreen), (display-mode: standalone)").matches;
if (installed || !document.fullscreenEnabled) fullButton.hidden = true;
fullButton.addEventListener("click", () => {
  if (document.fullscreenElement === null) {
    void document.documentElement.requestFullscreen({ navigationUI: "hide" }).catch(() => {
      showError("o navegador recusou a tela cheia");
    });
  } else {
    void document.exitFullscreen();
  }
});
document.addEventListener("fullscreenchange", () => {
  element("full-label", HTMLSpanElement).textContent = document.fullscreenElement === null ? "Tela cheia" : "Sair da tela cheia";
});

/** The part of the VirtualKeyboard API used here (Chrome; not in lib.dom). */
interface VirtualKeyboard extends EventTarget {
  overlaysContent: boolean;
  readonly boundingRect: DOMRect;
}

let keyboardHeight = 0;

/** The most of the window the keyboard may take: the canvas keeps the rest. */
const KEYBOARD_MAX_SHARE = 0.75;

/** Fits the canvas above the on-screen keyboard (0 when it is closed). */
function setKeyboard(height: number): void {
  // A report as tall as the window (seen mid-transition) would leave no
  // canvas at all.
  const limit = window.innerHeight * KEYBOARD_MAX_SHARE;
  const rounded = Math.max(0, Math.round(Math.min(height, limit)));
  if (rounded === keyboardHeight) return;
  keyboardHeight = rounded;
  document.documentElement.style.setProperty("--keyboard", `${rounded}px`);
  document.body.classList.toggle("typing", rounded > 0);
  resize();
}

// Fullscreen (the installed app) never resizes the page for the keyboard,
// it only covers it: measure the keyboard instead. The VirtualKeyboard API
// reports it exactly; elsewhere the visual viewport shrinks by its height.
const virtualKeyboard = (navigator as Navigator & { virtualKeyboard?: VirtualKeyboard }).virtualKeyboard;
if (virtualKeyboard !== undefined) {
  virtualKeyboard.overlaysContent = true;
  virtualKeyboard.addEventListener("geometrychange", () => setKeyboard(virtualKeyboard.boundingRect.height));
} else if (window.visualViewport !== null) {
  const visual = window.visualViewport;
  visual.addEventListener("resize", () => setKeyboard(window.innerHeight - visual.height - visual.offsetTop));
}

// Without the field the keyboard is gone, even if no geometry event said so.
keys.addEventListener("blur", () => setKeyboard(0));

window.addEventListener("resize", resize);
resize();

// The chat with Claude Code on the PC: acting through it is control, so
// it goes through `send` (refused while the PC allows only viewing);
// `ask` is the menu's quiet questions (voice, account), which need no error.
const chat = setupChat({
  send(command) {
    if (!controlAllowed) {
      showError("Controle desligado no PC: só visualização.");
      return false;
    }
    if (!connection.send({ type: "chat", command })) {
      showError("Sem conexão com o PC.");
      return false;
    }
    return true;
  },
  ask(command) {
    if (controlAllowed) connection.send({ type: "chat", command });
  },
  layoutChanged: resize,
  showError,
});
// Signing in. The stream runs only with a session; otherwise a panel says
// what to do (pair on the PC, set up TOTP, type a code).
const api = new AuthApi();
/** Whether the connection is meant to run (it reconnects on its own). */
let streaming = false;

function startStreaming(): void {
  if (streaming) return;
  streaming = true;
  connection.connect();
}

function stopStreaming(): void {
  streaming = false;
  connection.stop();
  frame?.close();
  frame = null;
  draw();
}

function showPanel(message: string, note: string | null, form: boolean): void {
  document.body.classList.add("signed-out");
  authPanel.hidden = false;
  authMessage.textContent = message;
  authNote.textContent = note ?? "";
  authNote.hidden = note === null;
  loginForm.hidden = !form;
  keys.blur();
  if (form) codeInput.focus();
}

function hidePanel(): void {
  document.body.classList.remove("signed-out");
  authPanel.hidden = true;
}

/** Asks the PC where this phone stands and acts on it; `note` (why we got
 * here, such as a revocation) is shown above the next step. */
async function refresh(note: string | null = null): Promise<void> {
  const current = await api.status();
  if (current === null) {
    // The PC is not reachable: the connection keeps retrying, or this page
    // tries again when it is opened next.
    if (!streaming) showPanel(local ? LOCAL_HELP : "Sem conexão com o PC.", note, false);
    return;
  }
  // The other way in (local via adb, or the domain), in the menu and
  // under the sign-in panel: plain links, the browser does the rest.
  for (const [link, label] of [
    [element("switch-way", HTMLAnchorElement), element("switch-way-label", HTMLSpanElement)],
    [element("auth-switch-way", HTMLAnchorElement), element("auth-switch-way", HTMLAnchorElement)],
  ] as const) {
    link.hidden = current.other_way === null;
    if (current.other_way !== null) {
      link.href = current.other_way.url;
      label.textContent = switchLabel(current.other_way.kind);
    }
  }
  const step = stepMessage(current.state);
  if (step === null) {
    hidePanel();
    startStreaming();
    return;
  }
  stopStreaming();
  const locked =
    current.locked_seconds === null
      ? null
      : `Muitas tentativas erradas. Tente de novo em ${String(current.locked_seconds)} s.`;
  showPanel(step, locked ?? note, current.state === "sign_in");
}

loginForm.addEventListener("submit", (event) => {
  event.preventDefault();
  const code = codeInput.value;
  codeInput.value = "";
  void api.login(code).then((outcome) => {
    if (outcome.ok) {
      void refresh();
    } else {
      showPanel(stepMessage("sign_in") ?? "", outcome.message, true);
    }
  });
});

const menuButton = element("menu-button", HTMLButtonElement);
const menu = element("menu", HTMLDivElement);

let menuOpen = false;

function setMenu(open: boolean): void {
  menuOpen = open;
  menu.hidden = !open;
  element("menu-backdrop", HTMLDivElement).hidden = !open;
  menuButton.setAttribute("aria-expanded", String(open));
}

menuButton.addEventListener("click", () => setMenu(!menuOpen));
// Any touch elsewhere closes it without doing anything: it lands on the
// backdrop, which covers the screen and the chat.
document.addEventListener(
  "pointerdown",
  (event) => {
    if (menuOpen && !(event.target instanceof Node && element("menu-wrap", HTMLDivElement).contains(event.target))) {
      setMenu(false);
    }
  },
  { capture: true },
);

element("logout", HTMLButtonElement).addEventListener("click", () => {
  setMenu(false);
  stopStreaming();
  void api.logout().then(() => refresh(endMessage("logged_out")));
});

async function start(): Promise<void> {
  const pairCode = pairCodeFrom(location.hash);
  let note: string | null = null;
  if (pairCode !== null) {
    // Out of the address bar and history: the code is single-use anyway,
    // but nothing should keep it around.
    history.replaceState(null, "", location.pathname);
    const outcome = await api.pair(pairCode);
    note = outcome.ok ? "Aparelho pareado." : outcome.message;
  }
  await refresh(note);
}

void start();

if ("serviceWorker" in navigator) {
  void navigator.serviceWorker.register("/sw.js");
}
