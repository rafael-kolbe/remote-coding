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
