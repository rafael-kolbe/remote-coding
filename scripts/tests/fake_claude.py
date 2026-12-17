#!/usr/bin/env python3
"""A stand-in for `claude -p` in stream-json mode, for scripts/tests/
test_chat.py: answers each message the way Claude Code does, from what the
message asks for. Writes its arguments and folder to $FAKE_CLAUDE_LOG.

- "oi": text in two pieces, then the turn ends.
- "tool": asks permission for a Bash command; runs it (says so) when
  allowed, says it could not when denied.
- "long": text pieces until interrupted.
- "exit": says why on stderr and exits.
- A permission mode change: confirmed, and said in a status line.
- `get_usage`: the plan's windows (none when $FAKE_CLAUDE_USAGE is "none"),
  before any message, as Claude Code answers it.
- `initialize`: two models and a malformed one; `set_model`: confirmed,
  and written to $FAKE_CLAUDE_LOG.
- `auth status --json` / `auth login [--email e]`: the account kept in
  $FAKE_CLAUDE_ACCOUNT (a file); a login signs in to `e` (or "other@x.com"),
  and fails when the file says "fail-login".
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


def auth(args):
    path = os.environ["FAKE_CLAUDE_ACCOUNT"]
    account = open(path).read().strip() if os.path.exists(path) else "me@x.com"
    if args[:2] == ["auth", "status"]:
        print(json.dumps({"loggedIn": True, "email": account, "planTier": "pro"}))
        return 0
    if account == "fail-login":
        print("Login failed: the browser was closed", file=sys.stderr)
        return 1
    email = args[args.index("--email") + 1] if "--email" in args else "other@x.com"
    with open(path, "w") as file:
        file.write(email)
    print("Login successful.")
    return 0


def main():
    if sys.argv[1:2] == ["auth"]:
        sys.exit(auth(sys.argv[1:]))
    with open(os.environ["FAKE_CLAUDE_LOG"], "a") as log:
        log.write(json.dumps({"args": sys.argv[1:], "cwd": os.getcwd()}) + "\n")
    for line in sys.stdin:
        message = json.loads(line)
        request = message.get("request") or {}
        if message["type"] == "control_request" and request.get("subtype") == "set_permission_mode":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": message["request_id"],
                                                          "response": {"mode": request["mode"]}}})
            out({"type": "system", "subtype": "status", "status": None, "permissionMode": request["mode"]})
            continue
        if message["type"] == "control_request" and request.get("subtype") == "initialize":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": message["request_id"],
                 "response": {"models": [
                     {"value": "default", "displayName": "Default (recommended)",
                      "description": "Opus 5.5 · For complex work"},
                     {"value": "sonnet", "displayName": "Sonnet", "description": "Sonnet 5.5 · Efficient"},
                     {"value": "--bad", "displayName": "Not a name"},
                 ]}}})
            continue
        if message["type"] == "control_request" and request.get("subtype") == "set_model":
            with open(os.environ["FAKE_CLAUDE_LOG"], "a") as log:
                log.write(json.dumps({"set_model": request["model"]}) + "\n")
            out({"type": "control_response", "response": {"subtype": "success", "request_id": message["request_id"],
                 "response": {"model": request["model"]}}})
            continue
        if message["type"] == "control_request" and request.get("subtype") == "get_usage":
            available = os.environ.get("FAKE_CLAUDE_USAGE") != "none"
            limits = {"five_hour": {"utilization": 86, "resets_at": "2026-12-17T22:30:00+00:00"},
                      "seven_day": {"utilization": 35.4, "resets_at": "2026-12-23T21:00:00+00:00"},
                      "seven_day_opus": None}
            out({"type": "control_response", "response": {"subtype": "success", "request_id": message["request_id"],
                 "response": {"subscription_type": "pro", "rate_limits_available": available,
                              "rate_limits": limits if available else None}}})
            continue
        if message["type"] != "user":
            continue
        text = message["message"]["content"]
        out({"type": "system", "subtype": "init", "session_id": SESSION})
        out({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "unifiedWindows": {
            "five_hour": {"utilization": 0.79, "resetsAt": 1797546600},
            "seven_day": {"utilization": 0.334, "resetsAt": 1798059600}}}})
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
