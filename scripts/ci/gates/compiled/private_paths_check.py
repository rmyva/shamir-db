#!/usr/bin/env python3
"""Refuse paths of somebody's own machine in tracked text files.

A path below a development drive, a home folder or a WSL mount of one says
nothing to another reader and tells the public who and where the author is.
Write it relative to the repository, or as ``$REPO``, ``$DEV``, ``$ARTIFACTS``,
``$HOME``.

Exit codes: 0 clean, 1 a private path was found, 2 internal error.
Python 3 standard library only.
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]

# Home folders that name nobody: CI accounts and documentation placeholders.
NOBODY = r"(?:runner|runneradmin|me|you|user|username|name|public|default)\b"
_SEP = r"[\\/]+"
_DRIVE = r"(?:(?<![A-Za-z])[A-Za-z]:|/mnt/[a-z](?=/)|(?<![\w.$}>-])/[a-z](?=/))"
PRIVATE = re.compile(
    rf"{_DRIVE}{_SEP}(?:dev{_SEP}\w|system_\w|Users{_SEP}(?!{NOBODY})\w)",
    re.IGNORECASE,
)

# Files whose subject is such a path.
EXEMPT = frozenset(
    {
        "scripts/ci/tests/gates/compiled/test_private_paths_check.py",
    }
)


def find(text: str) -> list[tuple[int, str]]:
    """``(line number, match)`` of every private path in ``text``."""
    return [
        (number, match.group(0))
        for number, line in enumerate(text.splitlines(), 1)
        for match in PRIVATE.finditer(line)
    ]


def tracked(root: Path) -> list[str]:
    out = subprocess.run(
        ["git", "ls-files", "-z"], cwd=root, check=True, capture_output=True
    ).stdout
    return [name for name in out.decode("utf-8").split("\0") if name]


def scan(root: Path, names: list[str]) -> list[str]:
    problems = []
    for name in names:
        path = root / name
        if name in EXEMPT or not path.is_file():
            continue
        data = path.read_bytes()
        if b"\0" in data:
            continue
        for number, _ in find(data.decode("utf-8", "replace")):
            problems.append(f"{name}:{number}")
    return problems


def main() -> int:
    try:
        problems = scan(ROOT, tracked(ROOT))
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"private_paths_check.py: {error}", file=sys.stderr)
        return 2
    for problem in problems:
        print(f"private path: {problem}")
    if problems:
        print("write it relative to the repository, or as $REPO, $DEV, $HOME")
        return 1
    print("private paths check: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
