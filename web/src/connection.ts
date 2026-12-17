// The WebSocket to the daemon: typed messages out, views, frames and
// errors in, and reconnection with backoff when the link drops (the phone
// sleeping, a tunnel hiccup).

import type { ClientMessage } from "./protocol/ClientMessage";
import type { ServerMessage } from "./protocol/ServerMessage";

export type Status = "connecting" | "open" | "closed";

export interface Handlers {
  status(status: Status): void;
  message(message: ServerMessage): void;
  frame(jpeg: Blob): void;
}

/** The part of the browser's WebSocket this module uses; fakes in tests. */
export interface SocketLike {
  binaryType: BinaryType;
  readyState: number;
  onopen: ((event: Event) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  send(data: string): void;
  close(): void;
}

/** After this long without the PC, the local way tells what to check on the
 * phone: the PC's watcher (scripts/phone.py) gets the same minute to find the
 * phone again on its own first. */
export const HELP_AFTER_MS = 60_000;

/** What to check on the phone when the local way (adb) stays down: there,
 * the phone's Wi-Fi and its wireless debugging decide the link. */
export const LOCAL_HELP =
  "Sem conexão com o PC. Deixe o celular no mesmo Wi-Fi do PC, com a Depuração sem fio ligada " +
  "(Opções do desenvolvedor): o PC reconecta sozinho quando encontrar o celular.";

/** Whether this page came in the local way: `adb reverse` serves it on the
 * phone's own localhost. */
export function isLocal(hostname: string): boolean {
  return hostname === "localhost" || hostname === "127.0.0.1";
}

/** The status line, given how long the link has been down (0 while it is up). */
export function statusText(status: Status, local: boolean, downForMs: number): string {
  if (status === "open") return "";
  if (local && downForMs >= HELP_AFTER_MS) return LOCAL_HELP;
  if (local && status === "closed") return "desconectado: o PC está procurando o celular…";
  return status === "connecting" ? "conectando…" : "desconectado";
}

const OPEN = 1;
const FIRST_RETRY_MS = 500;
const LAST_RETRY_MS = 5000;

export class Connection {
  private socket: SocketLike | null = null;
  private retry = FIRST_RETRY_MS;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopped = false;

  constructor(
    private readonly url: string,
    private readonly handlers: Handlers,
    private readonly open: (url: string) => SocketLike = (url) => new WebSocket(url),
    // A wrapper, not setTimeout itself: called as this.schedule(), the
    // browser's setTimeout throws "Illegal invocation" (wrong `this`), and
    // the connection would never retry.
    private readonly schedule: (run: () => void, ms: number) => ReturnType<typeof setTimeout> = (run, ms) =>
      setTimeout(run, ms),
  ) {}

  connect(): void {
    this.stopped = false;
    this.handlers.status("connecting");
    const socket = this.open(this.url);
    socket.binaryType = "blob";
    socket.onopen = () => {
      this.retry = FIRST_RETRY_MS;
      this.handlers.status("open");
    };
    socket.onmessage = (event) => {
      if (event.data instanceof Blob) {
        this.handlers.frame(event.data);
      } else if (typeof event.data === "string") {
        this.handlers.message(JSON.parse(event.data) as ServerMessage);
      }
    };
    socket.onclose = () => {
      this.socket = null;
      this.handlers.status("closed");
      if (!this.stopped) {
        this.timer = this.schedule(() => this.connect(), this.retry);
        this.retry = Math.min(LAST_RETRY_MS, this.retry * 2);
      }
    };
    this.socket = socket;
  }

  /** Sends when connected; input while disconnected is dropped, never replayed late. */
  send(message: ClientMessage): boolean {
    if (this.socket?.readyState !== OPEN) {
      return false;
    }
    this.socket.send(JSON.stringify(message));
    return true;
  }

  /** Closes and stays closed. */
  stop(): void {
    this.stopped = true;
    if (this.timer !== null) {
      clearTimeout(this.timer);
    }
    this.socket?.close();
  }
}
