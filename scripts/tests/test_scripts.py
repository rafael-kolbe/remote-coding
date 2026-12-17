"""Tests for the comment-review scripts (stale-comments.py and the commit
hook). They run the scripts as Claude Code and git would, against a
throwaway git repository in a temporary directory: the real repository is
never touched. Run with `make check-scripts`."""

import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent


def load(name: str):
    """Imports a script whose file name is not a valid module name."""
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / name)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


hook = load("claude-commit-comments.py")

ORIGINAL = """\
/// Adds one to the value.
fn bump(value: u32) -> u32 {
    value + 1
}
"""

# The code under the doc changed and the doc did not: it now lies.
CODE_ONLY = ORIGINAL.replace("value + 1", "value + 2")

# Both changed together: reviewed as part of the diff, not a warning.
BOTH = CODE_ONLY.replace("Adds one", "Adds two")


class TempRepo:
    """A git repository in a temporary directory, with the scripts copied in
    (the hook finds stale-comments.py next to itself and runs in its repo)."""

    def __init__(self) -> None:
        self.dir = Path(tempfile.mkdtemp())
        shutil.copytree(SCRIPTS, self.dir / "scripts", ignore=shutil.ignore_patterns("tests"))
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "Test")
        self.write(ORIGINAL)
        self.git("add", ".")
        self.git("commit", "-q", "-m", "start")

    def git(self, *args: str) -> str:
        return subprocess.run(
            ["git", *args], cwd=self.dir, capture_output=True, text=True, check=True
        ).stdout

    def write(self, text: str) -> None:
        (self.dir / "lib.rs").write_text(text)

    def stale(self, *args: str) -> str:
        return subprocess.run(
            [str(self.dir / "scripts" / "stale-comments.py"), *args],
            cwd=self.dir,
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    def run_hook(self, command: str) -> subprocess.CompletedProcess:
        event = json.dumps({"tool_name": "Bash", "tool_input": {"command": command}})
        return subprocess.run(
            [sys.executable, str(self.dir / "scripts" / "claude-commit-comments.py")],
            input=event,
            capture_output=True,
            text=True,
        )

    def remove(self) -> None:
        shutil.rmtree(self.dir)


class StaleCommentsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = TempRepo()
        self.addCleanup(self.repo.remove)

    def test_code_changed_under_an_unchanged_comment_is_listed(self) -> None:
        self.repo.write(CODE_ONLY)
        self.assertIn("lib.rs:1:", self.repo.stale())

    def test_comment_changed_with_its_code_is_not_listed(self) -> None:
        self.repo.write(BOTH)
        self.assertEqual(self.repo.stale(), "")

    def test_staged_looks_at_the_index_not_the_working_tree(self) -> None:
        # Staged: the comment-only fix. Working tree: also the code change,
        # which the next commit would not hold.
        self.repo.write(CODE_ONLY)
        self.assertEqual(self.repo.stale("--staged"), "")
        self.repo.git("add", "lib.rs")
        self.assertIn("lib.rs:1:", self.repo.stale("--staged"))

    def test_staged_reads_the_staged_lines(self) -> None:
        # The working tree gains lines above after staging: line numbers in
        # the report must still be those of the staged file.
        self.repo.write(CODE_ONLY)
        self.repo.git("add", "lib.rs")
        self.repo.write("// a new first line\n\n" + CODE_ONLY)
        self.assertIn("lib.rs:1:", self.repo.stale("--staged"))

    def test_seen_warnings_are_not_repeated(self) -> None:
        seen = self.repo.dir / "seen"
        self.repo.write(CODE_ONLY)
        self.assertIn("lib.rs:1:", self.repo.stale("--seen", str(seen)))
        self.assertEqual(self.repo.stale("--seen", str(seen)), "")


class CommitDetectionTest(unittest.TestCase):
    def test_plain_commit_reviews_the_index(self) -> None:
        self.assertEqual(hook.stale_comments_args('git commit -m "x"'), ["--staged"])

    def test_commit_after_cd_is_detected(self) -> None:
        self.assertEqual(hook.stale_comments_args("cd repo && git commit -q -F -"), ["--staged"])

    def test_git_options_before_the_verb(self) -> None:
        self.assertEqual(hook.stale_comments_args("git -c a.b=c commit"), ["--staged"])

    def test_all_flag_reviews_the_working_tree(self) -> None:
        for command in ("git commit -a -m x", "git commit -am x", "git commit --all"):
            with self.subTest(command=command):
                self.assertEqual(hook.stale_comments_args(command), [])

    def test_amend_is_not_all(self) -> None:
        self.assertEqual(hook.stale_comments_args("git commit --amend"), ["--staged"])

    def test_flags_after_a_separator_belong_to_another_command(self) -> None:
        self.assertEqual(hook.stale_comments_args("git commit -m x && ls -a"), ["--staged"])

    def test_not_a_commit(self) -> None:
        for command in ("git status", "git commit-tree abc", "cargo test"):
            with self.subTest(command=command):
                self.assertIsNone(hook.stale_comments_args(command))

    def test_heredoc_body_is_not_shell(self) -> None:
        command = "git status <<'EOF'\ngit commit -a\nEOF"
        self.assertIsNone(hook.stale_comments_args(command))


class HookTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = TempRepo()
        self.addCleanup(self.repo.remove)

    def test_blocks_a_commit_with_a_stale_comment_once(self) -> None:
        self.repo.write(CODE_ONLY)
        self.repo.git("add", "lib.rs")
        first = self.repo.run_hook('git commit -m "bump by two"')
        self.assertEqual(first.returncode, 2)
        self.assertIn("lib.rs:1:", first.stderr)
        # Reviewed and judged still true: the retry goes through.
        self.assertEqual(self.repo.run_hook('git commit -m "bump by two"').returncode, 0)

    def test_lets_a_clean_commit_through(self) -> None:
        self.repo.write(BOTH)
        self.repo.git("add", "lib.rs")
        self.assertEqual(self.repo.run_hook('git commit -m "bump by two"').returncode, 0)

    def test_ignores_other_commands(self) -> None:
        self.repo.write(CODE_ONLY)
        self.assertEqual(self.repo.run_hook("cargo test").returncode, 0)


if __name__ == "__main__":
    unittest.main()
