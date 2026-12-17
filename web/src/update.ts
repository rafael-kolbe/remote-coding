// Picks up a new build without reopening the app. Every deploy restarts the
// daemon, so the connection drops and comes back; on each connection (the
// first one too, in case the page itself came from a stale cache) the page
// asks the server which build it serves now and reloads if it is not the
// one running. The build is named by the hashed script Vite puts in
// index.html.

/** The page's own script in an index.html, or null if it has none. */
export function buildOf(html: string): string | null {
  const match = /<script\b[^>]*\btype="module"[^>]*\bsrc="([^"]+)"/.exec(html);
  return match?.[1] ?? null;
}

/**
 * Whether the server now serves another build than `running`. A failed
 * fetch or a page without a script says no: reloading into an error is
 * worse than staying on an old build.
 */
export async function newBuildServed(running: string, fetchIndex: () => Promise<string>): Promise<boolean> {
  try {
    const served = buildOf(await fetchIndex());
    return served !== null && served !== running;
  } catch {
    return false;
  }
}

/** The least time between two automatic reloads, in milliseconds. */
export const RELOAD_INTERVAL_MS = 30_000;

/**
 * Whether reloading again is allowed, given the time of the last automatic
 * reload (null: none yet). If a reload keeps landing on the old build, the
 * page must not reload in a loop.
 */
export function reloadAllowed(lastReload: number | null, now: number): boolean {
  return lastReload === null || !(now - lastReload < RELOAD_INTERVAL_MS && now >= lastReload);
}
