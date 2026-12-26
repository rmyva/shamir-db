#!/usr/bin/env python3
"""Live self-check of the npm audit gate (CI, needs the registry).

An offline scan cannot prove that `npm audit` works. This step runs the same
command the audit gate runs (`npm audit --package-lock-only --omit=dev
--audit-level=high`, plus `--json`) against a temporary fixture lockfile that
pins a PRODUCTION dependency with a published advisory (`vitest 1.6.1`,
found by the supply-chain audit r10). Outcomes:

* npm reports the advisory -> the audit works; the self-check passes.
* npm exits green -> the audit misses a known vulnerable production
  dependency; the self-check fails the job.
* npm fails with a registry/network error -> the result is inconclusive; a
  distinct warning says so (the production audit step fails closed on the
  same runner anyway) — a network failure is never reported as a pass.
* npm is unavailable -> skipped with a warning.

Run as a step of the dependency-audit composite action (deny job and weekly
supply-chain audit). Python 3 standard library only; `python3 -I` compatible.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

FIXTURE_PACKAGE = "vitest"
FIXTURE_VERSION = "1.6.1"
# Exactly the flags of the production audit step in action.yml.
AUDIT_FLAGS = ["--package-lock-only", "--omit=dev", "--audit-level=high"]
NETWORK_MARKERS = ("ENOTFOUND", "EAI_AGAIN", "ECONNREFUSED", "ECONNRESET",
                   "ETIMEDOUT", "fetch failed")


def fixture_lockfile():
    """Lockfile pinning one known vulnerable PRODUCTION dependency."""
    return {
        "name": "audit-selfcheck",
        "version": "0.0.0",
        "lockfileVersion": 3,
        "packages": {
            "": {
                "name": "audit-selfcheck",
                "version": "0.0.0",
                "dependencies": {FIXTURE_PACKAGE: FIXTURE_VERSION},
            },
            f"node_modules/{FIXTURE_PACKAGE}": {"version": FIXTURE_VERSION},
        },
    }


def classify(completed):
    """'advisory' | 'clean' | 'network' | 'unknown' from one npm audit run.

    An advisory only counts when npm itself exited 1 AND reports the fixture
    package at high or critical severity. A green exit is 'clean' even when
    vulnerability JSON is present — rc 0 must never read as a detection.
    """
    if completed.returncode == 0:
        return "clean"
    try:
        document = json.loads(completed.stdout or "{}")
    except ValueError:
        return "unknown"
    if not isinstance(document, dict):
        return "unknown"
    vulnerabilities = document.get("vulnerabilities")
    if completed.returncode == 1 and isinstance(vulnerabilities, dict):
        finding = vulnerabilities.get(FIXTURE_PACKAGE)
        if isinstance(finding, dict) and \
                finding.get("severity") in ("high", "critical"):
            return "advisory"
        return "unknown"
    error = document.get("error")
    text = " ".join(str(error.get(key, "")) for key in ("code", "summary")) \
        if isinstance(error, dict) else ""
    if any(marker in text for marker in NETWORK_MARKERS):
        return "network"
    return "unknown"


def run_audit(directory, npm):
    return subprocess.run(
        [npm, "audit", *AUDIT_FLAGS, "--json"],
        cwd=str(directory), capture_output=True, text=True, timeout=300)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args(argv)
    npm = shutil.which("npm")
    if npm is None:
        print("::warning::audit self-check skipped: npm is not available")
        return 0
    with tempfile.TemporaryDirectory(prefix="npm-audit-selfcheck-") as tmp:
        (Path(tmp) / "package.json").write_text(json.dumps(
            {"name": "audit-selfcheck", "version": "0.0.0",
             "dependencies": {FIXTURE_PACKAGE: FIXTURE_VERSION}},
            indent=2), encoding="utf-8")
        (Path(tmp) / "package-lock.json").write_text(
            json.dumps(fixture_lockfile(), indent=2), encoding="utf-8")
        try:
            completed = run_audit(tmp, npm)
        except subprocess.TimeoutExpired:
            print("::warning::audit self-check inconclusive: npm audit "
                  "timed out (network failure, not an advisory)",
                  file=sys.stderr)
            return 0
    outcome = classify(completed)
    if outcome == "advisory":
        print(f"audit self-check PASSED: npm audit flags "
              f"{FIXTURE_PACKAGE}@{FIXTURE_VERSION} as a production advisory")
        return 0
    if outcome == "network":
        print("::warning::audit self-check inconclusive: the npm registry is "
              "unreachable (network failure, not an advisory); the "
              "production audit step fails closed on the same condition",
              file=sys.stderr)
        return 0
    if outcome == "clean":
        print(f"::error::audit self-check FAILED: npm audit reported no "
              f"advisory for {FIXTURE_PACKAGE}@{FIXTURE_VERSION} in "
              f"production dependencies — the audit gate is broken",
              file=sys.stderr)
        return 1
    tail = (completed.stderr or "").strip().splitlines()[-3:]
    print(f"::error::audit self-check FAILED: unexpected npm audit failure "
          f"(rc={completed.returncode}): {' | '.join(tail)}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
