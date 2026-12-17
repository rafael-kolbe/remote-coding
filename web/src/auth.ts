// Signing in, from the phone's side: the calls to the daemon's /api/ and
// the words shown at each step. The tokens themselves never reach this
// code: they live in HttpOnly cookies the browser sends on its own.

import type { ApiError } from "./protocol/ApiError";
import type { EndReason } from "./protocol/EndReason";
import type { SessionState } from "./protocol/SessionState";
import type { SessionStatus } from "./protocol/SessionStatus";
import type { Way } from "./protocol/Way";

/** The part of fetch these calls use; a fake in tests. */
export type Fetch = (url: string, init?: RequestInit) => Promise<Response>;

/** What a pairing or sign-in attempt came to. */
export type Outcome = { ok: true } | { ok: false; message: string };

/** The pairing code a QR link carries in its fragment (`#pair=…`). */
export function pairCodeFrom(hash: string): string | null {
  const match = /^#pair=([A-Za-z0-9_-]+)$/.exec(hash);
  return match?.[1] ?? null;
}

/** What to tell the user at each step; null when nothing is needed. */
export function stepMessage(state: SessionState): string | null {
  switch (state) {
    case "unpaired":
      return "Este aparelho não está pareado. No PC, rode make pair e leia o QR com a câmera do celular.";
    case "totp_missing":
      return "O PC ainda não tem o segundo fator. No PC, rode make totp-setup.";
    case "sign_in":
      return "Digite o código do app autenticador.";
    case "ready":
      return null;
  }
}

/** The label of the switch to the other way into the PC. Each way is its
 * own origin, so the phone pairs on each once. */
export function switchLabel(to: Way): string {
  switch (to) {
    case "local":
      return "Conectar local (adb)";
    case "domain":
      return "Conectar pelo domínio";
  }
}

/** Why the stream ended, for the user. */
export function endMessage(reason: EndReason): string {
  switch (reason) {
    case "revoked":
      return "Este aparelho foi revogado no PC.";
    case "expired":
      return "A sessão expirou (24 h).";
    case "logged_out":
      return "Você saiu.";
  }
}

/** A refusal from /api/, for the user. */
export function refusalMessage(error: ApiError | null): string {
  switch (error?.error) {
    case "bad_code":
      return "Código errado, expirado ou já usado.";
    case "locked":
      return `Muitas tentativas erradas. Tente de novo em ${String(error.locked_seconds ?? 0)} s.`;
    case "unpaired":
      return "Este aparelho não está pareado.";
    case "totp_missing":
      return "O PC ainda não tem o segundo fator. No PC, rode make totp-setup.";
    case "bad_request":
      return "Pedido inválido.";
    case "internal":
    case undefined:
      return "O PC não conseguiu responder. Tente de novo.";
  }
}

/** The daemon's sign-in API. */
export class AuthApi {
  constructor(private readonly fetch: Fetch = (url, init) => window.fetch(url, init)) {}

  /** Where this phone stands; null when the PC cannot be reached. */
  async status(): Promise<SessionStatus | null> {
    try {
      const response = await this.fetch("/api/session", { cache: "no-store" });
      return response.ok ? ((await response.json()) as SessionStatus) : null;
    } catch {
      return null;
    }
  }

  /** Pairs this phone with the code from the PC's QR. */
  pair(code: string): Promise<Outcome> {
    return this.post("/api/pair", { code });
  }

  /** Opens a session with a code from the authenticator app. */
  login(code: string): Promise<Outcome> {
    return this.post("/api/login", { code: code.trim() });
  }

  /** Ends this phone's session. */
  async logout(): Promise<void> {
    await this.post("/api/logout", null);
  }

  private async post(url: string, body: unknown): Promise<Outcome> {
    try {
      const response = await this.fetch(url, {
        method: "POST",
        headers: body === null ? {} : { "Content-Type": "application/json" },
        body: body === null ? null : JSON.stringify(body),
        cache: "no-store",
      });
      if (response.ok) return { ok: true };
      let error: ApiError | null = null;
      try {
        error = (await response.json()) as ApiError;
      } catch {
        // Not our JSON (a proxy's error page): the generic message.
      }
      return { ok: false, message: refusalMessage(error) };
    } catch {
      return { ok: false, message: "Sem conexão com o PC." };
    }
  }
}
