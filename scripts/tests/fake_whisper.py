#!/usr/bin/env python3
"""A stand-in for scripts/whisper_worker.py, for scripts/tests/test_chat.py:
the same lines in and out, no model. $FAKE_WHISPER picks how it starts:
"ok" (ready, on the "GPU") or "broken" (not ready, and exits). Each
recording is answered with its size, or an error when it says "fail"; the
paths it read go to $FAKE_WHISPER_LOG."""

import json
import os
import sys


def say(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def main():
    if os.environ.get("FAKE_WHISPER") == "broken":
        say({"ready": False, "error": "faster-whisper não carregou: no module"})
        return
    say({"ready": True, "device": "GPU"})
    for line in sys.stdin:
        path = json.loads(line)["path"]
        with open(os.environ["FAKE_WHISPER_LOG"], "a") as log:
            log.write(path + "\n")
        with open(path, "rb") as file:
            data = file.read()
        if data == b"fail":
            say({"error": "Invalid data found when processing input"})
        else:
            say({"text": f"ouvi {len(data)} bytes de {os.path.splitext(path)[1]}"})


if __name__ == "__main__":
    main()
