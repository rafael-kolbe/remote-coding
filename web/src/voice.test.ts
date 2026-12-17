import { describe, expect, it, vi } from "vitest";
import {
  Dictation,
  MAX_AUDIO_BYTES,
  MAX_RECORDING_MS,
  type Recognition,
  type RecognitionResultEvent,
  type RecorderLike,
  Recording,
  engineInUse,
  joinSpoken,
  toBase64,
  transcript,
} from "./voice";

class FakeRecognition implements Recognition {
  lang = "";
  continuous = true;
  interimResults = false;
  onresult: ((event: RecognitionResultEvent) => void) | null = null;
  onerror: ((event: { error: string }) => void) | null = null;
  onend: (() => void) | null = null;
  started = false;
  aborted = false;
  failOnStart = false;
  start(): void {
    if (this.failOnStart) throw new Error("already started");
    this.started = true;
  }
  stop(): void {
    this.onend?.();
  }
  abort(): void {
    this.aborted = true;
  }
  say(...parts: [string, boolean][]): void {
    this.onresult?.({ results: parts.map(([text, isFinal]) => ({ isFinal, 0: { transcript: text } })) });
  }
}

function setup(box = "") {
  const made: FakeRecognition[] = [];
  const events: string[] = [];
  let text = box;
  let failOnStart = false;
  const dictation = new Dictation(
    () => {
      const recognition = new FakeRecognition();
      recognition.failOnStart = failOnStart;
      made.push(recognition);
      return recognition;
    },
    {
      read: () => text,
      write: (value) => {
        text = value;
      },
      listening: (on) => events.push(on ? "on" : "off"),
      failed: (message) => events.push(`failed: ${message}`),
    },
  );
  const last = (): FakeRecognition => {
    const recognition = made[made.length - 1];
    if (recognition === undefined) throw new Error("no recognition");
    return recognition;
  };
  return {
    dictation,
    made,
    events,
    last,
    text: () => text,
    failNext: () => {
      failOnStart = true;
    },
  };
}

describe("joinSpoken", () => {
  it("adds what was said after the text, with one space", () => {
    expect(joinSpoken("", " abre o Slack ")).toBe("abre o Slack");
    expect(joinSpoken("oi", "tudo bem")).toBe("oi tudo bem");
    expect(joinSpoken("oi\n", "tudo bem")).toBe("oi\ntudo bem");
    expect(joinSpoken("oi", "  ")).toBe("oi");
  });
});

describe("transcript", () => {
  it("splits final words from those still guessed", () => {
    const event = {
      results: [
        { isFinal: true, 0: { transcript: "abre o " } },
        { isFinal: false, 0: { transcript: "sla" } },
      ],
    };
    expect(transcript(event)).toEqual({ final: "abre o ", guess: "sla" });
  });
});

describe("Dictation", () => {
  it("listens in Portuguese, one utterance at a time, showing the guesses", () => {
    const { dictation, last, events, text } = setup("manda");
    dictation.start();
    const recognition = last();
    expect([recognition.lang, recognition.continuous, recognition.interimResults, recognition.started]).toEqual([
      "pt-BR",
      false,
      true,
      true,
    ]);
    expect(events).toEqual(["on"]);
    recognition.say(["oi pro", false]);
    expect(text()).toBe("manda oi pro");
    recognition.say(["oi pro Danilo", true]);
    expect(text()).toBe("manda oi pro Danilo");
  });

  it("starts the next utterance after a pause, from the text so far", () => {
    const { dictation, made, last, text } = setup();
    dictation.start();
    last().say(["primeira frase", true]);
    last().stop();
    expect(made).toHaveLength(2);
    last().say(["segunda", false]);
    expect(text()).toBe("primeira frase segunda");
    expect(dictation.active).toBe(true);
  });

  it("stops when asked, keeping the words and starting nothing more", () => {
    const { dictation, made, last, events, text } = setup();
    dictation.start();
    const recognition = last();
    recognition.say(["fica", true]);
    dictation.stop();
    expect(recognition.aborted).toBe(true);
    expect(events).toEqual(["on", "off"]);
    expect(dictation.active).toBe(false);
    // A late end or result from the stopped recognition changes nothing.
    recognition.onend?.();
    recognition.onresult?.({ results: [{ isFinal: true, 0: { transcript: "tarde" } }] });
    expect(made).toHaveLength(1);
    expect(text()).toBe("fica");
  });

  it("goes on through silence, stops on a refused microphone", () => {
    const { dictation, last, events } = setup();
    dictation.start();
    last().onerror?.({ error: "no-speech" });
    expect(dictation.active).toBe(true);
    last().onerror?.({ error: "not-allowed" });
    expect(dictation.active).toBe(false);
    expect(events[1]).toBe("off");
    expect(events[2]).toMatch(/^failed: O navegador não deixou usar o microfone/);
  });

  it("stops when the browser will not start listening", () => {
    const { dictation, events, failNext } = setup();
    failNext();
    dictation.start();
    expect(dictation.active).toBe(false);
    expect(events).toEqual(["on", "off", "failed: Não consegui ligar o microfone."]);
  });
});

