"""Tests for scripts/update.py (`make update`, the check of `make online`).
The fake system of the install's tests stands in for git, make, Docker and
systemd: nothing is fetched, merged or restarted for real."""

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_setup import FakeSystem  # noqa: E402

spec = importlib.util.spec_from_file_location("update", SCRIPTS / "update.py")
update = importlib.util.module_from_spec(spec)
sys.modules["update"] = update
spec.loader.exec_module(update)

CRATE = 'name = "remote-coding"\nversion = "1.1.0"\n'
UNIT = update.setup.REMOTE_CONTROL_UNIT


class Machine(FakeSystem):
    """A clean clone of `main` at 1.1.0, with 1.2.0 published."""

    def __init__(self) -> None:
        super().__init__()
        self.programs.add("git")
        self.files[update.CRATE] = CRATE
        self.responses.update(
            {
                ("git", "rev-parse"): (0, "main\n"),
                ("git", "status"): (0, ""),
                ("git", "fetch"): (0, ""),
                ("git", "tag"): (0, "v1.0.0\nv1.1.0\nv1.2.0\nv1.10.0-rc\n"),
                ("git", "merge-base"): (1, ""),
                ("git", "merge"): (0, ""),
                ("git", "ls-remote"): (
                    0,
                    "aaa\trefs/tags/v1.0.0\nbbb\trefs/tags/v1.2.0\nccc\trefs/tags/v1.1.0\n",
                ),
                ("docker", "inspect"): (0, "true\n"),
                ("systemctl", "--user", "is-active"): (0, "active\n"),
                ("systemctl", "--user", "is-enabled"): (0, "enabled\n"),
            }
        )

    def commands(self, *prefix: str) -> list[tuple[str, ...]]:
        return [command for command in self.ran if command[: len(prefix)] == prefix]


class VersionsTest(unittest.TestCase):
    def test_versions_compare_as_numbers_and_ignore_other_tags(self):
        self.assertEqual(update.parse_version("v1.10.0"), (1, 10, 0))
        self.assertIsNone(update.parse_version("v1.2.0-rc"))
        self.assertEqual(update.newest(["v1.9.0", "v1.10.0", "v2.0.0-rc", "junk"]), "v1.10.0")
        self.assertIsNone(update.newest(["junk"]))


class CheckTest(unittest.TestCase):
    def test_a_newer_release_is_told_with_a_notification(self):
        system = Machine()
        system.programs.add("notify-send")
        self.assertEqual(update.main(["check", "--notify"], system), 0)
        self.assertIn("1.2.0", system.output())
        self.assertIn("make update", system.output())
        [notification] = system.commands("notify-send")
        self.assertIn("1.2.0", notification[-1])

    def test_nothing_is_said_when_up_to_date_or_offline(self):
        system = Machine()
        system.files[update.CRATE] = CRATE.replace("1.1.0", "1.2.0")
        update.main(["check", "--notify"], system)
        self.assertEqual(system.said, [])
        system = Machine()
        system.responses[("git", "ls-remote")] = (128, "could not resolve host")
        self.assertEqual(update.main(["check"], system), 0)
        self.assertEqual(system.said, [])

    def test_check_changes_nothing(self):
        system = Machine()
        update.main(["check"], system)
        self.assertEqual([command[:2] for command in system.ran], [("git", "ls-remote")])


class UpdateTest(unittest.TestCase):
    def test_moves_to_the_newest_release_and_restarts_with_its_code(self):
        system = Machine()
        self.assertEqual(update.main([], system), 0)
        self.assertIn(("git", "merge", "--ff-only", "v1.2.0"), system.ran)
        restart = system.ran[-1]
        self.assertEqual(restart[1:], (str(update.ROOT / "scripts/update.py"), "restart"))
        self.assertIn("1.1.0 → 1.2.0", system.output())

    def test_up_to_date_changes_nothing(self):
        system = Machine()
        system.responses[("git", "merge-base")] = (0, "")
        self.assertEqual(update.main([], system), 0)
        self.assertEqual(system.commands("git", "merge", "--ff-only"), [])
        self.assertIn("Já está na última versão", system.output())

    def test_stops_on_another_branch(self):
        system = Machine()
        system.responses[("git", "rev-parse")] = (0, "my-feature\n")
        self.assertEqual(update.main([], system), 1)
        self.assertEqual(system.commands("git", "fetch"), [])
        self.assertIn("git switch main", system.output())

    def test_stops_on_files_edited_by_hand(self):
        system = Machine()
        system.responses[("git", "status")] = (0, " M Makefile\n M scripts/phone.py\n")
        self.assertEqual(update.main([], system), 1)
        self.assertEqual(system.commands("git", "fetch"), [])
        self.assertIn("    Makefile", system.output())
        self.assertIn("git stash", system.output())

    def test_stops_when_main_has_commits_the_release_lacks(self):
        system = Machine()
        system.responses[("git", "merge")] = (128, "Not possible to fast-forward")
        self.assertEqual(update.main([], system), 1)
        self.assertNotIn("restart", system.ran[-1])
        self.assertIn("git log --oneline v1.2.0..main", system.output())

    def test_stops_without_network(self):
        system = Machine()
        system.responses[("git", "fetch")] = (128, "Could not resolve host: github.com")
        self.assertEqual(update.main([], system), 1)
        self.assertEqual(system.commands("git", "merge"), [])
        self.assertIn("Could not resolve host", system.output())

    def test_needs_git(self):
        system = Machine()
        system.programs.discard("git")
        self.assertEqual(update.main([], system), 1)
        self.assertEqual(system.ran, [])


