#!/usr/bin/env python3
"""The PC's chat service (phase 7): Claude Code for the chat in the phone's
app, on the host, where the PC's folders and the signed-in `claude` are.

The screen daemon runs in the container and cannot start `claude` nor see
the PC's folders, so this service does both and talks to the daemon over a
unix socket in the data directory (`chat.sock`, mode 600 in a 700
directory; the container sees the same directory). The daemon is its only
client: it checks the phone's session and passes commands on; this checks
what only the PC can (folders inside the home, not hidden).

On the socket, one JSON object a line (see the `protocol` crate's
`ChatCommand` and `ChatEvent`): `{"from": <connection>, "command": {...}}` in,
`{"to": <connection or null>, "event": {...}}` out.

The conversations of a folder (Claude Code's `/resume`) come from Claude
Code's own files, `~/.claude/projects/<folder>/<id>.jsonl`: Claude Code
offers no list to other programs. A change in that format may break the list
(and the past messages shown on continuing one) until this is fixed; the
conversations themselves stay where they are.

The microphone may use Whisper on this PC instead of Chrome's speech
recognition: the phone sends the recording, and a worker
(scripts/whisper_worker.py, in the Python environment of
`make whisper-install`) turns it into text, here.

The app also shows which Claude account Claude Code uses here, and can
sign it in again to another (`claude auth login`): the sign-in page opens
in the PC's browser, which the person finishes through the screen. It is
the PC's Claude Code that changes account, every session of it, not only
the chat's. The model chats use is chosen there too, from the list Claude
Code itself gives (its `initialize` answer), and kept in the data directory.

One chat at a time: opening another ends the one before (its session stays
on the PC, to continue later). Claude Code runs in its integration mode
(`claude -p` with stream-json in and out), which gives the answer as it is
written, each tool used, and every permission request, answered from the
phone. A request left unanswered is denied after a while, so a forgotten
phone never leaves Claude waiting forever.

`chat.py serve` (the `remote-coding-chat.service` unit, started by
`make online`).
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import binascii
import json
import os
import re
import shutil
import signal
import sys
import tempfile
import time
import uuid
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any, Callable

DATA_DIR = Path.home() / ".local/share/remote-coding"
# Where `make whisper-install` puts Whisper's Python environment.
WHISPER_PYTHON = Path.home() / ".local/share/remote-coding-whisper/bin/python"
WHISPER_WORKER = Path(__file__).resolve().with_name("whisper_worker.py")

# How long Whisper may take on one recording (minutes of speech, on a
# processor) before the worker is given up on.
TRANSCRIBE_WITHIN = 300.0
# How long the worker may take to start (loading its libraries).
WHISPER_START_WITHIN = 60.0

# How long a sign-in in the PC's browser may take.
SIGN_IN_WITHIN = 900.0
# Reading the plan's usage starts a Claude Code of its own: seconds.
USAGE_WITHIN = 60.0

# File name endings Whisper's decoder knows the recordings by.
AUDIO_SUFFIXES = {"audio/webm": ".webm", "audio/ogg": ".ogg", "audio/mp4": ".m4a"}
SOCKET = "chat.sock"

# The model chats use, chosen in the app, kept in the data directory so a
# restart of the service keeps it.
MODEL_FILE = "chat-model"

# Claude Code's own choice, which needs no `--model`.
DEFAULT_MODEL = "default"

# A model's name as it may go on `claude`'s command line: never an option.
MODEL_NAME = re.compile(r"[A-Za-z0-9_.\[\]][A-Za-z0-9_.\[\]-]{0,63}")

# Claude Code's names for the modes the phone offers.
MODES = {"ask": "default", "auto": "auto"}
PHONE_MODES = {claude: phone for phone, claude in MODES.items()}

# How long a permission request waits for the phone before it is denied.
ANSWER_WITHIN = 600.0

# The events of the current chat kept for a daemon that connects later
# (restarted); the daemon keeps its own for the phones.
HISTORY = 2000

# The longest line read from Claude Code: a tool result can be large, and
# the default limit of asyncio's reader (64 KiB) is not enough.
LINE_LIMIT = 64 * 1024 * 1024

# Folders listed at most, so a folder with thousands of children does not
# flood the phone.
MAX_DIRS = 500

# What a summary line of a tool use keeps.
SUMMARY_CHARS = 200

# Conversations listed at most, newest first.
MAX_SESSIONS = 50

# A conversation's title, when it is its first message, cut to this.
TITLE_CHARS = 100

# Past events shown on continuing a conversation: its end, where it stopped.
PAST_EVENTS = 300


# How Claude Code marks, as a message of the person's, a turn stopped midway.
INTERRUPTED = "[Request interrupted by user"


def projects_dir() -> Path:
    """Where Claude Code keeps its conversations."""
    config = os.environ.get("CLAUDE_CONFIG_DIR")
    return (Path(config) if config else Path.home() / ".claude") / "projects"


def claude_command(claude: str, mode: str, resume: str | None, model: str = DEFAULT_MODEL) -> list[str]:
    """The command line of one chat."""
    command = [
        claude,
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        # Every permission request comes to this service (on stdout, as a
        # control request) instead of being denied on its own.
        "--permission-prompts",
        "host",
        "--permission-prompt-tool",
        "stdio",
        "--permission-mode",
        MODES[mode],
    ]
    if model != DEFAULT_MODEL:
        command += ["--model", model]
    if resume is not None:
        # A conversation started on another account (switched from the app)
        # still continues.
        command += ["--resume", resume, "--allow-account-switch"]
    return command


# ---------------------------------------------------------------------------
# Folders: what the phone may see and open.


def allowed_folder(path: str, home: Path) -> Path | None:
    """`path` resolved, when it is a folder inside `home` (or `home`
    itself) with no hidden part; `None` otherwise. Links are followed first,
    so one cannot lead outside."""
    try:
        resolved = Path(path).resolve(strict=True)
    except (OSError, RuntimeError):
        return None
    home = home.resolve()
    if resolved != home and home not in resolved.parents:
        return None
    if any(part.startswith(".") for part in resolved.relative_to(home).parts):
        return None
    return resolved if resolved.is_dir() else None


def list_dirs(path: str | None, home: Path) -> dict[str, Any]:
    """The `dirs` event for `path` (the home when `None`), or an `error`.
    A folder that is gone is listed from its nearest ancestor still there:
    the phone starts from the last chat's folder, which may have been
    deleted since."""
    asked = Path(path) if path else home
    while not asked.exists() and asked != asked.parent:
        asked = asked.parent
    folder = allowed_folder(str(asked), home)
    if folder is None:
        return {"kind": "error", "message": "Pasta fora da home, escondida ou inexistente."}
    try:
        # A link that leads out of the home would only be refused on opening.
        names = sorted(
            (
                entry.name
                for entry in os.scandir(folder)
                if not entry.name.startswith(".")
                and entry.is_dir()
                and allowed_folder(entry.path, home) is not None
            ),
            key=str.casefold,
        )
    except OSError as error:
        return {"kind": "error", "message": f"Não consegui ler a pasta: {error.strerror}"}
    parent = None if folder == home.resolve() else str(folder.parent)
    return {"kind": "dirs", "path": str(folder), "parent": parent, "dirs": names[:MAX_DIRS]}


# ---------------------------------------------------------------------------
# Conversations kept on the PC (Claude Code's own files).


def project_dir(projects: Path, folder: Path) -> Path:
    """Claude Code's folder for the conversations held in `folder`: its path
    with every character but letters and digits turned into `-`."""
    return projects / re.sub(r"[^A-Za-z0-9]", "-", str(folder))


def prompt_text(record: dict[str, Any]) -> str | None:
    """What the person wrote in a `user` record, or `None` when it is not a
    message of theirs: tool results, Claude Code's own notes (`isMeta`),
    subagents' (`isSidechain`), and the tags Claude Code wraps around
    commands and reminders."""
    if record.get("type") != "user" or record.get("isMeta") or record.get("isSidechain"):
        return None
    content = (record.get("message") or {}).get("content")
    blocks = [{"type": "text", "text": content}] if isinstance(content, str) else content
    if not isinstance(blocks, list):
        return None
    texts = []
    for block in blocks:
        if not isinstance(block, dict) or block.get("type") != "text":
            continue
        text = str(block.get("text", "")).strip()
        # Left out: Claude Code's own tags, and the note it leaves where a turn was stopped.
        if text and not (text.startswith("<") and text.endswith(">")) and not text.startswith(INTERRUPTED):
            texts.append(text)
    return "\n\n".join(texts) or None


def session_summary(path: Path) -> dict[str, Any] | None:
    """The list's entry for one conversation file, or `None` for one with
    nothing the person wrote. Its title: the one given to it (`/rename`),
    else the one Claude Code made, else its first message."""
    custom = generated = first = None
    try:
        updated = int(path.stat().st_mtime)
        with path.open(encoding="utf-8", errors="replace") as lines:
            for line in lines:
                # Most lines are neither a title nor a message: skip them
                # without decoding them, the files can be large.
                wanted = '"custom-title"' in line or '"ai-title"' in line
                if not wanted and (first is not None or '"user"' not in line):
                    continue
                try:
                    record = json.loads(line)
                except ValueError:
                    continue
                kind = record.get("type")
                if kind == "custom-title" and record.get("customTitle"):
                    custom = str(record["customTitle"])
                elif kind == "ai-title" and record.get("aiTitle"):
                    generated = str(record["aiTitle"])
                elif first is None:
                    first = prompt_text(record)
    except OSError:
        return None
    if first is None:
        return None
    title = custom or generated or first
    return {"id": path.stem, "title": one_line(title)[:TITLE_CHARS], "updated": updated}


def list_sessions(projects: Path, folder: Path) -> list[dict[str, Any]]:
    """The conversations held in `folder`, newest first."""
    try:
        files = [entry for entry in project_dir(projects, folder).glob("*.jsonl") if entry.is_file()]
        files.sort(key=lambda entry: entry.stat().st_mtime, reverse=True)
    except OSError:
        return []
    found = []
    for path in files:
        summary = session_summary(path)
        if summary is not None:
            found.append(summary)
            if len(found) == MAX_SESSIONS:
                break
    return found


def past_events(path: Path) -> list[dict[str, Any]]:
    """The end of a conversation, as chat events: what the person wrote,
    Claude's text and the tools it used."""
    events: list[dict[str, Any]] = []
    try:
        with path.open(encoding="utf-8", errors="replace") as lines:
            for line in lines:
                if '"user"' not in line and '"assistant"' not in line:
                    continue
                try:
                    record = json.loads(line)
                except ValueError:
                    continue
                if record.get("type") == "user":
                    text = prompt_text(record)
                    if text is not None:
                        events.append({"kind": "user_text", "text": text})
                elif record.get("type") == "assistant" and not record.get("isSidechain"):
                    for block in (record.get("message") or {}).get("content") or []:
                        if not isinstance(block, dict):
                            continue
                        if block.get("type") == "text" and str(block.get("text", "")).strip():
                            events.append({"kind": "text", "text": str(block["text"])})
                        elif block.get("type") == "tool_use":
                            name = str(block.get("name", "?"))
                            events.append(
                                {"kind": "tool", "name": name, "summary": tool_summary(name, block.get("input") or {})}
                            )
    except OSError:
        return []
    return events[-PAST_EVENTS:]


