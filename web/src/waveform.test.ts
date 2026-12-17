import { describe, expect, it } from "vitest";
import { Levels, barCount, barHeight, elapsed, loudness } from "./waveform";

describe("loudness", () => {
  it("is 0 for silence and for no samples", () => {
    expect(loudness([])).toBe(0);
    expect(loudness(new Float32Array(512))).toBe(0);
  });

  it("grows with the voice and never passes 1", () => {
    const quiet = loudness(new Float32Array(512).fill(0.01));
    const speech = loudness(new Float32Array(512).fill(0.1));
    expect(quiet).toBeGreaterThan(0);
    expect(speech).toBeGreaterThan(quiet);
    expect(speech).toBeGreaterThan(0.5);
    expect(loudness(new Float32Array(512).fill(1))).toBe(1);
    expect(loudness(new Float32Array(512).fill(-1))).toBe(1);
  });
});

describe("bars", () => {
  it("fits bars and gaps in the width", () => {
    expect(barCount(0)).toBe(0);
    expect(barCount(3)).toBe(1);
    expect(barCount(8)).toBe(2);
    expect(barCount(100)).toBe(20);
  });

  it("keeps a dot for silence and fills the height at full loudness", () => {
    expect(barHeight(0, 32)).toBe(3);
    expect(barHeight(0.5, 32)).toBe(16);
    expect(barHeight(1, 32)).toBe(32);
  });
});

describe("Levels", () => {
  it("keeps the newest values, oldest first", () => {
    const levels = new Levels(3);
    for (const value of [0.1, 0.2, 0.3, 0.4]) levels.push(value);
    expect(levels.all).toEqual([0.2, 0.3, 0.4]);
  });

  it("drops the oldest when it shrinks, and starts empty after clear", () => {
    const levels = new Levels(4);
    for (const value of [0.1, 0.2, 0.3, 0.4]) levels.push(value);
    levels.resize(2);
    expect(levels.all).toEqual([0.3, 0.4]);
    levels.resize(5);
    levels.push(0.5);
    expect(levels.all).toEqual([0.3, 0.4, 0.5]);
    levels.clear();
    expect(levels.all).toEqual([]);
  });
});

describe("elapsed", () => {
  it("reads as minutes and seconds", () => {
    expect(elapsed(0)).toBe("0:00");
    expect(elapsed(9_999)).toBe("0:09");
    expect(elapsed(75_000)).toBe("1:15");
    expect(elapsed(-5)).toBe("0:00");
  });
});
