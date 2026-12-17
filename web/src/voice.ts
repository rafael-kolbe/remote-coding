// Dictation into the chat's text box, with the browser's speech recognition
// (Chrome's Web Speech API: free, no key, good in Portuguese; the audio goes
// to Google). The words appear in the box as they are spoken, to be read
// and fixed before sending; nothing is sent by itself.
//
// Each recognition ends after a pause (one utterance at a time: Chrome on
// Android repeats words in continuous mode), and dictation starts the next
// one until the person taps the microphone again.

/** The part of the Web Speech API used here; TypeScript's DOM types lack it. */
export interface Recognition {
  lang: string;
  continuous: boolean;
  interimResults: boolean;
  onresult: ((event: RecognitionResultEvent) => void) | null;
  onerror: ((event: { error: string }) => void) | null;
  onend: (() => void) | null;
  start(): void;
  stop(): void;
  abort(): void;
}

export interface RecognitionResultEvent {
  results: ArrayLike<{ isFinal: boolean; 0: { transcript: string } }>;
}

export type RecognitionFactory = () => Recognition;

/** The browser's recognition, or `null` where there is none (Firefox, iPhone
 * outside Safari): the microphone button then stays hidden. */
export function browserRecognition(): RecognitionFactory | null {
  const scope = window as unknown as Record<string, unknown>;
  const constructor = (scope["SpeechRecognition"] ?? scope["webkitSpeechRecognition"]) as
    | (new () => Recognition)
    | undefined;
  return constructor === undefined ? null : () => new constructor();
}

/** The text box's text: what was there, then what was said. */
export function joinSpoken(before: string, spoken: string): string {
  const said = spoken.trim();
  if (said === "") return before;
  if (before === "" || /\s$/.test(before)) return before + said;
  return `${before} ${said}`;
}

/** What an utterance said so far: its final words and those still guessed. */
export function transcript(event: RecognitionResultEvent): { final: string; guess: string } {
  let final = "";
  let guess = "";
  for (let i = 0; i < event.results.length; i++) {
    const result = event.results[i];
    if (result === undefined) continue;
    if (result.isFinal) final += result[0].transcript;
    else guess += result[0].transcript;
  }
  return { final, guess };
}

/** Errors that end the dictation, in the words shown to the person; the
 * others (silence, a cut) only end one utterance, and the next starts. */
const FATAL: Record<string, string> = {
  "not-allowed": "O navegador não deixou usar o microfone: permita nas configurações do site.",
  "service-not-allowed": "O navegador não deixou usar o microfone: permita nas configurações do site.",
  "audio-capture": "Nenhum microfone encontrado.",
  network: "O reconhecimento de voz precisa de internet.",
  "language-not-supported": "O reconhecimento de voz não tem português neste celular.",
};

export interface DictationHooks {
  /** The text box's current text. */
  read(): string;
  /** Puts text in the box (what was there plus what was said). */
  write(text: string): void;
  /** Dictation started or stopped. */
  listening(on: boolean): void;
  /** It stopped on an error, said in Portuguese. */
  failed(message: string): void;
}

export class Dictation {
  private recognition: Recognition | null = null;
  /** The box's text before the current utterance. */
  private before = "";

  constructor(
    private readonly create: RecognitionFactory,
    private readonly hooks: DictationHooks,
    private readonly lang = "pt-BR",
  ) {}

  get active(): boolean {
    return this.recognition !== null;
  }

  start(): void {
    if (this.active) return;
    this.hooks.listening(true);
    this.next();
  }

  /** Stops listening; the words already heard stay in the box. */
  stop(): void {
    const recognition = this.recognition;
    if (recognition === null) return;
    this.recognition = null;
    recognition.onend = null;
    recognition.onresult = null;
    recognition.onerror = null;
    recognition.abort();
    this.hooks.listening(false);
  }

  private next(): void {
    const recognition = this.create();
    recognition.lang = this.lang;
    recognition.continuous = false;
    recognition.interimResults = true;
    this.before = this.hooks.read();
    recognition.onresult = (event) => {
      const { final, guess } = transcript(event);
      this.hooks.write(joinSpoken(this.before, final + guess));
    };
    recognition.onerror = (event) => {
      const message = FATAL[event.error];
      if (message === undefined) return;
      this.stop();
      this.hooks.failed(message);
    };
    // A pause ended the utterance: its final words are in the box (a guess
    // the browser never confirmed stays too, as the person saw it), and
    // the next one starts from there.
    recognition.onend = () => {
      if (this.recognition === recognition) this.next();
    };
    this.recognition = recognition;
    try {
      recognition.start();
    } catch {
      this.stop();
      this.hooks.failed("Não consegui ligar o microfone.");
    }
  }
}

// --- Whisper on the PC: record here, transcribe there ----------------------

/** Which speech recognition the microphone uses. */
export type Engine = "google" | "whisper";

/** The engine in use: the one chosen, when it is there; with no choice yet,
 * Whisper when the PC has it (the audio stays on the PC, and it knows the
 * English words of a Portuguese sentence), else Google; `null` with none. */
