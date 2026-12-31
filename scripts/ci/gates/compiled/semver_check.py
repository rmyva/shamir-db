#!/usr/bin/env python3
"""Public Rust API compatibility against a git baseline (cargo-semver-checks).

No crate is published, so the baseline is git: the newest ``v*`` release tag
that is an ancestor of HEAD, otherwise the merge base with master (on a master
push, the previous tip).

Policy, per crate, from its current version:

* pre-release (``0.1.0-alpha.1``): breaking changes are listed in the job
  summary and do not fail. ``--release-type minor`` is mandatory here: with an
  unchanged pre-release version the tool assumes a major bump and runs no
  breaking-change lint at all.
* no pre-release suffix: the tool derives the allowed bump from the versions
  and a violation fails the job.

A tool error (any exit status other than 0 and 100) fails. One case is not
the change's fault: the tool resolves dependencies without the lockfile, so a
locked version that the registry has since yanked cannot be selected. For a
pre-release version the crate is then reported as not compared and the job
passes; for a release version it fails.

The tool re-resolves dependencies with ``cargo update``. It runs offline after
``cargo fetch --locked`` of both trees, so it cannot pull a version that no
committed lockfile has admitted (dependency cooldown).

Not listed: the proc-macro crates (``shamir-sdk-macros``,
``shamir-query-builder-macros``, ``shamir-wire-derive``), which the pinned
tool version cannot check.

Python 3 standard library only; ``python3 -I`` compatible.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
from typing import Any, Callable

PUBLIC_API_CRATES = (
    "shamir-client",  # client SDK
    "shamir-query-builder",  # shamir_client::builder and shamir_sdk::builder
    "shamir-query-named",  # requests of a program without a connection, by name
    "shamir-query-types",  # wire types re-exported by the client SDK and builder
    "shamir-types",  # QueryValue and the value types inside those wire types
    "shamir-collections",  # TMap/TSet/THasher re-exported by shamir-types
    "shamir-sdk",  # guest SDK for WASM functions
)
# Exit status of cargo-semver-checks for "completed, found violations".
VIOLATIONS_EXIT_CODE = 100
# cargo's message when the registry cannot satisfy a locked requirement.
UNRESOLVABLE_MARKER = "failed to select a version for the requirement"
# Keeps the whole summary below GitHub's 1 MiB step limit.
MAX_FINDINGS_CHARS = 60_000
TAG_RE = re.compile(r"v(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?")
SHA_RE = re.compile(r"[0-9a-f]{40}")

Runner = Callable[..., Any]


def is_strict(version: str) -> bool:
    return "-" not in version.split("+", 1)[0]


def _tag_key(match: re.Match[str]) -> tuple[Any, ...]:
    """SemVer precedence: a release sorts above its pre-releases."""
    major, minor, patch, pre = match.groups()
    identifiers = tuple(
        (0, int(part), "") if part.isdigit() else (1, 0, part)
        for part in (pre.split(".") if pre else ())
    )
    return int(major), int(minor), int(patch), pre is None, identifiers


def newest_release_tag(tags: list[str]) -> str | None:
    matches = [match for match in map(TAG_RE.fullmatch, tags) if match]
    return max(matches, key=_tag_key).string if matches else None


def _capture(run: Runner, argv: list[str]) -> str:
    completed = run(argv, capture_output=True, text=True, check=False)
    if completed.returncode:
        raise RuntimeError(
            "%s failed (exit %d): %s" % (" ".join(argv), completed.returncode, completed.stderr.strip())
        )
    return completed.stdout.strip()


def select_baseline(event: str, before: str, run: Runner) -> tuple[str, str]:
    """Return ``(revision, description)``."""
    tag = newest_release_tag(_capture(run, ["git", "tag", "--merged", "HEAD", "--list", "v*"]).split())
    if tag:
        return "refs/tags/" + tag, "release tag " + tag
    if event == "push":
        if not SHA_RE.fullmatch(before) or set(before) == {"0"}:
            raise RuntimeError("push event without a previous tip: %r" % before)
        return before, "previous master tip " + before
    base = _capture(run, ["git", "merge-base", "origin/master", "HEAD"])
    if base == _capture(run, ["git", "rev-parse", "HEAD"]):
        return "HEAD^", "first parent (HEAD is already on master)"
    return base, "merge base " + base


def export_tree(rev: str, directory: str, run: Runner) -> str:
    """Materialise ``rev`` under ``directory`` without touching the checkout."""
    archive = os.path.join(directory, "baseline.tar")
    _capture(run, ["git", "archive", "--format=tar", "-o", archive, rev])
    tree = os.path.join(directory, "tree")
    with tarfile.open(archive) as handle:
        handle.extractall(tree, filter="data")
    return tree


def package_versions(tree: str, run: Runner) -> dict[str, str]:
    text = _capture(run, ["cargo", "metadata", "--no-deps", "--format-version", "1",
                          "--manifest-path", os.path.join(tree, "Cargo.toml")])
    return {package["name"]: package["version"] for package in json.loads(text)["packages"]}


def selected_crates(package_args: str) -> list[str]:
    """Public crates among the matrix's ``-p a -p b`` selection."""
    names = set(package_args.split()[1::2])
    return [name for name in PUBLIC_API_CRATES if name in names]


