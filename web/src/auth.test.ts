import { describe, expect, it } from "vitest";
import { AuthApi, type Fetch, endMessage, pairCodeFrom, refusalMessage, stepMessage, switchLabel } from "./auth";

function respond(status: number, body: unknown): Promise<Response> {
  return Promise.resolve(new Response(body === undefined ? null : JSON.stringify(body), { status }));
}

describe("pairCodeFrom", () => {
  it("reads the code of a pairing link", () => {
    expect(pairCodeFrom("#pair=AbC-12_x")).toBe("AbC-12_x");
  });

  it("ignores anything else", () => {
    for (const hash of ["", "#", "#pair=", "#other=abc", "#pair=a b", "#pair=abc&x=1"]) {
      expect(pairCodeFrom(hash)).toBeNull();
    }
  });
});

describe("messages", () => {
  it("say what to do at each step but the last", () => {
    expect(stepMessage("unpaired")).toContain("make pair");
    expect(stepMessage("totp_missing")).toContain("make totp-setup");
    expect(stepMessage("sign_in")).toContain("autenticador");
    expect(stepMessage("ready")).toBeNull();
  });

  it("explain refusals and endings", () => {
    expect(refusalMessage({ error: "locked", locked_seconds: 42 })).toContain("42 s");
    expect(refusalMessage({ error: "bad_code", locked_seconds: null })).toContain("Código errado");
    expect(refusalMessage(null)).toContain("Tente de novo");
    expect(endMessage("revoked")).toContain("revogado");
    expect(endMessage("expired")).toContain("expirou");
  });

  it("name the way a switch leads to", () => {
    expect(switchLabel("local")).toContain("adb");
    expect(switchLabel("domain")).toContain("domínio");
  });
});

describe("AuthApi", () => {
  it("posts codes as JSON and reports success", async () => {
    const calls: { url: string; init: RequestInit | undefined }[] = [];
    const fetch: Fetch = (url, init) => {
      calls.push({ url, init });
      return respond(204, undefined);
    };
    expect(await new AuthApi(fetch).login(" 123456 ")).toEqual({ ok: true });
    expect(calls[0]?.url).toBe("/api/login");
    expect(calls[0]?.init?.method).toBe("POST");
    expect(calls[0]?.init?.body).toBe('{"code":"123456"}');
  });

  it("turns refusals into messages", async () => {
    const api = new AuthApi(() => respond(429, { error: "locked", locked_seconds: 300 }));
    expect(await api.pair("x")).toEqual({ ok: false, message: refusalMessage({ error: "locked", locked_seconds: 300 }) });
  });

  it("survives a non-JSON error page and a dead network", async () => {
    const proxyPage = new AuthApi(() => Promise.resolve(new Response("<h1>502</h1>", { status: 502 })));
    expect(await proxyPage.login("1")).toEqual({ ok: false, message: refusalMessage(null) });
    const offline = new AuthApi(() => Promise.reject(new TypeError("offline")));
    expect(await offline.login("1")).toEqual({ ok: false, message: "Sem conexão com o PC." });
    expect(await offline.status()).toBeNull();
  });

  it("reads the session status", async () => {
    const api = new AuthApi(() => respond(200, { state: "sign_in", locked_seconds: null, other_way: null }));
    expect(await api.status()).toEqual({ state: "sign_in", locked_seconds: null, other_way: null });
  });
});
