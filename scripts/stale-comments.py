#!/usr/bin/env python3
"""Lists comments that may have gone stale: code under a comment changed
since BASE (default HEAD, i.e. the uncommitted work) while the comment
itself did not. A warning for review, never a failure: many changes keep
their comment true.

Usage: scripts/stale-comments.py [--staged] [--only PATH] [--seen FILE] [BASE]
  BASE         what to compare with (default HEAD; e.g. HEAD~1, origin/main)
  --staged     look at what the next commit holds (the index), not the
               working tree: the review CLAUDE.md asks for on every commit
  --only PATH  look at one file only
  --seen FILE  skip what this file lists as already reported, and add the
               new ones to it: a warning comes back only when the comment or
               the code under it changes again (the Claude Code hooks use it)

What a comment covers, by indentation: a comment block right above a line
(attributes such as `#[derive]` in between are skipped) covers that line
and every deeper-indented line under it, plus its closing bracket, so a
function's doc covers its body and a field's doc only the field. A block
covering more than LONG_SCOPE lines (an `impl`, a component) counts only
its first line: a change deep inside it says little about its doc. Module
docs (`//!`) and comments at the end of a code line are left out, and a
changed comment line inside a block (a field's doc) does not make the
block's own comment suspect, nor does code under that changed inner comment
(the field itself).
"""

import argparse
import hashlib
import re
import subprocess
import sys
from pathlib import Path

LONG_SCOPE = 60
SUFFIXES = (".rs", ".ts", ".tsx")
SKIP = ("web/src/protocol/generated/",)


def changed_lines(base: str, staged: bool) -> dict[str, set[int]]:
    """Lines added or modified in each tracked file since `base`, on the
    working tree side (the index side when `staged`); a pure deletion marks
    the line after it."""
    cached = ["--cached"] if staged else []
    diff = subprocess.run(
        ["git", "diff", *cached, "-U0", "--no-color", "--no-ext-diff", base, "--", *(f"*{s}" for s in SUFFIXES)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    changes: dict[str, set[int]] = {}
    path = None
    for line in diff.splitlines():
        if line.startswith("+++ "):
            path = None if line == "+++ /dev/null" else line[6:]
        elif line.startswith("@@") and path:
            hunk = re.match(r"@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", line)
            if hunk:
                start, count = int(hunk.group(1)), int(hunk.group(2) or 1)
                lines = changes.setdefault(path, set())
                if count == 0:
                    lines.add(start + 1)
                else:
                    lines.update(range(start, start + count))
    return changes


def comment_kinds(lines: list[str]) -> list[bool]:
    """Whether each line is a whole-line comment (`//`, `///`, `/* … */`)."""
    kinds = []
    in_block = False
    for line in lines:
        text = line.strip()
        if in_block:
            kinds.append(True)
            in_block = "*/" not in text
        elif text.startswith("/*"):
            kinds.append(True)
            in_block = "*/" not in text[2:]
        else:
            kinds.append(text.startswith("//"))
    return kinds


def indent(line: str) -> int:
    return len(line) - len(line.lstrip())


def blocks(lines: list[str]):
    """Each comment block and the code it covers: (comment range, code range),
    as 1-based inclusive line numbers."""
    kinds = comment_kinds(lines)
    i = 0
    while i < len(lines):
        if not kinds[i]:
            i += 1
            continue
        first = i
        while i < len(lines) and kinds[i]:
            i += 1
        last = i - 1
        if lines[first].strip().startswith("//!"):
            continue
        start = i
        while start < len(lines) and lines[start].strip().startswith(("#[", "#![", "@")):
            start += 1
        if start >= len(lines) or not lines[start].strip():
            continue
        depth = indent(lines[start])
        end = start
        for j in range(start + 1, len(lines)):
            text = lines[j].strip()
            if not text:
                continue
            if indent(lines[j]) > depth:
                end = j
            elif text[0] in "}])>" or text.startswith("</"):
                end = j
                break
            else:
                break
        if end - start + 1 > LONG_SCOPE:
            end = start
        yield (first + 1, last + 1), (i + 1, end + 1)


def summary_of(lines: list[str], first: int, last: int) -> str:
    """The comment's first line with words in it (not a bare `/**`)."""
    for n in range(first, last + 1):
        text = lines[n - 1].strip().lstrip("/*! ").strip()
        if text:
            return text[:70]
    return ""


def read_lines(path: str, staged: bool) -> list[str] | None:
    """The file's lines on the side the diff was taken from: the index when
    `staged` (line numbers of a staged diff point there, not at the working
    tree, which may hold more edits), else the working tree. None when the
    file is gone on that side."""
    if staged:
        shown = subprocess.run(["git", "show", f":{path}"], capture_output=True, text=True)
        return shown.stdout.splitlines() if shown.returncode == 0 else None
    file = Path(path)
    return file.read_text(encoding="utf-8").splitlines() if file.is_file() else None


def main() -> int:
    parser = argparse.ArgumentParser(description="Comments whose code changed without them.")
    parser.add_argument("base", nargs="?", default="HEAD")
    parser.add_argument("--staged", action="store_true")
    parser.add_argument("--only")
    parser.add_argument("--seen", type=Path)
    args = parser.parse_args()
    base = args.base
    seen = set(args.seen.read_text().split()) if args.seen and args.seen.is_file() else set()
    new_keys = []
    found = []
    for path, changed in sorted(changed_lines(base, args.staged).items()):
        if path.startswith(SKIP):
            continue
        if args.only and Path(args.only).resolve() != Path(path).resolve():
            continue
        lines = read_lines(path, args.staged)
        if lines is None:
            continue
        kinds = comment_kinds(lines)
        changed_code = {n for n in changed if n <= len(lines) and not kinds[n - 1]}
        found_blocks = list(blocks(lines))
        explained = {
            n
            for (c_first, c_last), (first, last) in found_blocks
            if changed.intersection(range(c_first, c_last + 1))
            for n in range(first, last + 1)
        }
        changed_code -= explained
        for (c_first, c_last), (first, last) in found_blocks:
            touched = [n for n in range(first, last + 1) if n in changed_code]
            if touched and not changed.intersection(range(c_first, c_last + 1)):
                key = hashlib.sha1(
                    "\n".join([path, *lines[c_first - 1 : last]]).encode()
                ).hexdigest()
                if key in seen:
                    continue
                new_keys.append(key)
                found.append(
                    f"{path}:{c_first}: code changed (line {touched[0]}), comment did not: "
                    + summary_of(lines, c_first, c_last)
                )
    if args.seen and new_keys:
        with args.seen.open("a") as file:
            file.write("".join(f"{key}\n" for key in new_keys))
    if found:
        side = "staged for the next commit" if args.staged else f"since {base}"
        print(f"Comments to review (code under them changed, {side}):")
        print("\n".join(f"  {line}" for line in found))
    return 0


if __name__ == "__main__":
    sys.exit(main())