# ---------------------------------------------------------------------------
# Claude Code's output, as chat events.


def one_line(text: str) -> str:
    line = " ".join(text.split())
    return line if len(line) <= SUMMARY_CHARS else line[: SUMMARY_CHARS - 1] + "…"


def tool_summary(name: str, tool_input: dict[str, Any]) -> str:
    """What a tool was used on, in one line: the command, the file, the
    pattern; for others, their first text argument."""
    for key in ("command", "file_path", "path", "pattern", "url", "query", "description"):
        value = tool_input.get(key)
        if isinstance(value, str) and value:
            return one_line(value)
    for value in tool_input.values():
        if isinstance(value, str) and value:
            return one_line(value)
    return ""


@dataclass
class Translator:
    """Turns Claude Code's stream-json lines into chat events. Keeps what a
    line alone cannot tell: whether the answer's text already came in
    pieces, and whether the turn under way was interrupted."""

    streamed: bool = False
    interrupted: bool = False

    def events(self, message: dict[str, Any]) -> list[dict[str, Any]]:
        kind = message.get("type")
        if kind == "system" and message.get("subtype") == "status":
            # Claude Code says which mode it is in when it changes; one the
            # phone does not offer (set some other way) is not shown.
            mode = PHONE_MODES.get(str(message.get("permissionMode")))
            return [{"kind": "mode", "mode": mode}] if mode is not None else []
        if kind == "system" and message.get("subtype") == "init":
            session = message.get("session_id")
            return [{"kind": "session", "session_id": session}] if isinstance(session, str) else []
        if kind == "stream_event":
            event = message.get("event") or {}
            delta = event.get("delta") or {}
            if event.get("type") == "content_block_delta" and delta.get("type") == "text_delta":
                self.streamed = True
                return [{"kind": "text", "text": delta.get("text", "")}]
            return []
        if kind == "assistant":
            # Subagents' messages carry a parent: only the main answer shows.
            if message.get("parent_tool_use_id") is not None:
                return []
            found = []
            for block in (message.get("message") or {}).get("content") or []:
                if block.get("type") == "tool_use":
                    name = str(block.get("name", "?"))
                    found.append(
                        {"kind": "tool", "name": name, "summary": tool_summary(name, block.get("input") or {})}
                    )
                elif block.get("type") == "text" and not self.streamed:
                    # Without the pieces (an older Claude Code), the whole text.
                    found.append({"kind": "text", "text": block.get("text", "")})
            self.streamed = False
            return found
        if kind == "result":
            error = None
            if self.interrupted:
                error = "Interrompido."
            elif message.get("is_error") or message.get("subtype") != "success":
                error = one_line(str(message.get("result") or message.get("subtype") or "erro"))
            self.interrupted = False
            self.streamed = False
            return [{"kind": "turn_end", "error": error}]
        return []


