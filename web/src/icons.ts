// The app's icons: Lucide's (lucide.dev), one style for every button, drawn
// as inline SVG in the text's colour. Only the icons named here are bundled.
// Where Lucide has none (the Esc key), one is drawn here in its style: a
// 24-unit box, 2-wide round strokes, no fill.

import {
  ArrowLeftRight,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronRight,
  CornerLeftUp,
  Ellipsis,
  Expand,
  Folder,
  FolderOpen,
  Hand,
  History,
  type IconNode,
  Keyboard,
  LayoutGrid,
  LoaderCircle,
  LogOut,
  Maximize,
  MessageSquare,
  MessagesSquare,
  Mic,
  MousePointer2,
  Plus,
  Power,
  RefreshCw,
  Repeat2,
  ShieldCheck,
  Sparkles,
  UserRound,
  Wrench,
  X,
  Zap,
  createElement,
} from "lucide";

/** The Esc key: a keycap with its word, which `icon` writes in. The ISO
 * sign (⎋) reads as "undo" at this size. */
const ESCAPE: IconNode = [["rect", { x: "2", y: "5", width: "20", height: "14", rx: "3" }]];

const ICONS = {
  "arrow-left-right": ArrowLeftRight,
  "arrow-up": ArrowUp,
  check: Check,
  "chevron-down": ChevronDown,
  "chevron-right": ChevronRight,
  "corner-left-up": CornerLeftUp,
  ellipsis: Ellipsis,
  escape: ESCAPE,
  expand: Expand,
  folder: Folder,
  "folder-open": FolderOpen,
  hand: Hand,
  history: History,
  keyboard: Keyboard,
  "layout-grid": LayoutGrid,
  loader: LoaderCircle,
  "log-out": LogOut,
  maximize: Maximize,
  "message-square": MessageSquare,
  "messages-square": MessagesSquare,
  mic: Mic,
  "mouse-pointer": MousePointer2,
  plus: Plus,
  power: Power,
  "refresh-cw": RefreshCw,
  "repeat-2": Repeat2,
  "shield-check": ShieldCheck,
  sparkles: Sparkles,
  "user-round": UserRound,
  wrench: Wrench,
  x: X,
  zap: Zap,
} satisfies Record<string, IconNode>;

export type IconName = keyof typeof ICONS;

/** Whether `name` is one of the app's icons. */
export function isIconName(name: string): name is IconName {
  return Object.hasOwn(ICONS, name);
}

/** An icon, `size` pixels square, hidden from screen readers: the button
 * around it carries the label. */
export function icon(name: IconName, size = 20): SVGElement {
  const svg = createElement(ICONS[name], {
    width: size,
    height: size,
    "aria-hidden": "true",
    class: `icon icon-${name}`,
  });
  if (name === "escape") {
    // Text, not paths: three letters in strokes would not fit the keycap.
    const word = document.createElementNS("http://www.w3.org/2000/svg", "text");
    for (const [attribute, value] of [
      ["x", "12"],
      ["y", "14.8"],
      ["text-anchor", "middle"],
      ["font-family", "system-ui, sans-serif"],
      ["font-size", "7.5"],
      ["font-weight", "700"],
      ["fill", "currentColor"],
      ["stroke", "none"],
    ] as const) {
      word.setAttribute(attribute, value);
    }
    word.textContent = "esc";
    svg.append(word);
  }
  return svg;
}

/** Puts the icons the page asks for, `<i data-icon="name" data-size="n">`,
 * in place of their placeholders. */
export function placeIcons(root: ParentNode = document): void {
  for (const holder of root.querySelectorAll<HTMLElement>("i[data-icon]")) {
    const name = holder.dataset["icon"] ?? "";
    // index.html's names are checked by icons.test.ts: one missing here is
    // a typo, and the button keeps its label rather than breaking the page.
    if (!isIconName(name)) continue;
    const size = Number(holder.dataset["size"] ?? "20");
    holder.replaceWith(icon(name, Number.isFinite(size) && size > 0 ? size : 20));
  }
}
