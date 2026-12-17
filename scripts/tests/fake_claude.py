#!/usr/bin/env python3
"""A stand-in for `claude -p` in stream-json mode, for scripts/tests/
test_chat.py: answers each message the way Claude Code does, from what the
message asks for. Writes its arguments and folder to $FAKE_CLAUDE_LOG.

- "oi": text in two pieces, then the turn ends.
- "tool": asks permission for a Bash command; runs it (says so) when
  allowed, says it could not when denied.
- "long": text pieces until interrupted.
- "exit": says why on stderr and exits.
"""

import json
import os
import sys
import time

SESSION = "11111111-2222-3333-4444-555555555555"


def out(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def piece(text):
    out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}}})


def result(error=False):
    out({"type": "result", "subtype": "error_during_execution" if error else "success",
         "is_error": error, "result": "" if error else "ok", "session_id": SESSION})


def main():
    with open(os.environ["FAKE_CLAUDE_LOG"], "a") as log:
        log.write(json.dumps({"args": sys.argv[1:], "cwd": os.getcwd()}) + "\n")
    for line in sys.stdin:
        message = json.loads(line)
        if message["type"] != "user":
            continue
        text = message["message"]["content"]
        out({"type": "system", "subtype": "init", "session_id": SESSION})
        if text == "oi":
            piece("Ol")
            piece("á!")
            out({"type": "assistant", "parent_tool_use_id": None,
                 "message": {"content": [{"type": "text", "text": "Olá!"}]}})
            result()
        elif text == "tool":
            tool_input = {"command": "touch b.txt", "description": "Create b.txt"}
            out({"type": "assistant", "parent_tool_use_id": None,
                 "message": {"content": [{"type": "tool_use", "name": "Bash", "input": tool_input}]}})
            out({"type": "control_request", "request_id": "perm-1",
                 "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": tool_input,
                             "description": "Create b.txt"}})
            answer = json.loads(sys.stdin.readline())
            behavior = answer["response"]["response"]["behavior"]
            piece("ran" if behavior == "allow" else "denied")
            out({"type": "assistant", "parent_tool_use_id": None, "message": {"content": []}})
            result()
        elif text == "long":
            while True:
                piece(".")
                time.sleep(0.05)
                # An interrupt arrives as a line on stdin.
                import select
                if select.select([sys.stdin], [], [], 0)[0]:
                    request = json.loads(sys.stdin.readline())
                    out({"type": "control_response", "response": {
                        "subtype": "success", "request_id": request["request_id"], "response": {}}})
                    result(error=True)
                    break
        elif text == "exit":
            sys.stderr.write("Error: not logged in\n")
            sys.exit(1)


if __name__ == "__main__":
    main()