def usage_of(info: dict[str, Any], now: float | None = None) -> dict[str, Any] | None:
    """The plan's windows from Claude Code's `rate_limit_info`: how much of
    each is used (0-100) and when it starts over; `None` when it has none."""
    windows = info.get("unifiedWindows")
    if not isinstance(windows, dict):
        return None

    def window(name: str) -> dict[str, int] | None:
        found = windows.get(name)
        if not isinstance(found, dict):
            return None
        try:
            used = float(found["utilization"])
            resets = int(found["resetsAt"])
        except (KeyError, TypeError, ValueError):
            return None
        return {"percent": max(0, min(100, round(used * 100))), "resets_at": resets}

    return {
        "five_hour": window("five_hour"),
        "seven_day": window("seven_day"),
        "usage_at": int(time.time() if now is None else now),
    }


def models_from(answer: dict[str, Any] | None) -> list[dict[str, str]]:
    """The models Claude Code offers, from its `initialize` answer, as the
    phone lists them; none when it said nothing usable."""
    found = []
    for model in (answer or {}).get("models") or []:
        if not isinstance(model, dict):
            continue
        value = model.get("value")
        if not isinstance(value, str) or not MODEL_NAME.fullmatch(value):
            continue
        name = model.get("displayName")
        description = model.get("description")
        found.append({
            "value": value,
            "name": name if isinstance(name, str) else value,
            "description": description if isinstance(description, str) else "",
        })
    return found


