import { describe, expect, it } from "vitest";
import { buildOf, newBuildServed } from "./update";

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
