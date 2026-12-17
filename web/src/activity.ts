// What Claude does on the PC, in a line above the toolbar: the daemon tells
// when each desktop tool starts and ends, so the person watching the screen
// knows Claude is at work without switching to the Claude app to check.

import type { ClaudeActivity } from "./protocol/ClaudeActivity";

/** How long the last finished action stays in view. Claude thinks between
 * actions for seconds at a time: a line that vanished at once would look
 * like nothing is happening while the work goes on. */
export const SHOW_DONE_MS = 60_000;

/** Each tool as it runs and once it ended; `{}` is the detail. */
const PHRASES: Record<string, readonly [running: string, done: string]> = {
  screenshot: ["olhando a tela", "olhou a tela"],
  click: ["clicando", "clicou"],
  move: ["movendo o mouse", "moveu o mouse"],
  drag: ["arrastando", "arrastou"],
  scroll: ["rolando", "rolou"],
  type: ["digitando {} caracteres", "digitou {} caracteres"],
  paste: ["colando {} caracteres", "colou {} caracteres"],
  key: ["apertando {}", "apertou {}"],
  list_windows: ["vendo as janelas", "viu as janelas"],
  focus_window: ["trocando de janela", "trocou de janela"],
  close_window: ["fechando uma janela", "fechou uma janela"],
  open_app: ["abrindo {}", "abriu {}"],
  open_url: ["abrindo {}", "abriu {}"],
  open_path: ["abrindo {}", "abriu {}"],
};

/** Whole seconds or minutes since, the way a person says it. */
function ago(ms: number): string {
  const seconds = Math.max(0, Math.round(ms / 1000));
  if (seconds < 60) return `há ${String(seconds)} s`;
  return `há ${String(Math.floor(seconds / 60))} min`;
}

/** The line for `activity`, `sinceMs` after it was received; null once a
 * finished action is old enough to hide. */
export function activityText(activity: ClaudeActivity, sinceMs: number): string | null {
  if (!activity.running && sinceMs >= SHOW_DONE_MS) return null;
  const phrases = PHRASES[activity.tool];
  let phrase: string;
  if (phrases === undefined) {
    phrase = activity.running ? `usando ${activity.tool}` : `usou ${activity.tool}`;
  } else {
    const [running, done] = phrases;
    const template = activity.running ? running : done;
    const detail = activity.detail;
    // Without the detail, the sentence still reads: "abrindo" alone is odd,
    // "abrindo algo" is not.
    phrase =
      detail === null
        ? template.replace("{} caracteres", "texto").replace("{}", "algo")
        : template.replace("{} caracteres", detail === "1" ? "1 caractere" : `${detail} caracteres`).replace("{}", detail);
  }
  return activity.running ? `Claude está ${phrase}…` : `Claude ${phrase} · ${ago(sinceMs)}`;
}