def read_model(data: Path | None) -> str:
    """The model chosen before, or Claude Code's default."""
    if data is None:
        return DEFAULT_MODEL
    try:
        model = (data / MODEL_FILE).read_text().strip()
    except OSError:
        return DEFAULT_MODEL
    return model if MODEL_NAME.fullmatch(model) else DEFAULT_MODEL


def write_model(data: Path | None, model: str) -> None:
    """Keeps the model chosen: written beside and renamed, private like the
    rest of the data directory."""
    if data is None:
        return
    temporary = data / f".{MODEL_FILE}.tmp"
    temporary.write_text(model + "\n")
    temporary.chmod(0o600)
    temporary.replace(data / MODEL_FILE)


def usage_from_report(report: dict[str, Any], now: float | None = None) -> dict[str, Any] | None:
    """The plan's windows from Claude Code's `get_usage` answer, shaped as
    `usage_of` shapes them; `None` when it has no limits to show."""
    limits = report.get("rate_limits")
    if not report.get("rate_limits_available") or not isinstance(limits, dict):
        return None

    def window(name: str) -> dict[str, int] | None:
        found = limits.get(name)
        if not isinstance(found, dict):
            return None
        try:
            used = float(found["utilization"])
            resets = int(datetime.fromisoformat(str(found["resets_at"])).timestamp())
        except (KeyError, TypeError, ValueError):
            return None
        return {"percent": max(0, min(100, round(used))), "resets_at": resets}

    five_hour, seven_day = window("five_hour"), window("seven_day")
    if five_hour is None and seven_day is None:
        return None
    return {"five_hour": five_hour, "seven_day": seven_day, "usage_at": int(time.time() if now is None else now)}


# ---------------------------------------------------------------------------
# Whisper.


class Whisper:
    """The Whisper worker: started when asked for, once at a time, one
    recording after another. It exits by itself when idle, and is started
    again on the next question."""

    def __init__(self, python: Path, worker: Path, transcribe_within: float = TRANSCRIBE_WITHIN) -> None:
        self.python = python
        self.worker = worker
        self.transcribe_within = transcribe_within
        self.process: asyncio.subprocess.Process | None = None
        self.device = ""
        self.lock = asyncio.Lock()

    async def start(self) -> tuple[bool, str]:
        """Whether it can run, and where ("GPU", "CPU") or why not."""
        if self.process is not None and self.process.returncode is None:
            return True, self.device
        if not self.python.exists():
            return False, "Whisper não está instalado neste PC: rode make whisper-install."
        try:
            process = await asyncio.create_subprocess_exec(
                str(self.python), str(self.worker),
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.DEVNULL,
            )
        except OSError as error:
            return False, f"O Whisper não abriu: {error}"
        assert process.stdout is not None
        try:
            ready = json.loads(await asyncio.wait_for(process.stdout.readline(), WHISPER_START_WITHIN) or b"{}")
        except (asyncio.TimeoutError, ValueError):
            ready = {}
        if not ready.get("ready"):
            if process.returncode is None:
                process.kill()
            await process.wait()
            return False, str(ready.get("error") or "O Whisper não abriu neste PC.")
        self.process = process
        self.device = str(ready.get("device", ""))
        return True, self.device

    async def status(self) -> tuple[bool, str]:
        async with self.lock:
            return await self.start()

    async def transcribe(self, path: Path) -> str:
        """The text of a recording; `RuntimeError` saying why there is none."""
        async with self.lock:
            available, detail = await self.start()
            if not available:
                raise RuntimeError(detail)
            process = self.process
            assert process is not None and process.stdin is not None and process.stdout is not None
            try:
                process.stdin.write((json.dumps({"path": str(path)}) + "\n").encode())
                await process.stdin.drain()
                line = await asyncio.wait_for(process.stdout.readline(), self.transcribe_within)
            except (ConnectionError, asyncio.TimeoutError) as error:
                await self.stop()
                raise RuntimeError("O Whisper demorou demais ou parou.") from error
            if not line:
                await self.stop()
                raise RuntimeError("O Whisper parou no meio.")
            answer = json.loads(line)
            if "error" in answer:
                raise RuntimeError(f"O Whisper não entendeu o áudio: {answer['error']}")
            return str(answer.get("text", ""))

    async def stop(self) -> None:
        process, self.process = self.process, None
        if process is not None and process.returncode is None:
            process.kill()
            await process.wait()


