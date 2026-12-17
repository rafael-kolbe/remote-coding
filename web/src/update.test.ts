import { describe, expect, it } from "vitest";
import { RELOAD_INTERVAL_MS, buildOf, newBuildServed, reloadAllowed } from "./update";

const page = (script: string): string =>
  `<!doctype html><head><link rel="manifest" href="/manifest.webmanifest" />` +
  `<script type="module" crossorigin src="${script}"></script></head>`;

describe("buildOf", () => {
  it("finds the module script of a built page", () => {
    expect(buildOf(page("/assets/index-Vl46tzId.js"))).toBe("/assets/index-Vl46tzId.js");
  });

  it("is null for a page without one", () => {
    expect(buildOf("<!doctype html><p>502 Bad Gateway</p>")).toBeNull();
  });
});

describe("newBuildServed", () => {
  it("says yes when the served script differs", async () => {
    expect(await newBuildServed("/assets/index-old.js", () => Promise.resolve(page("/assets/index-new.js")))).toBe(true);
  });

  it("says no for the same build", async () => {
    expect(await newBuildServed("/assets/index-a.js", () => Promise.resolve(page("/assets/index-a.js")))).toBe(false);
  });

  it("says no when the index cannot be fetched or has no script", async () => {
    expect(await newBuildServed("/assets/index-a.js", () => Promise.reject(new Error("offline")))).toBe(false);
    expect(await newBuildServed("/assets/index-a.js", () => Promise.resolve("<p>error</p>"))).toBe(false);
  });
});

describe("reloadAllowed", () => {
  it("allows the first reload", () => {
    expect(reloadAllowed(null, 1000)).toBe(true);
  });

  it("refuses another one soon after", () => {
    expect(reloadAllowed(1000, 1000 + RELOAD_INTERVAL_MS - 1)).toBe(false);
  });

  it("allows it again once the interval passed", () => {
    expect(reloadAllowed(1000, 1000 + RELOAD_INTERVAL_MS)).toBe(true);
  });

  it("allows it when the clock went back (the stored time is from the future)", () => {
    expect(reloadAllowed(50_000, 1000)).toBe(true);
  });
});
