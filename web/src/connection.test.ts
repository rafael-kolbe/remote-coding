import { describe, expect, it } from "vitest";
import { Connection, type Handlers, type SocketLike, type Status } from "./connection";

class FakeSocket implements SocketLike {
  binaryType: BinaryType = "arraybuffer";
  readyState = 0;
  onopen: ((event: Event) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  sent: string[] = [];
  send(data: string): void {
    this.sent.push(data);
  }
  close(): void {
    this.readyState = 3;
    this.onclose?.(new Event("close") as CloseEvent);
  }
  opened(): void {
    this.readyState = 1;
    this.onopen?.(new Event("open"));
  }
  dropped(): void {
    this.close();
  }
}

function setup() {
  const sockets: FakeSocket[] = [];
  const statuses: Status[] = [];
  const messages: unknown[] = [];
  const delays: number[] = [];
  const pending: (() => void)[] = [];
  const handlers: Handlers = {
    status: (s) => statuses.push(s),
    message: (m) => messages.push(m),
    frame: () => {},
  };
  const connection = new Connection(
    "ws://test/ws",
    handlers,
    () => {
      const socket = new FakeSocket();
      sockets.push(socket);
      return socket;
    },
    (run, ms) => {
      delays.push(ms);
      pending.push(run);
      return 0 as unknown as ReturnType<typeof setTimeout>;
    },
  );
  return { connection, sockets, statuses, messages, delays, pending };
}

describe("Connection", () => {
  it("sends only while open and parses server messages", () => {
    const { connection, sockets, messages } = setup();
    connection.connect();
    const socket = sockets[0]!;
    expect(socket.binaryType).toBe("blob");
    expect(connection.send({ type: "key", keys: "Return" })).toBe(false);
    socket.opened();
    expect(connection.send({ type: "key", keys: "Return" })).toBe(true);
    expect(socket.sent).toEqual(['{"type":"key","keys":"Return"}']);
    socket.onmessage?.(new MessageEvent("message", { data: '{"type":"error","message":"x"}' }));
    expect(messages).toEqual([{ type: "error", message: "x" }]);
  });

  it("reconnects with growing delays, reset once a connection opens", () => {
    const { connection, sockets, delays, pending, statuses } = setup();
    connection.connect();
    sockets[0]!.dropped();
    pending.shift()!();
    sockets[1]!.dropped();
    pending.shift()!();
    expect(delays).toEqual([500, 1000]);
    sockets[2]!.opened();
    sockets[2]!.dropped();
    expect(delays).toEqual([500, 1000, 500]);
    expect(statuses).toContain("open");
  });

  it("stays closed after stop", () => {
    const { connection, sockets, delays } = setup();
    connection.connect();
    connection.stop();
    expect(sockets[0]!.readyState).toBe(3);
    expect(delays).toEqual([]);
  });
});