def save_recording(audio: str, mime: str, folder: Path) -> Path:
    """The recording in a private file Whisper can read; `ValueError` for
    one that is not base64 or of a type the decoder should not see."""
    suffix = AUDIO_SUFFIXES.get(mime.split(";")[0].strip())
    if suffix is None:
        raise ValueError(f"formato de áudio desconhecido: {mime}")
    try:
        data = base64.b64decode(audio, validate=True)
    except binascii.Error as error:
        raise ValueError("gravação inválida") from error
    handle, name = tempfile.mkstemp(suffix=suffix, dir=folder)
    with os.fdopen(handle, "wb") as file:
        file.write(data)
    return Path(name)


# ---------------------------------------------------------------------------
# The service.


@dataclass
class Chat:
    """One Claude Code process and what it waits for."""

    process: asyncio.subprocess.Process
    cwd: str
    mode: str
    translator: Translator = field(default_factory=Translator)
    # Permission requests waiting for the phone: id -> the tool's input.
    pending: dict[str, dict[str, Any]] = field(default_factory=dict)
    timers: dict[str, asyncio.TimerHandle] = field(default_factory=dict)
    closing: bool = False
    # The end of what Claude Code said on stderr: why it exited, if it did.
    stderr: bytes = b""
    stderr_task: asyncio.Task[None] | None = None


