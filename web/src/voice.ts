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
