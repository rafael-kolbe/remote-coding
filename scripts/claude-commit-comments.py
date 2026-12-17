#!/usr/bin/env python3
"""Claude Code PreToolUse hook on Bash (.claude/settings.json): before a
`git commit` goes through, hands Claude the comments whose code the commit
changes while the comments stay as they were (scripts/stale-comments.py),
so each is checked against the new code first (CLAUDE.md, "Comments").

Exit 2 blocks the command and gives Claude the list; Claude reviews, fixes
what no longer tells the truth, and commits again. A warning blocks only
once: the ones already shown are kept in .git/claude-commit-comments-seen,
and come back only if the comment or its code changes again. Anything that
is not a commit passes untouched (exit 0).
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# `git commit`, also after `cd … &&` or with git options before the verb
# (`git -c user.name=x commit`). A word boundary keeps `git commit-tree` out.
COMMIT = re.compile(r"(?:^|[\s;&|(])git(?:\s+-[cC]\s+\S+|\s+--?[\w-]+(?:=\S+)?)*\s+commit(?![\w-])")

# Flags that make the commit stage tracked changes itself: then the index is
# not what gets committed, and the working tree is. `-a` may be bundled with
# other short flags (`-am`); `--amend` and `--all-…` look alike but are not it.
ALL = re.compile(r"(?:^|\s)(?:-[A-Za-z]*a[A-Za-z]*|--all)(?=\s|$)")


def commit_command(command: str) -> str | None:
    """The part of `command` from `git commit` up to the end of its line or
    the next shell separator, or None when it does not commit. Only the first
    line counts: a heredoc body (the message) is not shell."""
    first_line = command.splitlines()[0] if command else ""
    match = COMMIT.search(first_line)
    if match is None:
        return None
    rest = first_line[match.end() :]
    return re.split(r"&&|\|\||;|\|", rest, maxsplit=1)[0]


def stale_comments_args(command: str) -> list[str] | None:
    """Arguments for stale-comments.py that match what `command` commits, or
    None when it is not a commit."""
    flags = commit_command(command)
    if flags is None:
        return None
    # `-a` commits the working tree's tracked changes: compare it with HEAD.
    return [] if ALL.search(flags) else ["--staged"]


def main() -> int:
    try:
        event = json.load(sys.stdin)
    except json.JSONDecodeError:
        return 0
    command = event.get("tool_input", {}).get("command", "")
    args = stale_comments_args(command)
    if args is None:
        return 0
    git_dir = subprocess.run(
        ["git", "rev-parse", "--git-dir"], cwd=ROOT, capture_output=True, text=True, check=True
    ).stdout.strip()
    seen = (ROOT / git_dir / "claude-commit-comments-seen").resolve()
    output = subprocess.run(
        [str(ROOT / "scripts" / "stale-comments.py"), *args, "--seen", str(seen)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    if not output:
        return 0
    sys.stderr.write(
        output
        + "Commit held back for review (CLAUDE.md, \"Comments\"): read each comment against "
        "the code it covers, fix it when it no longer tells the truth, leave it when it "
        "still does, then commit again.\n"
    )
    return 2


if __name__ == "__main__":
    sys.exit(main())
