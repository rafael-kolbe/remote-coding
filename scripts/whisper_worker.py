#!/usr/bin/env python3
"""Speech to text with Whisper, on this PC, for the chat's microphone: the
audio never leaves the PC. Run by scripts/chat.py with the Python of the
environment `make whisper-install` made (faster-whisper lives there, not in
the system's Python), one worker at a time.

On the NVIDIA graphics card when there is one that works, otherwise on the
processor: a smaller model there, so a sentence still takes seconds.

Lines of JSON on stdin and stdout:
- first, unasked: `{"ready": true, "device": "..."}`, or `{"ready": false,
  "error": "..."}` and the worker exits;
- `{"path": "<audio file>"}` in, `{"text": "..."}` or `{"error": "..."}` out.

The model loads on the first audio (seconds), and the worker exits after
`IDLE_SECONDS` without any, which gives the card's memory back; chat.py
starts it again when needed.

`whisper_worker.py download` fetches the model for this PC, for the install.
"""

from __future__ import annotations

import json
import os
import select
import sys
from pathlib import Path
from typing import Any

# Large and accurate on a graphics card; smaller on the processor, where the
# large one takes longer than the sentence.
GPU_MODEL = "large-v3-turbo"
CPU_MODEL = "small"
IDLE_SECONDS = 600

# Whisper writes what it hears as the words it expects: naming the English
# words of programming keeps them in English inside Portuguese sentences.
PROMPT = (
    "Conversa em português com termos técnicos em inglês: task, commit, push, "
    "pull request, branch, merge, deploy, build, bug, fix, feature, Claude, Slack."
)


def say(message: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(message, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def cuda_devices() -> int:
    try:
        import ctranslate2

        return ctranslate2.get_cuda_device_count()
    except Exception:  # noqa: BLE001 - any failure here means "no card"
        return 0


def load(prefer_gpu: bool):
    """The model and a name for where it runs. A card that fails to load
    (missing libraries, too little memory) falls back to the processor."""
    from faster_whisper import WhisperModel

    if prefer_gpu:
        try:
            return WhisperModel(GPU_MODEL, device="cuda", compute_type="float16"), "GPU"
        except Exception as error:  # noqa: BLE001 - reported, then the CPU
            print(f"whisper: the graphics card failed, using the processor: {error}", file=sys.stderr, flush=True)
    return WhisperModel(CPU_MODEL, device="cpu", compute_type="int8"), "CPU"


def transcribe(model, path: str) -> str:
    segments, _ = model.transcribe(
        path, language="pt", initial_prompt=PROMPT, vad_filter=True, beam_size=5
    )
    return " ".join(segment.text.strip() for segment in segments).strip()


def cuda_libraries() -> None:
    """The card's libraries (cuBLAS, cuDNN) come as pip packages inside the
    environment, where the system's loader does not look: the worker starts
    itself again once with them on LD_LIBRARY_PATH."""
    if os.environ.get("REMOTE_CODING_WHISPER_LIBS") == "1":
        return
    found = sorted(str(folder) for folder in Path(sys.prefix).glob("lib/python3*/site-packages/nvidia/*/lib"))
    if not found:
        return
    env = dict(os.environ, REMOTE_CODING_WHISPER_LIBS="1")
    env["LD_LIBRARY_PATH"] = os.pathsep.join(found + [env.get("LD_LIBRARY_PATH", "")]).rstrip(os.pathsep)
    os.execve(sys.executable, [sys.executable, *sys.argv], env)


def main(argv: list[str]) -> int:
    cuda_libraries()
    try:
        import faster_whisper  # noqa: F401 - only whether it is there
    except Exception as error:  # noqa: BLE001 - told to the phone, grey option
        say({"ready": False, "error": f"faster-whisper não carregou: {error}"})
        return 1
    gpu = cuda_devices() > 0
    if argv[:1] == ["download"]:
        model, device = load(gpu)
        print(f"Whisper pronto ({device}).")
        return 0
    say({"ready": True, "device": "GPU" if gpu else "CPU"})
    model = None
    while True:
        readable, _, _ = select.select([sys.stdin], [], [], IDLE_SECONDS)
        if not readable:
            return 0
        line = sys.stdin.readline()
        if not line:
            return 0
        try:
            request = json.loads(line)
            if model is None:
                model, _ = load(gpu)
            say({"text": transcribe(model, str(request["path"]))})
        except Exception as error:  # noqa: BLE001 - one bad audio must not end the worker
            say({"error": str(error)})


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
