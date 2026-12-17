"""Tests for scripts/chat.py, the PC's chat service: folders the phone may
see, Claude Code's output as chat events, and the service end to end against
a fake `claude` (fake_claude.py) in a throwaway home folder."""

import asyncio
import base64
import importlib.util
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent

spec = importlib.util.spec_from_file_location("chat", HERE.parent / "chat.py")
chat = importlib.util.module_from_spec(spec)
sys.modules["chat"] = chat
spec.loader.exec_module(chat)

FAKE_CLAUDE = HERE / "fake_claude.py"
FAKE_WHISPER = HERE / "fake_whisper.py"


class Home(unittest.TestCase):
    """A throwaway home: projetos/{alpha,Beta}, a hidden .config, a file, and
    a link that leads out of it."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.outside = tempfile.TemporaryDirectory()
        self.home = Path(self.temp.name) / "me"
        for folder in ("projetos/alpha", "projetos/Beta", ".config/secret", "projetos/.git"):
            (self.home / folder).mkdir(parents=True)
        (self.home / "notes.txt").write_text("x")
        (self.home / "out").symlink_to(self.outside.name)

    def tearDown(self):
        self.temp.cleanup()
        self.outside.cleanup()


class FoldersTest(Home):
    def test_only_folders_inside_the_home_and_not_hidden(self):
        allowed = lambda path: chat.allowed_folder(str(path), self.home)  # noqa: E731
        self.assertEqual(allowed(self.home), self.home.resolve())
        self.assertEqual(allowed(self.home / "projetos/alpha"), (self.home / "projetos/alpha").resolve())
        self.assertEqual(allowed(self.home / "projetos/../projetos"), (self.home / "projetos").resolve())
        for refused in (
            self.home / ".config",
            self.home / ".config/secret",
            self.home / "projetos/.git",
            self.home / "notes.txt",
            self.home / "out",
            self.home / "missing",
            self.home.parent,
            Path("/etc"),
        ):
            self.assertIsNone(allowed(refused), refused)

    def test_listing_sorts_hides_and_knows_the_way_up(self):
        listed = chat.list_dirs(None, self.home)
        self.assertEqual(listed["path"], str(self.home.resolve()))
        self.assertIsNone(listed["parent"], "nothing above the home")
        self.assertEqual(listed["dirs"], ["projetos"], "the link out of the home is not offered")
        inside = chat.list_dirs(str(self.home / "projetos"), self.home)
        self.assertEqual(inside["dirs"], ["alpha", "Beta"])
        self.assertEqual(inside["parent"], str(self.home.resolve()))
        self.assertEqual(chat.list_dirs("/etc", self.home)["kind"], "error")
        gone = chat.list_dirs(str(self.home / "projetos/deleted/deeper"), self.home)
        self.assertEqual(gone["path"], str((self.home / "projetos").resolve()))
        self.assertEqual(chat.list_dirs("/nowhere/at/all", self.home)["kind"], "error")


def write_session(projects, folder, session, records, mtime):
    """A conversation file as Claude Code writes it, one record a line."""
    directory = chat.project_dir(projects, folder.resolve())
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{session}.jsonl"
    path.write_text("".join(json.dumps(record, separators=(",", ":")) + "\n" for record in records))
    os.utime(path, (mtime, mtime))
    return path


def user(content, **extra):
    return {"type": "user", "message": {"role": "user", "content": content}, **extra}


def assistant(*blocks, **extra):
    return {"type": "assistant", "message": {"role": "assistant", "content": list(blocks)}, **extra}


class SessionsTest(Home):
    def setUp(self):
        super().setUp()
        self.projects = Path(self.temp.name) / "claude/projects"
        self.alpha = self.home / "projetos/alpha"

    def test_the_folder_name_is_claude_codes(self):
        self.assertEqual(
            chat.project_dir(Path("/p"), Path("/home/me/my_server/v1.2")).name, "-home-me-my-server-v1-2"
        )

    def test_listed_newest_first_with_the_best_title(self):
        write_session(self.projects, self.alpha, "old", [user("primeira conversa")], 1_000)
        write_session(self.projects, self.alpha, "named", [
            {"type": "permission-mode", "permissionMode": "default"},
            user("<command-name>/clear</command-name>"),
            user("abre o Slack\ne manda oi", isMeta=False),
            {"type": "ai-title", "aiTitle": "Slack para o Danilo"},
            {"type": "custom-title", "customTitle": "Danilo"},
        ], 3_000)
        write_session(self.projects, self.alpha, "generated", [
            user([{"type": "text", "text": "<system-reminder>x</system-reminder>"},
                  {"type": "text", "text": "  corrige o teste  "}]),
            {"type": "ai-title", "aiTitle": "Teste corrigido"},
        ], 2_000)
        write_session(self.projects, self.alpha, "empty", [
            {"type": "mode", "mode": "normal"},
            user("Caveat: meta", isMeta=True),
            user([{"type": "tool_result", "content": "x"}]),
            user("de um subagente", isSidechain=True),
        ], 4_000)
        listed = chat.list_sessions(self.projects, self.alpha.resolve())
        self.assertEqual(listed, [
            {"id": "named", "title": "Danilo", "updated": 3_000},
            {"id": "generated", "title": "Teste corrigido", "updated": 2_000},
            {"id": "old", "title": "primeira conversa", "updated": 1_000},
        ])

    def test_first_messages_as_titles_are_one_short_line(self):
        write_session(self.projects, self.alpha, "s", [user("faz isso\n" + "a" * 300)], 1)
        [listed] = chat.list_sessions(self.projects, self.alpha.resolve())
        self.assertEqual(len(listed["title"]), chat.TITLE_CHARS)
        self.assertTrue(listed["title"].startswith("faz isso a"))

    def test_a_folder_without_conversations_has_none(self):
        self.assertEqual(chat.list_sessions(self.projects, self.alpha.resolve()), [])

    def test_the_past_of_a_conversation_as_chat_events(self):
        path = write_session(self.projects, self.alpha, "s", [
            user("oi"),
            assistant({"type": "thinking", "thinking": "..."}, {"type": "text", "text": "Olá!"}),
            assistant({"type": "tool_use", "name": "Bash", "input": {"command": "ls"}}),
            user([{"type": "tool_result", "content": "a.txt"}]),
            assistant({"type": "text", "text": "do subagente"}, isSidechain=True),
            user([{"type": "text", "text": "[Request interrupted by user]"}]),
            "not json",
            assistant({"type": "text", "text": "Pronto."}),
        ], 1)
        self.assertEqual(chat.past_events(path), [
            {"kind": "user_text", "text": "oi"},
            {"kind": "text", "text": "Olá!"},
            {"kind": "tool", "name": "Bash", "summary": "ls"},
            {"kind": "text", "text": "Pronto."},
        ])
        self.assertEqual(chat.past_events(path.with_name("missing.jsonl")), [])

    def test_a_long_past_keeps_its_end(self):
        path = write_session(self.projects, self.alpha, "s", [user(str(n)) for n in range(chat.PAST_EVENTS + 5)], 1)
        past = chat.past_events(path)
        self.assertEqual(len(past), chat.PAST_EVENTS)
        self.assertEqual(past[-1], {"kind": "user_text", "text": str(chat.PAST_EVENTS + 4)})


class UsageTest(unittest.TestCase):
    def test_windows_in_percent_with_their_reset(self):
        info = {"unifiedWindows": {
            "five_hour": {"utilization": 1.2, "resetsAt": 10},
            "seven_day": {"utilization": "x", "resetsAt": 20}}}
        self.assertEqual(chat.usage_of(info, now=5), {
            "five_hour": {"percent": 100, "resets_at": 10}, "seven_day": None, "usage_at": 5})
        self.assertIsNone(chat.usage_of({"status": "allowed"}))

    def test_windows_from_a_usage_report(self):
        report = {"rate_limits_available": True, "rate_limits": {
            "five_hour": {"utilization": 85.6, "resets_at": "2026-12-17T22:30:00+00:00"},
            "seven_day": {"utilization": 35, "resets_at": "not a date"}}}
        self.assertEqual(chat.usage_from_report(report, now=5), {
            "five_hour": {"percent": 86, "resets_at": 1797546600}, "seven_day": None, "usage_at": 5})
        self.assertIsNone(chat.usage_from_report({"rate_limits_available": False, "rate_limits": None}))
        self.assertIsNone(chat.usage_from_report({"rate_limits_available": True, "rate_limits": {}}))


class ModelTest(unittest.TestCase):
    def test_a_kept_model_that_is_not_a_plain_name_is_not_used(self):
        with tempfile.TemporaryDirectory() as data:
            self.assertEqual(chat.read_model(Path(data)), "default")
            (Path(data) / "chat-model").write_text("--dangerously-skip-permissions\n")
            self.assertEqual(chat.read_model(Path(data)), "default")
            chat.write_model(Path(data), "opus")
            self.assertEqual(chat.read_model(Path(data)), "opus")
        self.assertEqual(chat.read_model(None), "default")

    def test_the_command_line_names_the_model_only_when_chosen(self):
        self.assertNotIn("--model", chat.claude_command("claude", "ask", None))
        command = chat.claude_command("claude", "ask", None, "opus")
        self.assertEqual(command[command.index("--model") + 1], "opus")

    def test_models_from_a_strange_answer(self):
        self.assertEqual(chat.models_from(None), [])
        self.assertEqual(chat.models_from({"models": "x"}), [])
        self.assertEqual(chat.models_from({"models": [{"value": "opus"}, 3]}),
                         [{"value": "opus", "name": "opus", "description": ""}])


class WhisperTest(unittest.IsolatedAsyncioTestCase):
    async def test_not_installed_says_how_to_install(self):
        whisper = chat.Whisper(Path("/nonexistent/bin/python"), FAKE_WHISPER)
        available, detail = await whisper.status()
        self.assertFalse(available)
        self.assertIn("make whisper-install", detail)

    async def test_a_worker_that_cannot_load_says_why(self):
        os.environ["FAKE_WHISPER"] = "broken"
        try:
            whisper = chat.Whisper(Path(sys.executable), FAKE_WHISPER)
            self.assertEqual(await whisper.status(), (False, "faster-whisper não carregou: no module"))
            with self.assertRaises(RuntimeError):
                await whisper.transcribe(Path("/nonexistent.webm"))
        finally:
            os.environ["FAKE_WHISPER"] = "ok"


class TranslatorTest(unittest.TestCase):
    def test_pieces_tools_and_turn_ends(self):
        translate = chat.Translator()
        self.assertEqual(
            translate.events({"type": "system", "subtype": "init", "session_id": "s1"}),
            [{"kind": "session", "session_id": "s1"}],
        )
        delta = {"type": "stream_event", "event": {"type": "content_block_delta",
                                                   "delta": {"type": "text_delta", "text": "Oi"}}}
        self.assertEqual(translate.events(delta), [{"kind": "text", "text": "Oi"}])
        assistant = {"type": "assistant", "parent_tool_use_id": None, "message": {"content": [
            {"type": "text", "text": "Oi"},
            {"type": "tool_use", "name": "Edit", "input": {"file_path": "/home/me/p/a.rs", "old_string": "x"}},
        ]}}
        self.assertEqual(
            translate.events(assistant),
            [{"kind": "tool", "name": "Edit", "summary": "/home/me/p/a.rs"}],
            "text that came in pieces is not repeated",
        )
        self.assertEqual(
            translate.events({"type": "result", "subtype": "success", "is_error": False}),
            [{"kind": "turn_end", "error": None}],
        )

    def test_mode_changes_said_by_claude_code(self):
        translate = chat.Translator()
        status = {"type": "system", "subtype": "status", "status": None}
        self.assertEqual(translate.events(dict(status, permissionMode="default")), [{"kind": "mode", "mode": "ask"}])
        self.assertEqual(translate.events(dict(status, permissionMode="auto")), [{"kind": "mode", "mode": "auto"}])
        self.assertEqual(translate.events(dict(status, permissionMode="plan")), [])

    def test_whole_text_when_no_pieces_came_and_subagents_left_out(self):
        translate = chat.Translator()
        whole = {"type": "assistant", "parent_tool_use_id": None,
                 "message": {"content": [{"type": "text", "text": "Tudo"}]}}
        self.assertEqual(translate.events(whole), [{"kind": "text", "text": "Tudo"}])
        sub = dict(whole, parent_tool_use_id="toolu_1")
        self.assertEqual(translate.events(sub), [])

    def test_interrupted_and_failed_turns_say_so(self):
        translate = chat.Translator()
        translate.interrupted = True
        self.assertEqual(
            translate.events({"type": "result", "subtype": "error_during_execution", "is_error": True}),
            [{"kind": "turn_end", "error": "Interrompido."}],
        )
        self.assertEqual(
            translate.events({"type": "result", "subtype": "error_max_turns", "is_error": True, "result": None}),
            [{"kind": "turn_end", "error": "error_max_turns"}],
        )

    def test_summaries_are_one_short_line(self):
        self.assertEqual(chat.tool_summary("Bash", {"command": "ls\n  -la"}), "ls -la")
        self.assertEqual(len(chat.tool_summary("Bash", {"command": "x" * 500})), chat.SUMMARY_CHARS)
        self.assertEqual(chat.tool_summary("mcp__desktop__click", {"x": 1}), "")


class ServiceTest(Home, unittest.IsolatedAsyncioTestCase):
    """The service on a socket, a daemon's connection to it, and the fake
    `claude` behind it."""

    async def asyncSetUp(self):
        self.log = Path(self.temp.name) / "claude.log"
        os.environ["FAKE_CLAUDE_LOG"] = str(self.log)
        self.socket = Path(self.temp.name) / "chat.sock"
        self.projects = Path(self.temp.name) / "claude/projects"
        self.account = Path(self.temp.name) / "account"
        os.environ["FAKE_CLAUDE_ACCOUNT"] = str(self.account)
        os.environ["FAKE_WHISPER"] = "ok"
        self.whisper_log = Path(self.temp.name) / "whisper.log"
        os.environ["FAKE_WHISPER_LOG"] = str(self.whisper_log)
        self.service = chat.Service(
            str(FAKE_CLAUDE), self.home, answer_within=0.5, projects=self.projects,
            whisper=chat.Whisper(Path(sys.executable), FAKE_WHISPER),
            data=Path(self.temp.name),
        )
        self.server = asyncio.create_task(chat.serve(self.service, self.socket, signals=False))
        for _ in range(100):
            if self.socket.exists():
                break
            await asyncio.sleep(0.01)
        self.reader, self.writer = await asyncio.open_unix_connection(str(self.socket))

    async def asyncTearDown(self):
        self.writer.close()
        await self.service.close(None)
        await self.service.whisper.stop()
        self.server.cancel()

    async def command(self, command, sender=7):
        self.writer.write((json.dumps({"from": sender, "command": command}) + "\n").encode())
        await self.writer.drain()

    async def event(self, reader=None):
        line = await asyncio.wait_for((reader or self.reader).readline(), 5)
        return json.loads(line)

    async def events_until(self, kind):
        found = []
        while True:
            routed = await self.event()
            found.append(routed["event"])
            if routed["event"]["kind"] == kind:
                return found

    async def started(self):
        """How the fake `claude` was started, once it wrote it down."""
        for _ in range(500):
            if self.log.exists() and self.log.read_text().strip():
                return json.loads(self.log.read_text().splitlines()[0])
            await asyncio.sleep(0.01)
        self.fail("claude never started")

    async def open(self, mode="ask", resume=None):
        await self.command({"op": "open", "cwd": str(self.home / "projetos/alpha"), "mode": mode, "resume": resume})
        self.assertEqual((await self.event())["event"]["kind"], "opened")

    async def test_the_socket_is_private(self):
        self.assertEqual(self.socket.stat().st_mode & 0o777, 0o600)

    async def test_a_chat_in_the_chosen_folder(self):
        await self.open(mode="ask")
        started = await self.started()
        self.assertEqual(started["cwd"], str((self.home / "projetos/alpha").resolve()))
        args = started["args"]
        self.assertEqual(args[args.index("--permission-mode") + 1], "default")
        self.assertIn("--permission-prompt-tool", args)
        self.assertNotIn("--resume", args)
        await self.command({"op": "send", "text": "oi"})
        events = [event for event in await self.events_until("turn_end") if event["kind"] != "account"]
        self.assertEqual(
            events,
            [
                {"kind": "user_text", "text": "oi"},
                {"kind": "session", "session_id": "11111111-2222-3333-4444-555555555555"},
                {"kind": "text", "text": "Ol"},
                {"kind": "text", "text": "á!"},
                {"kind": "turn_end", "error": None},
            ],
        )

    async def test_resuming_passes_the_session(self):
        await self.open(resume="abc-123")
        self.assertEqual((await self.event())["event"], {"kind": "session", "session_id": "abc-123"})
        args = (await self.started())["args"]
        self.assertEqual(args[args.index("--resume") + 1], "abc-123")
        self.assertIn("--allow-account-switch", args, "a conversation of the account before still continues")

    async def test_the_account_to_the_sender(self):
        await self.command({"op": "account"}, sender=3)
        self.assertEqual(await self.event(), {"to": 3, "event": {
            "kind": "account", "email": "me@x.com", "plan": "pro", "switching": False,
            "five_hour": None, "seven_day": None, "usage_at": None}})

    async def test_the_plan_usage_of_each_answer_goes_to_every_phone(self):
        await self.command({"op": "account"}, sender=3)
        await self.event()
        await self.open()
        await self.command({"op": "send", "text": "oi"})
        events = await self.events_until("turn_end")
        [account] = [event for event in events if event["kind"] == "account"]
        self.assertEqual(account["email"], "me@x.com")
        self.assertEqual(account["five_hour"], {"percent": 79, "resets_at": 1797546600})
        self.assertEqual(account["seven_day"], {"percent": 33, "resets_at": 1798059600})
        # The same usage again is not news.
        await self.command({"op": "send", "text": "oi"})
        events = await self.events_until("turn_end")
        self.assertFalse([event for event in events if event["kind"] == "account"])

    async def test_refreshing_the_usage_sends_claude_no_message(self):
        await self.command({"op": "refresh_usage"}, sender=3)
        account = (await asyncio.wait_for(self.event(), 10))
        self.assertIsNone(account["to"], "every phone sees it")
        self.assertEqual(account["event"]["email"], "me@x.com")
        self.assertEqual(account["event"]["five_hour"], {"percent": 86, "resets_at": 1797546600})
        self.assertEqual(account["event"]["seven_day"], {"percent": 35, "resets_at": 1798059600})
        self.assertIsNotNone(account["event"]["usage_at"])
        started = await self.started()
        self.assertNotIn("--resume", started["args"])
        self.assertNotEqual(started["cwd"], str(self.home), "an empty folder of its own")
        self.assertFalse(Path(started["cwd"]).exists(), "the folder goes away with it")

    async def test_a_usage_that_cannot_be_read_says_so_to_the_sender(self):
        os.environ["FAKE_CLAUDE_USAGE"] = "none"
        self.addCleanup(os.environ.pop, "FAKE_CLAUDE_USAGE")
        await self.command({"op": "refresh_usage"}, sender=3)
        self.assertEqual(await asyncio.wait_for(self.event(), 10), {"to": 3, "event": {
            "kind": "error", "message": "Não consegui ler o uso do plano do Claude."}})
        self.assertEqual(self.service.usage["usage_at"], None)

    async def test_switching_account_tells_every_phone_and_ends_the_chat(self):
        await self.open()
        await self.command({"op": "switch_account", "email": "work@x.com"}, sender=3)
        no_usage = {"five_hour": None, "seven_day": None, "usage_at": None}
        self.assertEqual(await self.event(), {"to": None, "event": {
            "kind": "account", "email": "me@x.com", "plan": "pro", "switching": True, **no_usage}})
        events = [(await self.event())["event"] for _ in range(2)]
        self.assertEqual(events, [
            {"kind": "closed", "reason": "a conta do Claude foi trocada"},
            {"kind": "account", "email": "work@x.com", "plan": "pro", "switching": False, **no_usage},
        ])

    async def test_a_sign_in_that_fails_says_why_and_keeps_the_chat(self):
        self.account.write_text("fail-login")
        await self.open()
        await self.command({"op": "switch_account", "email": None}, sender=3)
        self.assertTrue((await self.event())["event"]["switching"])
        failed = await self.event()
        self.assertEqual(failed["to"], 3)
        self.assertIn("the browser was closed", failed["event"]["message"])
        self.assertFalse((await self.event())["event"]["switching"])
        self.assertIsNotNone(self.service.chat, "the chat goes on")

    async def test_whisper_says_where_it_runs_to_the_sender(self):
        await self.command({"op": "voice_status"}, sender=3)
        self.assertEqual(await self.event(), {"to": 3, "event": {"kind": "voice", "whisper": True, "detail": "GPU"}})

    async def test_a_recording_becomes_text_and_its_file_is_gone(self):
        audio = base64.b64encode(b"x" * 300).decode()
        await self.command({"op": "transcribe", "audio": audio, "mime": "audio/webm;codecs=opus"}, sender=3)
        self.assertEqual(await self.event(), {"to": 3, "event": {"kind": "transcript", "text": "ouvi 300 bytes de .webm"}})
        [path] = self.whisper_log.read_text().split()
        self.assertFalse(Path(path).exists(), "the recording does not stay on disk")
        await self.command({"op": "transcribe", "audio": base64.b64encode(b"fail").decode(), "mime": "audio/ogg"})
        failed = await self.event()
        self.assertEqual(failed["event"]["kind"], "error")
        self.assertIn("não entendeu", failed["event"]["message"])
        # The worker goes on after a bad recording.
        await self.command({"op": "transcribe", "audio": audio, "mime": "audio/mp4"})
        self.assertEqual((await self.event())["event"]["text"], "ouvi 300 bytes de .m4a")

    async def test_bad_recordings_never_reach_whisper(self):
        for audio, mime in (("não é base64!", "audio/webm"), (base64.b64encode(b"x").decode(), "text/html")):
            await self.command({"op": "transcribe", "audio": audio, "mime": mime}, sender=3)
            routed = await self.event()
            self.assertEqual((routed["to"], routed["event"]["kind"]), (3, "error"))
        self.assertFalse(self.whisper_log.exists())

    async def test_the_mode_changes_in_the_chat_open(self):
        await self.open(mode="ask")
        await self.command({"op": "set_mode", "mode": "auto"}, sender=3)
        routed = await self.event()
        self.assertEqual(routed, {"to": None, "event": {"kind": "mode", "mode": "auto"}}, "every phone hears of it")
        await self.command({"op": "set_mode", "mode": "plan"}, sender=3)
        self.assertEqual((await self.event())["event"]["kind"], "error")

    async def test_the_models_claude_code_offers_go_to_the_asking_phone(self):
        await self.command({"op": "models"}, sender=3)
        self.assertEqual(await asyncio.wait_for(self.event(), 10), {"to": 3, "event": {
            "kind": "models", "current": "default", "models": [
                {"value": "default", "name": "Default (recommended)", "description": "Opus 5.5 · For complex work"},
                {"value": "sonnet", "name": "Sonnet", "description": "Sonnet 5.5 · Efficient"},
            ]}}, "a name that would read as an option is left out")
        started = await self.started()
        self.assertNotIn("--model", started["args"])
        self.assertFalse(Path(started["cwd"]).exists(), "asked in a folder of its own, gone after")

    async def test_the_model_chosen_switches_the_chat_open_and_the_next_ones(self):
        await self.open()
        await self.command({"op": "set_model", "model": "sonnet"}, sender=3)
        routed = await asyncio.wait_for(self.event(), 10)
        self.assertIsNone(routed["to"], "every phone hears of it")
        self.assertEqual(routed["event"]["current"], "sonnet")
        for _ in range(500):
            if '"set_model": "sonnet"' in self.log.read_text():
                break
            await asyncio.sleep(0.01)
        self.assertIn('"set_model": "sonnet"', self.log.read_text(), "the chat open switched")
        kept = Path(self.temp.name) / "chat-model"
        self.assertEqual(kept.read_text().strip(), "sonnet")
        self.assertEqual(kept.stat().st_mode & 0o777, 0o600)
        self.assertEqual(chat.Service("claude", self.home, data=Path(self.temp.name)).model, "sonnet",
                         "a restart keeps it")
        await self.command({"op": "close"})
        await self.events_until("closed")
        self.log.unlink()
        await self.open()
        args = (await self.started())["args"]
        self.assertEqual(args[args.index("--model") + 1], "sonnet")

    async def test_a_model_claude_code_does_not_offer_is_refused(self):
        for model in ("fable", "--bad"):
            await self.command({"op": "set_model", "model": model}, sender=3)
            routed = await asyncio.wait_for(self.event(), 10)
            self.assertEqual((routed["to"], routed["event"]["kind"]), (3, "error"))
        self.assertEqual(self.service.model, "default")
        self.assertFalse((Path(self.temp.name) / "chat-model").exists())

    async def test_resuming_shows_where_the_conversation_stopped(self):
        write_session(self.projects, self.home / "projetos/alpha", "abc-123",
                      [user("antes"), assistant({"type": "text", "text": "resposta de antes"})], 1)
        await self.open(resume="abc-123")
        self.assertEqual(await self.events_until("turn_end"), [
            {"kind": "session", "session_id": "abc-123"},
            {"kind": "user_text", "text": "antes"},
            {"kind": "text", "text": "resposta de antes"},
            {"kind": "turn_end", "error": None},
        ])
        await self.command({"op": "send", "text": "oi"})
        events = await self.events_until("turn_end")
        self.assertIn({"kind": "text", "text": "Ol"}, events)

    async def test_the_conversations_of_a_folder_to_the_sender(self):
        write_session(self.projects, self.home / "projetos/alpha", "s1", [user("oi")], 1_000)
        await self.command({"op": "sessions", "cwd": str(self.home / "projetos/alpha")}, sender=3)
        routed = await self.event()
        self.assertEqual(routed, {"to": 3, "event": {
            "kind": "sessions", "cwd": str((self.home / "projetos/alpha").resolve()),
            "sessions": [{"id": "s1", "title": "oi", "updated": 1_000}],
        }})

    async def test_permission_allowed_and_denied_from_the_phone(self):
        await self.open()
        for allow, said in ((True, "ran"), (False, "denied")):
            await self.command({"op": "send", "text": "tool"})
            events = await self.events_until("permission")
            self.assertIn({"kind": "tool", "name": "Bash", "summary": "touch b.txt"}, events)
            self.assertEqual(events[-1], {"kind": "permission", "request_id": "perm-1", "tool": "Bash",
                                          "summary": "touch b.txt"})
            await self.command({"op": "answer", "request_id": "perm-1", "allow": allow})
            events = await self.events_until("turn_end")
            self.assertEqual(events[0], {"kind": "answered", "request_id": "perm-1", "allowed": allow})
            self.assertIn({"kind": "text", "text": said}, events)

    async def test_an_unanswered_permission_is_denied_after_a_while(self):
        await self.open()
        await self.command({"op": "send", "text": "tool"})
        await self.events_until("permission")
        events = await self.events_until("turn_end")
        self.assertEqual(events[0], {"kind": "answered", "request_id": "perm-1", "allowed": False})
        self.assertIn({"kind": "text", "text": "denied"}, events)
        # A late answer changes nothing.
        await self.command({"op": "answer", "request_id": "perm-1", "allow": True})
        await self.command({"op": "send", "text": "oi"})
        self.assertEqual((await self.event())["event"]["kind"], "user_text")

    async def test_interrupting_ends_the_turn_and_the_chat_goes_on(self):
        await self.open()
        await self.command({"op": "send", "text": "long"})
        await self.events_until("text")
        await self.command({"op": "interrupt"})
        events = await self.events_until("turn_end")
        self.assertEqual(events[-1], {"kind": "turn_end", "error": "Interrompido."})
        await self.command({"op": "send", "text": "oi"})
        self.assertEqual((await self.events_until("turn_end"))[-1], {"kind": "turn_end", "error": None})

    async def test_claude_exiting_ends_the_chat_and_says_why(self):
        await self.open()
        await self.command({"op": "send", "text": "exit"})
        events = await self.events_until("closed")
        self.assertEqual(events[-1], {"kind": "closed", "reason": "Error: not logged in"})
        await self.command({"op": "send", "text": "oi"})
        self.assertEqual((await self.event())["to"], 7, "no chat: told to the sender only")

    async def test_folders_outside_the_home_are_refused_to_the_sender(self):
        for cwd in ("/etc", str(self.home / ".config"), str(self.home / "out")):
            await self.command({"op": "open", "cwd": cwd, "mode": "ask", "resume": None}, sender=3)
            routed = await self.event()
            self.assertEqual(routed["to"], 3)
            self.assertEqual(routed["event"]["kind"], "error")
        await self.command({"op": "open", "cwd": str(self.home / "projetos/alpha"), "mode": "ask",
                            "resume": "../../../etc/passwd"}, sender=3)
        self.assertEqual((await self.event())["event"], {"kind": "error", "message": "Sessão inválida."})
        await self.command({"op": "sessions", "cwd": str(self.home / ".config")}, sender=3)
        self.assertEqual((await self.event())["event"]["kind"], "error")
        self.assertFalse(self.log.exists(), "Claude Code never started")
        await self.command({"op": "list_dirs", "path": str(self.home / "projetos")}, sender=3)
        routed = await self.event()
        self.assertEqual((routed["to"], routed["event"]["dirs"]), (3, ["alpha", "Beta"]))

    async def test_a_daemon_that_connects_later_gets_the_chat_so_far(self):
        await self.open()
        await self.command({"op": "send", "text": "oi"})
        await self.events_until("turn_end")
        reader, writer = await asyncio.open_unix_connection(str(self.socket))
        kinds = []
        while not kinds or kinds[-1] != "turn_end":
            kinds.append((await self.event(reader))["event"]["kind"])
        writer.close()
        self.assertEqual(kinds, ["opened", "user_text", "session", "text", "text", "turn_end"])

    async def test_opening_another_chat_closes_the_first(self):
        await self.open()
        await self.command({"op": "open", "cwd": str(self.home / "projetos/Beta"), "mode": "auto", "resume": None})
        events = await self.events_until("opened")
        self.assertEqual(events[0], {"kind": "closed", "reason": None})
        self.assertEqual(events[-1]["cwd"], str((self.home / "projetos/Beta").resolve()))
        await self.command({"op": "close"})
        self.assertEqual((await self.event())["event"], {"kind": "closed", "reason": None})


if __name__ == "__main__":
    unittest.main()