describe("engineInUse", () => {
  it("is Whisper when the PC has it and nothing else was chosen", () => {
    expect(engineInUse(null, true, true)).toBe("whisper");
    expect(engineInUse(null, true, false)).toBe("google");
    expect(engineInUse(null, false, false)).toBeNull();
  });

  it("is the one chosen while it is there, else the other", () => {
    expect(engineInUse("google", true, true)).toBe("google");
    expect(engineInUse("whisper", true, false)).toBe("google");
    expect(engineInUse("google", false, true)).toBe("whisper");
  });
});

describe("toBase64", () => {
  it("encodes long recordings in pieces", () => {
    const bytes = new Uint8Array(100_000).map((_, i) => i % 256);
    expect(atob(toBase64(bytes)).length).toBe(100_000);
    expect(toBase64(new Uint8Array([104, 105]))).toBe("aGk=");
  });
});

class FakeRecorder implements RecorderLike {
  mimeType = "audio/webm;codecs=opus";
  ondataavailable: ((event: { data: Blob }) => void) | null = null;
  onstop: (() => void) | null = null;
  started = false;
  constructor(private readonly bytes: number) {}
  start(): void {
    this.started = true;
  }
  stop(): void {
    this.ondataavailable?.({ data: new Blob([new Uint8Array(this.bytes)]) });
    this.onstop?.();
  }
}

function recordingSetup(bytes = 1000, refused = false) {
  const events: string[] = [];
  const tracks = { stopped: 0 };
  const stream = { getTracks: () => [{ stop: () => (tracks.stopped += 1) }] } as unknown as MediaStream;
  let made: FakeRecorder | null = null;
  const recording = new Recording(
    {
      microphone: () => (refused ? Promise.reject(new Error("denied")) : Promise.resolve(stream)),
      recorder: () => (made = new FakeRecorder(bytes)),
    },
    {
      listening: (on) => events.push(on ? "on" : "off"),
      heard: (heard) => events.push(heard === stream ? "heard" : "heard another"),
      recorded: (audio, mime) => events.push(`recorded ${String(audio.size)} ${mime}`),
      failed: (message) => events.push(`failed: ${message}`),
    },
  );
  return { recording, events, tracks, made: () => made };
}

describe("Recording", () => {
  it("records until stopped, then hands the audio over and frees the microphone", async () => {
    const { recording, events, tracks, made } = recordingSetup();
    await recording.start();
    expect(made()?.started).toBe(true);
    expect(recording.active).toBe(true);
    recording.stop();
    expect(events).toEqual(["on", "heard", "off", "recorded 1000 audio/webm;codecs=opus"]);
    expect(tracks.stopped).toBe(1);
    expect(recording.active).toBe(false);
  });

  it("throws the audio away when cancelled, freeing the microphone, and records again after", async () => {
    const { recording, events, tracks } = recordingSetup();
    await recording.start();
    recording.cancel();
    expect(events).toEqual(["on", "heard", "off"]);
    expect(tracks.stopped).toBe(1);
    expect(recording.active).toBe(false);
    await recording.start();
    recording.stop();
    expect(events.at(-1)).toBe("recorded 1000 audio/webm;codecs=opus");
  });

  it("cancels a start still waiting for the microphone", async () => {
    const { recording, events, tracks } = recordingSetup();
    const started = recording.start();
    recording.cancel();
    await started;
    expect(events).toEqual([]);
    expect(tracks.stopped).toBe(1);
    expect(recording.active).toBe(false);
  });

  it("stops by itself after the longest recording", async () => {
    vi.useFakeTimers();
    const { recording, events } = recordingSetup();
    await recording.start();
    vi.advanceTimersByTime(MAX_RECORDING_MS);
    expect(events).toContain("off");
    vi.useRealTimers();
  });

  it("says so when the microphone is refused, or the recording is empty or too long", async () => {
    const refused = recordingSetup(1000, true);
    await refused.recording.start();
    expect(refused.events).toEqual(["failed: O navegador não deixou usar o microfone: permita nas configurações do site."]);
    for (const [bytes, message] of [
      [0, "failed: Nada foi gravado."],
      [MAX_AUDIO_BYTES + 1, "failed: Gravação longa demais."],
    ] as const) {
      const { recording, events } = recordingSetup(bytes);
      await recording.start();
      recording.stop();
      expect(events[3]).toBe(message);
    }
  });
});