class Service:
    """The chat service: the clients (daemons) connected, the chat open,
    and its events so far."""

    def __init__(
        self,
        claude: str,
        home: Path,
        answer_within: float = ANSWER_WITHIN,
        projects: Path | None = None,
        whisper: Whisper | None = None,
        data: Path | None = None,
    ) -> None:
        self.claude = claude
        self.data = data
        self.model = read_model(data)
        # Asked of Claude Code once, when a phone first wants them.
        self.models: list[dict[str, str]] = []
        self.models_lock = asyncio.Lock()
        self.home = home
        self.projects = projects if projects is not None else projects_dir()
        self.whisper = whisper if whisper is not None else Whisper(WHISPER_PYTHON, WHISPER_WORKER)
        self.signing_in = False
        # Who Claude Code is signed in as (from `claude auth status`), and the
        # plan's usage as of the last answer (Claude Code says it with each).
        self.who: dict[str, Any] = {"email": None, "plan": None}
        self.usage: dict[str, Any] = {"five_hour": None, "seven_day": None, "usage_at": None}
        self.refreshing = False
        self.answer_within = answer_within
        self.clients: set[asyncio.StreamWriter] = set()
        self.chat: Chat | None = None
        self.history: list[dict[str, Any]] = []

    # -- to the daemons ------------------------------------------------------

    def emit(self, event: dict[str, Any], to: int | None = None) -> None:
        """Sends an event to every daemon; one of the chat's is kept (the
        account is not the chat's: a phone asks for it)."""
        if to is None:
            if event["kind"] == "opened":
                self.history = []
            if event["kind"] not in ("dirs", "error", "account", "models"):
                self.history.append(event)
                del self.history[: max(0, len(self.history) - HISTORY)]
        line = (json.dumps({"to": to, "event": event}, ensure_ascii=False) + "\n").encode()
        for writer in list(self.clients):
            try:
                writer.write(line)
            except (ConnectionError, RuntimeError):
                self.clients.discard(writer)

    async def client(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """One daemon, until it goes away. It gets the chat so far first."""
        self.clients.add(writer)
        for event in self.history:
            writer.write((json.dumps({"to": None, "event": event}, ensure_ascii=False) + "\n").encode())
        try:
            while line := await reader.readline():
                try:
                    request = json.loads(line)
                    await self.handle(int(request["from"]), request["command"])
                except (ValueError, KeyError, TypeError) as error:
                    print(f"chat: bad request: {error}", file=sys.stderr, flush=True)
        except ConnectionError:
            # The daemon went away (its container restarting): it connects again.
            pass
        finally:
            self.clients.discard(writer)
            writer.close()

    # -- commands ------------------------------------------------------------

    async def handle(self, sender: int, command: dict[str, Any]) -> None:
        op = command.get("op")
        if op == "list_dirs":
            self.emit(list_dirs(command.get("path"), self.home), to=sender)
        elif op == "sessions":
            folder = allowed_folder(str(command["cwd"]), self.home)
            if folder is None:
                self.emit({"kind": "error", "message": "Pasta fora da home, escondida ou inexistente."}, to=sender)
                return
            # Reading the files takes a moment: the chat open goes on meanwhile.
            sessions = await asyncio.to_thread(list_sessions, self.projects, folder)
            self.emit({"kind": "sessions", "cwd": str(folder), "sessions": sessions}, to=sender)
        elif op == "account":
            self.emit(await self.account(), to=sender)
        elif op == "refresh_usage":
            if not self.refreshing:
                asyncio.create_task(self.refresh_usage(sender))
        elif op == "switch_account":
            if self.signing_in:
                self.emit({"kind": "error", "message": "Já há um login do Claude em andamento no PC."}, to=sender)
                return
            email = command.get("email")
            asyncio.create_task(self.switch_account(sender, email if isinstance(email, str) else None))
        elif op == "models":
            await self.known_models()
            self.emit(self.models_event(), to=sender)
        elif op == "set_model":
            await self.set_model(sender, str(command["model"]))
        elif op == "voice_status":
            whisper, detail = await self.whisper.status()
            self.emit({"kind": "voice", "whisper": whisper, "detail": detail}, to=sender)
        elif op == "transcribe":
            # Its own task: a long recording must not hold up the chat.
            asyncio.create_task(self.transcribe(sender, str(command["audio"]), str(command["mime"])))
        elif op == "open":
            await self.open(sender, str(command["cwd"]), str(command["mode"]), command.get("resume"))
        elif self.chat is None:
            self.emit({"kind": "error", "message": "Nenhum chat aberto: escolha uma pasta."}, to=sender)
        elif op == "send":
            self.send(str(command["text"]))
        elif op == "interrupt":
            self.chat.translator.interrupted = True
            self.write({"type": "control_request", "request_id": f"interrupt-{uuid.uuid4()}",
                        "request": {"subtype": "interrupt"}})
        elif op == "answer":
            self.answer(str(command["request_id"]), bool(command["allow"]))
        elif op == "set_mode":
            mode = str(command["mode"])
            if mode not in MODES:
                self.emit({"kind": "error", "message": f"Modo desconhecido: {mode}"}, to=sender)
                return
            # The phones hear of it from Claude Code's own status line.
            self.write({"type": "control_request", "request_id": f"mode-{uuid.uuid4()}",
                        "request": {"subtype": "set_permission_mode", "mode": MODES[mode]}})
        elif op == "close":
            await self.close(None)
        else:
            self.emit({"kind": "error", "message": f"Comando desconhecido: {op}"}, to=sender)

    async def open(self, sender: int, cwd: str, mode: str, resume: Any) -> None:
        folder = allowed_folder(cwd, self.home)
        if folder is None:
            self.emit({"kind": "error", "message": "Pasta fora da home, escondida ou inexistente."}, to=sender)
            return
        if mode not in MODES:
            self.emit({"kind": "error", "message": f"Modo desconhecido: {mode}"}, to=sender)
            return
        resume = resume if isinstance(resume, str) else None
        # The daemon checks it too; here it also names a file.
        if resume is not None and not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", resume):
            self.emit({"kind": "error", "message": "Sessão inválida."}, to=sender)
            return
        await self.close(None)
        try:
            process = await asyncio.create_subprocess_exec(
                *claude_command(self.claude, mode, resume, self.model),
                cwd=folder,
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
                limit=LINE_LIMIT,
            )
        except OSError as error:
            self.emit({"kind": "error", "message": f"Não consegui abrir o Claude Code: {error}"}, to=sender)
            return
        chat = Chat(process=process, cwd=str(folder), mode=mode)
        self.chat = chat
        self.emit({"kind": "opened", "cwd": str(folder), "mode": mode})
        if resume is not None:
            self.emit({"kind": "session", "session_id": resume})
            # Where the conversation stopped, to read before going on.
            past = await asyncio.to_thread(past_events, project_dir(self.projects, folder) / f"{resume}.jsonl")
            for event in past:
                self.emit(event)
            if past:
                self.emit({"kind": "turn_end", "error": None})
        asyncio.create_task(self.read(chat))
        chat.stderr_task = asyncio.create_task(self.drain_stderr(chat))

    def write(self, message: dict[str, Any]) -> None:
        chat = self.chat
        if chat is None or chat.process.stdin is None or chat.process.stdin.is_closing():
            return
        chat.process.stdin.write((json.dumps(message, ensure_ascii=False) + "\n").encode())

    def send(self, text: str) -> None:
        self.emit({"kind": "user_text", "text": text})
        self.write({"type": "user", "message": {"role": "user", "content": text}})

    def answer(self, request_id: str, allow: bool) -> None:
        chat = self.chat
        if chat is None or request_id not in chat.pending:
            # Answered already (by another phone, or the wait ran out).
            return
        tool_input = chat.pending.pop(request_id)
        timer = chat.timers.pop(request_id, None)
        if timer is not None:
            timer.cancel()
        if allow:
            response = {"behavior": "allow", "updatedInput": tool_input}
        else:
            response = {"behavior": "deny", "message": "Negado pelo celular."}
        self.write({"type": "control_response", "response": {
            "subtype": "success", "request_id": request_id, "response": response}})
        self.emit({"kind": "answered", "request_id": request_id, "allowed": allow})

    async def claude_says(self, *args: str, within: float) -> tuple[int, str]:
        """Runs `claude` with `args`; its exit code and what it printed
        (127 when it could not run, 124 when it took too long)."""
        try:
            process = await asyncio.create_subprocess_exec(
                self.claude, *args,
                stdin=asyncio.subprocess.DEVNULL, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.STDOUT,
            )
        except OSError as error:
            return 127, str(error)
        try:
            out, _ = await asyncio.wait_for(process.communicate(), within)
        except asyncio.TimeoutError:
            process.kill()
            await process.wait()
            return 124, ""
        return process.returncode or 0, out.decode(errors="replace")

    async def account(self) -> dict[str, Any]:
        """The `account` event: who Claude Code is signed in as."""
        code, out = await self.claude_says("auth", "status", "--json", within=30)
        try:
            status = json.loads(out) if code == 0 else {}
        except ValueError:
            status = {}
        signed_in = bool(status.get("loggedIn"))
        email = status.get("email") if signed_in else None
        plan = status.get("planTier") or status.get("subscriptionType") if signed_in else None
        self.who = {
            "email": email if isinstance(email, str) else None,
            "plan": plan if isinstance(plan, str) else None,
        }
        return self.account_event()

    def account_event(self) -> dict[str, Any]:
        return {"kind": "account", **self.who, "switching": self.signing_in, **self.usage}

    def note_usage(self, info: dict[str, Any]) -> None:
        """The plan's usage from a `rate_limit_event`, to every phone when
        it changed."""
        usage = usage_of(info)
        if usage is None:
            return
        changed = {key: usage[key] for key in ("five_hour", "seven_day")} != {
            key: self.usage[key] for key in ("five_hour", "seven_day")
        }
        self.usage = usage
        if changed:
            self.emit(self.account_event())

    async def known_models(self) -> None:
        """Asks Claude Code which models it offers (its `initialize`
        answer, sent no message: nothing is spent), unless known already."""
        async with self.models_lock:
            if not self.models:
                self.models = models_from(await self.ask_claude({"subtype": "initialize"}, within=USAGE_WITHIN))

    def models_event(self) -> dict[str, Any]:
        return {"kind": "models", "models": self.models, "current": self.model}

    async def set_model(self, sender: int, model: str) -> None:
        """The model for the chat open, at once, and for the next ones."""
        await self.known_models()
        if not self.models:
            self.emit({"kind": "error", "message": "Não consegui listar os modelos do Claude."}, to=sender)
            return
        if model not in {known["value"] for known in self.models}:
            self.emit({"kind": "error", "message": f"Modelo desconhecido: {model}"}, to=sender)
            return
        self.model = model
        try:
            write_model(self.data, model)
        except OSError as error:
            print(f"chat: could not keep the model: {error}", file=sys.stderr, flush=True)
        self.write({"type": "control_request", "request_id": f"model-{uuid.uuid4()}",
                    "request": {"subtype": "set_model", "model": model}})
        self.emit(self.models_event())

    async def refresh_usage(self, sender: int) -> None:
        """The plan's usage read now, by a Claude Code of its own that is
        sent no message (nothing is spent; it leaves no conversation behind),
        then to every phone."""
        self.refreshing = True
        try:
            answer = await self.ask_claude({"subtype": "get_usage"}, within=USAGE_WITHIN)
        finally:
            self.refreshing = False
        usage = None if answer is None else usage_from_report(answer)
        if usage is None:
            self.emit({"kind": "error", "message": "Não consegui ler o uso do plano do Claude."}, to=sender)
            return
        self.usage = usage
        self.emit(await self.account())

    async def ask_claude(self, request: dict[str, Any], within: float) -> dict[str, Any] | None:
        """One control request to a Claude Code started for it alone, in an
        empty folder; its answer, or `None` when there is none in time."""
        with tempfile.TemporaryDirectory(prefix="remote-coding-ask-") as folder:
            try:
                process = await asyncio.create_subprocess_exec(
                    self.claude, "-p", "--input-format", "stream-json",
                    "--output-format", "stream-json", "--verbose",
                    cwd=folder, stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
                    limit=LINE_LIMIT,
                )
            except OSError:
                return None
            assert process.stdin is not None and process.stdout is not None
            request_id = f"ask-{uuid.uuid4()}"
            process.stdin.write((json.dumps(
                {"type": "control_request", "request_id": request_id, "request": request}) + "\n").encode())

            async def answer() -> dict[str, Any] | None:
                assert process.stdout is not None
                while line := await process.stdout.readline():
                    try:
                        message = json.loads(line)
                    except ValueError:
                        continue
                    response = message.get("response") if message.get("type") == "control_response" else None
                    if isinstance(response, dict) and response.get("request_id") == request_id:
                        found = response.get("response")
                        return found if response.get("subtype") == "success" and isinstance(found, dict) else None
                return None

            try:
                await process.stdin.drain()
                return await asyncio.wait_for(answer(), within)
            except (asyncio.TimeoutError, ConnectionError):
                return None
            finally:
                if process.returncode is None:
                    process.kill()
                await process.wait()

    async def switch_account(self, sender: int, email: str | None) -> None:
        """Claude Code's sign-in, in the PC's browser. The chat open closes
        once it is done: its Claude Code was started on the account before."""
        self.signing_in = True
        try:
            self.emit(await self.account())
            args = ["auth", "login", "--claudeai"]
            if email is not None:
                args += ["--email", email]
            code, out = await self.claude_says(*args, within=SIGN_IN_WITHIN)
        finally:
            self.signing_in = False
        if code != 0:
            reason = "demorou demais" if code == 124 else one_line(out) or f"saiu com {code}"
            self.emit({"kind": "error", "message": f"O login do Claude não terminou: {reason}"}, to=sender)
        else:
            # The usage read was the other account's.
            self.usage = {"five_hour": None, "seven_day": None, "usage_at": None}
            await self.close("a conta do Claude foi trocada")
        self.emit(await self.account())

    async def transcribe(self, sender: int, audio: str, mime: str) -> None:
        """A recording to text, for the phone that sent it. The file lives
        only while Whisper reads it, in a folder only this user can open."""
        with tempfile.TemporaryDirectory(prefix="remote-coding-voice-") as folder:
            try:
                path = save_recording(audio, mime, Path(folder))
                text = await self.whisper.transcribe(path)
            except (ValueError, RuntimeError) as error:
                self.emit({"kind": "error", "message": str(error)}, to=sender)
                return
        self.emit({"kind": "transcript", "text": text}, to=sender)

    async def close(self, reason: str | None) -> None:
        """Ends the chat open, if any."""
        chat = self.chat
        if chat is None:
            return
        self.chat = None
        chat.closing = True
        for timer in chat.timers.values():
            timer.cancel()
        if chat.process.returncode is None:
            if chat.process.stdin is not None:
                chat.process.stdin.close()
            try:
                await asyncio.wait_for(chat.process.wait(), 5)
            except asyncio.TimeoutError:
                chat.process.terminate()
                await chat.process.wait()
        self.emit({"kind": "closed", "reason": reason})

    # -- Claude Code's output ------------------------------------------------

    async def drain_stderr(self, chat: Chat) -> None:
        """Keeps reading stderr, so a chatty Claude Code never blocks on a
        full pipe, and keeps its end."""
        assert chat.process.stderr is not None
        while data := await chat.process.stderr.read(4096):
            chat.stderr = (chat.stderr + data)[-4096:]

    async def read(self, chat: Chat) -> None:
        """Claude Code's output, until it exits."""
        assert chat.process.stdout is not None
        while line := await chat.process.stdout.readline():
            try:
                message = json.loads(line)
            except ValueError:
                continue
            if chat is not self.chat:
                break
            if message.get("type") == "control_request":
                self.permission(chat, message)
                continue
            if message.get("type") == "rate_limit_event":
                self.note_usage(message.get("rate_limit_info") or {})
                continue
            for event in chat.translator.events(message):
                self.emit(event)
        if chat is self.chat and not chat.closing:
            await chat.process.wait()
            if chat.stderr_task is not None:
                await chat.stderr_task
            said = one_line(chat.stderr.decode(errors="replace"))
            self.chat = None
            for timer in chat.timers.values():
                timer.cancel()
            self.emit({"kind": "closed", "reason": said or f"o Claude Code saiu ({chat.process.returncode})"})

    def permission(self, chat: Chat, message: dict[str, Any]) -> None:
        request = message.get("request") or {}
        request_id = str(message.get("request_id", ""))
        if request.get("subtype") != "can_use_tool" or not request_id:
            return
        tool = str(request.get("tool_name", "?"))
        tool_input = request.get("input") or {}
        chat.pending[request_id] = tool_input
        summary = tool_summary(tool, tool_input) or one_line(str(request.get("description", "")))
        self.emit({"kind": "permission", "request_id": request_id, "tool": tool, "summary": summary})
        chat.timers[request_id] = asyncio.get_running_loop().call_later(
            self.answer_within, self.answer, request_id, False
        )


async def serve(service: Service, socket: Path, signals: bool = True) -> None:
    """Listens on `socket` (only this user may connect) until SIGTERM or
    SIGINT (`signals`; tests cancel it instead)."""
    if socket.is_socket():
        socket.unlink()
    old = os.umask(0o177)
    try:
        server = await asyncio.start_unix_server(service.client, path=str(socket), limit=LINE_LIMIT)
    finally:
        os.umask(old)
    stop = asyncio.Event()
    if signals:
        loop = asyncio.get_running_loop()
        for signum in (signal.SIGTERM, signal.SIGINT):
            loop.add_signal_handler(signum, stop.set)
    async with server:
        await stop.wait()
    await service.close("o serviço do chat foi desligado")
    await service.whisper.stop()


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["serve"])
    parser.add_argument("--claude", default=shutil.which("claude"), help="the claude binary")
    parser.add_argument("--data", type=Path, default=DATA_DIR, help="the data directory")
    args = parser.parse_args(argv)
    if args.claude is None:
        print("claude não está no PATH.", file=sys.stderr)
        return 1
    if not args.data.is_dir():
        print(f"{args.data} não existe: rode make up uma vez.", file=sys.stderr)
        return 1
    print(f"chat: listening on {args.data / SOCKET}", flush=True)
    asyncio.run(serve(Service(args.claude, Path.home(), data=args.data), args.data / SOCKET))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