export function engineInUse(chosen: Engine | null, google: boolean, whisper: boolean): Engine | null {
  const there = { google, whisper };
  if (chosen !== null && there[chosen]) return chosen;
  if (whisper) return "whisper";
  return google ? "google" : null;
}

/** The longest recording the PC takes (the protocol's MAX_AUDIO_BYTES). */
export const MAX_AUDIO_BYTES = 3 * 1024 * 1024;

/** A recording stops by itself after this long, well within that size. */
export const MAX_RECORDING_MS = 3 * 60 * 1000;

/** Low bitrate: speech needs little, and the recording crosses the network. */
const BITS_PER_SECOND = 32_000;

/** Base64 for the protocol, in pieces: one call with every byte as an
 * argument breaks the stack on long recordings. */
export function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

/** The part of MediaRecorder used here. */
export interface RecorderLike {
  readonly mimeType: string;
  ondataavailable: ((event: { data: Blob }) => void) | null;
  onstop: (() => void) | null;
  start(): void;
  stop(): void;
}

export interface RecordingHooks {
  /** Recording started or stopped. */
  listening(on: boolean): void;
  /** The microphone's sound while it records, to show it is heard. */
  heard(stream: MediaStream): void;
  /** What was recorded, to send. */
  recorded(audio: Blob, mime: string): void;
  /** It could not record, said in Portuguese. */
  failed(message: string): void;
}

export interface RecordingDevices {
  /** The microphone (asks the person the first time). */
  microphone(): Promise<MediaStream>;
  recorder(stream: MediaStream): RecorderLike;
}

/** The browser's microphone and recorder, Opus where it can. */
export function browserRecording(): RecordingDevices | null {
  if (typeof MediaRecorder === "undefined" || navigator.mediaDevices === undefined) return null;
  const mimeType = ["audio/webm;codecs=opus", "audio/ogg;codecs=opus", "audio/mp4"].find((type) =>
    MediaRecorder.isTypeSupported(type),
  );
  return {
    microphone: () => navigator.mediaDevices.getUserMedia({ audio: true }),
    recorder: (stream) => {
      const recorder = new MediaRecorder(stream, {
        audioBitsPerSecond: BITS_PER_SECOND,
        ...(mimeType === undefined ? {} : { mimeType }),
      });
      const like: RecorderLike = {
        get mimeType() {
          return recorder.mimeType;
        },
        ondataavailable: null,
        onstop: null,
        start: () => recorder.start(),
        stop: () => recorder.stop(),
      };
      recorder.ondataavailable = (event) => like.ondataavailable?.({ data: event.data });
      recorder.onstop = () => like.onstop?.();
      return like;
    },
  };
}

/** One recording at a time, from the tap that starts it to the one that
 * stops it (or `MAX_RECORDING_MS`). */
export class Recording {
  private recorder: RecorderLike | null = null;
  private stream: MediaStream | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private starting = false;

  constructor(
    private readonly devices: RecordingDevices,
    private readonly hooks: RecordingHooks,
  ) {}

  get active(): boolean {
    return this.recorder !== null || this.starting;
  }

  async start(): Promise<void> {
    if (this.active) return;
    this.starting = true;
    let stream: MediaStream;
    try {
      stream = await this.devices.microphone();
    } catch {
      this.starting = false;
      this.hooks.failed("O navegador não deixou usar o microfone: permita nas configurações do site.");
      return;
    }
    if (!this.starting) {
      // Stopped while the browser asked for the microphone.
      for (const track of stream.getTracks()) track.stop();
      return;
    }
    this.starting = false;
    const recorder = this.devices.recorder(stream);
    const chunks: Blob[] = [];
    recorder.ondataavailable = (event) => chunks.push(event.data);
    recorder.onstop = () => {
      const audio = new Blob(chunks, { type: recorder.mimeType });
      if (audio.size === 0) this.hooks.failed("Nada foi gravado.");
      else if (audio.size > MAX_AUDIO_BYTES) this.hooks.failed("Gravação longa demais.");
      else this.hooks.recorded(audio, recorder.mimeType);
    };
    this.recorder = recorder;
    this.stream = stream;
    recorder.start();
    this.timer = setTimeout(() => this.stop(), MAX_RECORDING_MS);
    this.hooks.listening(true);
    this.hooks.heard(stream);
  }

  /** Stops, throwing away what was recorded. */
  cancel(): void {
    // Its stop may come after a new recording started: only this one's
    // handler is dropped.
    if (this.recorder !== null) this.recorder.onstop = null;
    this.stop();
  }

  /** Stops, and hands over what was recorded. */
  stop(): void {
    this.starting = false;
    const recorder = this.recorder;
    if (recorder === null) return;
    this.recorder = null;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    // Said first: the recording comes after (at once, or a moment later).
    this.hooks.listening(false);
    recorder.stop();
    for (const track of this.stream?.getTracks() ?? []) track.stop();
    this.stream = null;
  }
}