class RestartTest(unittest.TestCase):
    def installed(self, system: Machine) -> None:
        system.files[UNIT] = "WorkingDirectory=/home/me/Projetos\n"
        system.files[update.setup.CHAT_UNIT] = "ExecStart=chat.py\n"

    def test_puts_back_on_what_was_on(self):
        system = Machine()
        self.installed(system)
        self.assertEqual(update.main(["restart"], system), 0)
        self.assertIn(("make", "service-install"), system.ran)
        self.assertIn(("make", "remote-control-install", "WORKDIR=/home/me/Projetos"), system.ran)
        self.assertIn(("make", "cleanup-install"), system.ran)
        self.assertIn(("make", "up"), system.ran)
        self.assertIn(("systemctl", "--user", "restart", update.PHONE_WATCH), system.ran)
        self.assertIn(("systemctl", "--user", "restart", update.CHAT), system.ran)
        self.assertEqual(system.commands("systemctl", "--user", "restart", update.REMOTE_CONTROL), [])
        self.assertIn("/mcp", system.output())

    def test_what_was_off_stays_off(self):
        system = Machine()
        system.responses[("docker", "inspect")] = (1, "No such object")
        system.responses[("systemctl", "--user", "is-active")] = (3, "inactive\n")
        system.responses[("systemctl", "--user", "is-enabled")] = (1, "disabled\n")
        self.assertEqual(update.main(["restart"], system), 0)
        self.assertEqual(system.commands("make"), [])
        self.assertEqual(system.commands("systemctl", "--user", "restart"), [])
        self.assertIn("make online", system.output())

    def test_a_changed_remote_control_unit_is_told_not_restarted(self):
        system = Machine()
        self.installed(system)

        def reinstall(*command):
            system.ran.append(command)
            if command[:2] == ("make", "remote-control-install"):
                system.files[UNIT] += "Restart=always\n"
            return 0

        system.interactive = reinstall
        update.main(["restart"], system)
        self.assertIn("make offline e depois make online", system.output())

    def test_from_a_version_without_the_chat_it_is_added_and_remote_control_kept(self):
        system = Machine()
        system.files[UNIT] = "WorkingDirectory=/home/me/Projetos\n"
        # The chat was not running: it did not exist yet.
        system.responses[("systemctl", "--user", "is-active")] = (3, "inactive\n")

        def reinstall(*command):
            system.ran.append(command)
            if command == ("make", "service-install"):
                system.files[update.setup.CHAT_UNIT] = "ExecStart=chat.py\n"
            return 0

        system.interactive = reinstall
        self.assertEqual(update.main(["restart"], system), 0)
        self.assertIn(("make", "service-install"), system.ran)
        self.assertIn(("make", "remote-control-install", "WORKDIR=/home/me/Projetos"), system.ran)
        self.assertIn(("systemctl", "--user", "restart", update.CHAT), system.ran, "the chat starts with the rest")
        self.assertEqual(system.commands("systemctl", "--user", "restart", update.PHONE_WATCH), [])
        self.assertIn("make remote-control-off", system.output())

    def test_without_remote_control_none_is_installed(self):
        system = Machine()
        system.files[update.setup.CHAT_UNIT] = "ExecStart=chat.py\n"
        self.assertEqual(update.main(["restart"], system), 0)
        self.assertIn(("make", "service-install"), system.ran)
        self.assertFalse([command for command in system.ran if "remote-control-install" in command])

    def test_a_failure_says_so(self):
        system = Machine()
        system.interactive_codes[("make", "up")] = 2
        self.assertEqual(update.main(["restart"], system), 1)
        self.assertIn("falhou", system.output())


if __name__ == "__main__":
    unittest.main()