def check_command(name: str, version: str, baseline_tree: str) -> list[str]:
    argv = ["cargo", "semver-checks", "--color", "never", "-p", name, "--baseline-root", baseline_tree]
    if not is_strict(version):
        argv += ["--release-type", "minor"]
    return argv


def check_crates(names: list[str], baseline_tree: str, run: Runner) -> tuple[int, list[str]]:
    """Check every crate; return ``(exit status, summary lines)``."""
    current = package_versions(".", run)
    baseline = package_versions(baseline_tree, run)
    for tree in (".", baseline_tree):
        _capture(run, ["cargo", "fetch", "--locked", "--manifest-path", os.path.join(tree, "Cargo.toml")])
    env = dict(os.environ, CARGO_NET_OFFLINE="true")
    status, lines, details = 0, [], []
    for name in names:
        if name not in current:
            raise RuntimeError("public crate %s is not a workspace member; update PUBLIC_API_CRATES" % name)
        version = current[name]
        mode = "strict" if is_strict(version) else "report only"
        label = "`%s` %s (%s)" % (name, version, mode)
        if name not in baseline:
            lines.append("- %s: not in the baseline, nothing to compare" % label)
            continue
        print("== %s" % label, flush=True)
        completed = run(check_command(name, version, baseline_tree),
                        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env, check=False)
        findings = completed.stdout.strip()
        errors = completed.stderr.strip()
        print(findings, flush=True)
        print(errors, file=sys.stderr, flush=True)
        if completed.returncode == 0:
            lines.append("- %s: no breaking changes" % label)
            continue
        if completed.returncode == VIOLATIONS_EXIT_CODE:
            lines.append("- %s: **breaking changes**" % label)
            if is_strict(version):
                status = 1
            else:
                print("::warning::breaking public API changes in %s (allowed for a pre-release)" % name)
        elif UNRESOLVABLE_MARKER in errors and not is_strict(version):
            lines.append("- %s: **not compared**, a locked dependency no longer resolves (yanked?), see the job log" % label)
            print("::warning::public API of %s was not compared: dependency resolution failed" % name)
        else:
            lines.append("- %s: **tool error** (exit %d), see the job log" % (label, completed.returncode))
            status = 1
        if len(findings) > MAX_FINDINGS_CHARS:
            findings = findings[:MAX_FINDINGS_CHARS] + "\n[truncated, see the job log]"
        if findings:
            details += ["", "### %s %s" % (name, version), "~~~~text", findings, "~~~~"]
    return status, lines + details


def write_summary(lines: list[str]) -> None:
    text = "\n".join(["## Public Rust API compatibility", "", *lines, ""])
    print(text)
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if path:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(text)


def main(argv: list[str] | None = None, *, run: Runner = subprocess.run) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--event", required=True,
                        choices=["pull_request", "push", "workflow_dispatch", "schedule"])
    parser.add_argument("--before", default="", help="previous tip of a push event")
    parser.add_argument("--packages", default="", help="matrix selection as -p pairs")
    args = parser.parse_args(argv)

    names = selected_crates(args.packages)
    if not names:
        write_summary(["No public API crate selected."])
        return 0
    try:
        rev, description = select_baseline(args.event, args.before, run)
        with tempfile.TemporaryDirectory() as directory:
            status, lines = check_crates(names, export_tree(rev, directory, run), run)
    except (OSError, RuntimeError, ValueError, KeyError, tarfile.TarError) as exc:
        print("semver_check.py: %s" % exc, file=sys.stderr)
        return 1
    write_summary(["Baseline: %s" % description, "", *lines])
    return status


if __name__ == "__main__":
    sys.exit(main())
