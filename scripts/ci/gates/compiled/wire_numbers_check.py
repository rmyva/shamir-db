#!/usr/bin/env python3
"""The numbers of wire-dictionary.json may only be appended.

A variant or member has the number in its ``id`` (or ``numeric_id``), else its
declaration position. A retired number is listed in the type's ``reserved``.
Compared with the dictionary at ``--base``: a number that is gone, or that now
names something else, fails.

Exit codes: 0 pass, 1 findings, 2 usage or unreadable input.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

DICTIONARY = "docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"


def scopes(dictionary):
    """(scope name, entries, reserved) of every numbered list."""
    for name, entry in dictionary["types"].items():
        for key in ("variants", "fields"):
            if key in entry:
                yield name, entry[key], entry.get("reserved", [])
        for variant in entry.get("variants", []):
            if "fields" in variant:
                yield (
                    "%s::%s" % (name, variant["name"]),
                    variant["fields"],
                    variant.get("reserved", []),
                )


def numbers(entries):
    out = {}
    for position, item in enumerate(entries):
        out.setdefault(item.get("id", item.get("numeric_id", position)), []).append(
            item["name"]
        )
    return out


def self_findings(dictionary):
    findings = []
    for scope, entries, reserved in scopes(dictionary):
        explicit = sum(1 for e in entries if "id" in e or "numeric_id" in e)
        if explicit not in (0, len(entries)):
            findings.append("%s: number every entry or none" % scope)
        for number, names in sorted(numbers(entries).items()):
            if len(names) > 1:
                findings.append(
                    "%s: number %d is used by %s" % (scope, number, ", ".join(names))
                )
            if number in reserved:
                findings.append(
                    "%s: retired number %d is used by %s" % (scope, number, names[0])
                )
    return findings


def compare(base, head):
    findings = self_findings(head)
    if "numbering" not in base:
        return findings
    now = {scope: (numbers(e), set(r)) for scope, e, r in scopes(head)}
    for scope, entries, reserved in scopes(base):
        live, retired = now.get(scope, ({}, set()))
        for number, names in sorted(numbers(entries).items()):
            if number in retired:
                continue
            if number not in live:
                findings.append(
                    "%s: number %d (%s) was removed" % (scope, number, names[0])
                )
            elif live[number][0] != names[0]:
                findings.append(
                    "%s: number %d was %s and now is %s"
                    % (scope, number, names[0], live[number][0])
                )
        for number in sorted(set(reserved) - retired):
            findings.append("%s: retired number %d was freed" % (scope, number))
    return findings


def base_text(root, rev):
    """The dictionary at ``rev``; None where it did not exist."""
    listed = subprocess.run(
        ["git", "-C", str(root), "ls-tree", "--name-only", rev, "--", DICTIONARY],
        capture_output=True,
        check=True,
    )
    if not listed.stdout.strip():
        return None
    shown = subprocess.run(
        ["git", "-C", str(root), "show", "%s:%s" % (rev, DICTIONARY)],
        capture_output=True,
        check=True,
    )
    return shown.stdout.decode("utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", required=True, help="base revision")
    args = parser.parse_args(argv)
    root = Path(__file__).resolve().parents[4]
    try:
        head = json.loads((root / DICTIONARY).read_text(encoding="utf-8"))
        old = base_text(root, args.base)
        findings = compare(json.loads(old) if old else {}, head)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as exc:
        print("wire_numbers_check.py: %s" % exc, file=sys.stderr)
        return 2
    for finding in findings:
        print("::error file=%s::%s" % (DICTIONARY, finding))
    print("wire numbers: %d problem(s)" % len(findings))
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
