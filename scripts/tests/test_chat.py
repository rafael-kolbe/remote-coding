"""Tests for scripts/chat.py, the PC's chat service: folders the phone may
see, Claude Code's output as chat events, and the service end to end against
a fake `claude` (fake_claude.py) in a throwaway home folder."""

import asyncio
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
        self.service = chat.Service(str(FAKE_CLAUDE), self.home, answer_within=0.5, projects=self.projects)
        self.server = asyncio.create_task(chat.serve(self.service, self.socket, signals=False))
        for _ in range(100):
            if self.socket.exists():
                break
            await asyncio.sleep(0.01)
        self.reader, self.writer = await asyncio.open_unix_connection(str(self.socket))

    async def asyncTearDown(self):
        self.writer.close()
        await self.service.close(None)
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
        events = await self.events_until("turn_end")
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
