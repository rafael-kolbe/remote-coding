import { describe, expect, it } from "vitest";
import { Dictation, type Recognition, type RecognitionResultEvent, joinSpoken, transcript } from "./voice";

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
