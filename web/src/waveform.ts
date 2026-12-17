// The live waveform shown while a recording for Whisper runs, in place of
// the text box: its words only come back at the end, so the bars are what
// tells the person the microphone hears them. Thin rounded bars, the newest
// on the right, each the loudness of a moment, sliding left as time goes.
// The numbers (loudness, bars) are here and tested; the drawing is not.

/** How often a new bar is taken, in milliseconds. */
export const BAR_MS = 70;

/** A bar's width and the gap after it, in CSS pixels. */
const BAR_WIDTH = 3;
const BAR_GAP = 2;

/** The shortest bar: silence still shows a dotted line, not nothing. */
const MIN_BAR = 3;

/** How loud a moment is, 0 to 1, from the microphone's samples (-1 to 1).
 * Speech sits far below full scale, so the RMS is raised and its square
 * root taken: a normal voice fills most of the height, silence stays low. */
export function loudness(samples: ArrayLike<number>): number {
  if (samples.length === 0) return 0;
  let sum = 0;
  for (let i = 0; i < samples.length; i++) {
    const sample = samples[i] ?? 0;
    sum += sample * sample;
  }
  const rms = Math.sqrt(sum / samples.length);
  return Math.min(1, Math.sqrt(rms * 4));
}

/** How many bars fit in `width` CSS pixels. */
export function barCount(width: number): number {
  return Math.max(0, Math.floor((width + BAR_GAP) / (BAR_WIDTH + BAR_GAP)));
}

/** The last loudness values, at most `size`, oldest first. */
export class Levels {
  private values: number[] = [];

  constructor(private size: number) {}

  push(level: number): void {
    this.values.push(level);
    this.trim();
  }

  /** A new size (the canvas grew or shrank), keeping the newest. */
  resize(size: number): void {
    this.size = size;
    this.trim();
  }

  private trim(): void {
    if (this.values.length > this.size) this.values.splice(0, this.values.length - this.size);
  }

  clear(): void {
    this.values = [];
  }

  get all(): readonly number[] {
    return this.values;
  }
}

/** A bar's height in pixels, for a loudness and the canvas's height. */
export function barHeight(level: number, height: number): number {
  return Math.max(MIN_BAR, Math.round(level * height));
}

/** Formats the time recorded, `m:ss`. */
export function elapsed(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${String(Math.floor(seconds / 60))}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The waveform on a canvas, fed by a microphone's stream. */
export class Waveform {
  private context: AudioContext | null = null;
  private frame = 0;
  private started = 0;
  private lastBar = 0;
  private readonly levels = new Levels(0);

  /** `tick` hears the time recorded, once a frame. */
  constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly tick: (ms: number) => void,
  ) {}

  /** Starts listening to `stream` and drawing. */
  start(stream: MediaStream): void {
    this.stop();
    this.levels.clear();
    const context = new AudioContext();
    // Created after the microphone's permission came back, no longer in the
    // tap: some browsers start it suspended.
    void context.resume();
    const analyser = context.createAnalyser();
    analyser.fftSize = 1024;
    context.createMediaStreamSource(stream).connect(analyser);
    this.context = context;
    const samples = new Float32Array(analyser.fftSize);
    this.started = performance.now();
    this.lastBar = 0;
    const loop = (now: number): void => {
      if (this.context !== context) return;
      if (now - this.lastBar >= BAR_MS) {
        analyser.getFloatTimeDomainData(samples);
        this.levels.push(loudness(samples));
        this.lastBar = now;
      }
      this.draw();
      this.tick(now - this.started);
      this.frame = requestAnimationFrame(loop);
    };
    this.frame = requestAnimationFrame(loop);
  }

  /** Stops listening; the bars drawn stay, as they were. */
  stop(): void {
    cancelAnimationFrame(this.frame);
    const context = this.context;
    this.context = null;
    if (context !== null) void context.close();
  }

  private draw(): void {
    const ratio = window.devicePixelRatio || 1;
    const width = this.canvas.clientWidth;
    const height = this.canvas.clientHeight;
    if (this.canvas.width !== Math.round(width * ratio) || this.canvas.height !== Math.round(height * ratio)) {
      this.canvas.width = Math.round(width * ratio);
      this.canvas.height = Math.round(height * ratio);
    }
    const bars = barCount(width);
    this.levels.resize(bars);
    const draw = this.canvas.getContext("2d");
    if (draw === null) return;
    draw.setTransform(ratio, 0, 0, ratio, 0, 0);
    draw.clearRect(0, 0, width, height);
    draw.fillStyle = getComputedStyle(this.canvas).color;
    const values = this.levels.all;
    // Right-aligned: the newest bar at the right edge, the empty room (at
    // the start) on the left, filling as the recording goes on.
    const offset = (bars - values.length) * (BAR_WIDTH + BAR_GAP);
    values.forEach((level, i) => {
      const bar = barHeight(level, height);
      draw.beginPath();
      draw.roundRect(offset + i * (BAR_WIDTH + BAR_GAP), (height - bar) / 2, BAR_WIDTH, bar, BAR_WIDTH / 2);
      draw.fill();
    });
  }
}
