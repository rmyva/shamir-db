#!/usr/bin/env python3
"""Aggregate merge gate, including fail-closed matrix and tree skip proofs.

The merge-gate job passes GitHub's ``toJSON(needs)`` object on stdin. A
successful ``affected`` result may authorize a matrix-empty skip only when its
``outputs.matrix`` is the complete version-1 test-matrix JSON contract and
passes the validation below. An arbitrary reason map or partial output is not
an authorization. Tree-equality skips are a separate, push-only proof from
``affected.outputs.tree_green == 'true'`` and are limited to TREE_SKIP_JOBS.

``--draft true`` means the fast tier was selected (not merely that the PR is
a draft); the planner passes false for a draft whose head carries ``[ci full]``.

``--live-evidence`` is the second, independent contract in this file: the
release and nightly live lanes prove only that a job *ran*, so the same
aggregate logic fails them closed on a wrong candidate SHA, a missing or
unhashed server binary, a missing required fixture, zero executed tests, a
failed test, or a test reported skipped without a declared allowance. It reads
no network and no artifact of another run: only the lane's own machine-readable
output and the candidate tree in front of it.

Python 3 standard library only; ``python3 -I`` compatible.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from typing import Any

# ``-I`` keeps the script directory off sys.path.
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "compiled"))

from semver_check import PUBLIC_API_CRATES  # noqa: E402

REQUIRED_JOBS = [
    "plan",
    "affected",
    "fast",
    "fmt",
    "clippy",
    "wasm32-guest-check",
    "test-build",
    "test",
    "integration",
    "ts-unit",
    "cooldown",
    "deny",
    "loom-model",
    "source-integrity",
    "rust-guard-selftest",
    "rustdoc",
    "engine-features",
    "test-discovery",
    "node-binding",
    "semver",
    "ts-e2e",
    "node-e2e",
    "recursion-release",
    "matrix-self-check",
    "packaging",
]

# Checks a job reports by an output: its success alone does not show they ran.
REQUIRED_OUTPUTS = {"ts-e2e": ("offline_account_switch", "passed")}

# Jobs of the weekly and manual runs only: skipped by design on every other
# event, and never excused on these, not even by the matrix.
SCHEDULED_ONLY_JOBS = frozenset({"recursion-release"})
SCHEDULED_EVENTS = frozenset(("schedule", "workflow_dispatch"))

# Only these explicitly named jobs may be skipped for push-tree equality.
# Keep this aligned with workflow-level `if:` guards; source-integrity,
# affected, matrix-self-check, formatting and dependency gates always run.
TREE_SKIP_JOBS = frozenset(
    {
        "test-build",
        "test",
        "integration",
        "ts-unit",
        "loom-model",
        "test-discovery",
        "rust-guard-selftest",
        "node-binding",
        "ts-e2e",
        "node-e2e",
    }
)

MATRIX_FLAGS = frozenset(
    {"engine", "ts", "node", "live", "wasm32", "deny", "pipeline", "docs_only"}
)
CRATE_NAME = re.compile(r"^[A-Za-z0-9_-]+$")
VALID_RESULTS = frozenset(("success", "failure", "cancelled", "skipped"))
DRAFT_MESSAGE = "draft PR: full matrix not run, not merge-ready"

# Jobs omitted by tier or by design. Matrix-self-check and rust-guard
# safety jobs are deliberate exceptions and still run on every PR.
FULL_TIER_ONLY_JOBS = frozenset(
    {
        "fmt",
        "clippy",
        "wasm32-guest-check",
        "test-build",
        "test",
        "integration",
        "ts-unit",
        "cooldown",
        "deny",
        "loom-model",
        "rustdoc",
        "engine-features",
        "node-binding",
        "semver",
        "ts-e2e",
        "node-e2e",
        "packaging",
    }
)


def _valid_matrix(value: Any) -> tuple[dict[str, Any] | None, str | None]:
    """Validate the complete stage-1 matrix JSON contract; return error text."""
    if not isinstance(value, dict):
        return None, "matrix must be an object"
    expected_keys = {
        "version", "base", "head", "scope", "all_reasons", "crates", "flags", "args"
    }
    if set(value) != expected_keys:
        return None, "matrix keys must be exactly %s" % ", ".join(sorted(expected_keys))
    if type(value.get("version")) is not int or value["version"] != 1:
        return None, "matrix version must be integer 1"
    if not isinstance(value.get("base"), str) or not isinstance(value.get("head"), str):
        return None, "matrix base and head must be strings"
    scope = value.get("scope")
    if not isinstance(scope, str) or scope not in {"none", "bounded", "all"}:
        return None, "matrix scope must be none, bounded, or all"
    all_reasons = value.get("all_reasons")
    if not isinstance(all_reasons, list) or any(not isinstance(reason, str) for reason in all_reasons):
        return None, "matrix all_reasons must be a list of strings"
    args = value.get("args")
    if not isinstance(args, str):
        return None, "matrix args must be a string"

    flags = value.get("flags")
    if not isinstance(flags, dict) or set(flags) != MATRIX_FLAGS:
        return None, "matrix flags must contain exactly %s" % ", ".join(sorted(MATRIX_FLAGS))
    if any(type(flags[name]) is not bool for name in MATRIX_FLAGS):
        return None, "matrix flags must all be booleans"

    crates = value.get("crates")
    if not isinstance(crates, list):
        return None, "matrix crates must be a list"
    seen: set[str] = set()
    for index, row in enumerate(crates):
        prefix = "matrix crates[%d]" % index
        if not isinstance(row, dict):
            return None, "%s must be an object" % prefix
        if set(row) != {"name", "lib", "integration", "check_only", "reasons"}:
            return None, "%s has invalid fields" % prefix
        name = row.get("name")
        if not isinstance(name, str) or not CRATE_NAME.fullmatch(name):
            return None, "%s name must match [A-Za-z0-9_-]+" % prefix
        if name in seen:
            return None, "%s duplicate crate name %r" % (prefix, name)
        seen.add(name)
        if type(row["lib"]) is not bool or type(row["check_only"]) is not bool:
            return None, "%s lib and check_only must be booleans" % prefix
        integration = row.get("integration")
        if integration != "all" and not isinstance(integration, list):
            return None, "%s integration must be 'all' or a list" % prefix
        if isinstance(integration, list) and any(
            not isinstance(binary, str) or not CRATE_NAME.fullmatch(binary)
            for binary in integration
        ):
            return None, "%s integration names must match [A-Za-z0-9_-]+" % prefix
        if isinstance(integration, list) and len(set(integration)) != len(integration):
            return None, "%s integration names must be unique" % prefix
        reasons = row.get("reasons")
        if not isinstance(reasons, list) or not reasons or any(
            not isinstance(reason, str) or not reason.strip() for reason in reasons
        ):
            return None, "%s reasons must be a non-empty list of strings" % prefix
        if row["check_only"] and (row["lib"] or integration == "all" or bool(integration)):
            return None, "%s check_only row cannot select tests" % prefix
        if not row["lib"] and not row["check_only"] and integration != "all" and not integration:
            return None, "%s has no selected checks or tests" % prefix

    tokens = args.split()
    if tokens == ["--workspace"]:
        if scope != "all":
            return None, "matrix --workspace args require scope all"
    else:
        if len(tokens) % 2 or any(tokens[index] != "-p" for index in range(0, len(tokens), 2)):
            return None, "matrix args must be -p package pairs"
        names = tokens[1::2]
        if any(not CRATE_NAME.fullmatch(name) for name in names):
            return None, "matrix args contain an invalid package name"
        if len(set(names)) != len(names) or set(names) != seen:
            return None, "matrix args do not match validated crate rows"
    if scope == "none" and crates:
        return None, "matrix scope none cannot contain crate rows"
    return value, None


def _affected_outputs(needs: dict[str, Any]) -> dict[str, Any] | None:
    info = needs.get("affected")
    if not isinstance(info, dict) or info.get("result") != "success":
        return None
    outputs = info.get("outputs")
    return outputs if isinstance(outputs, dict) else None


def _matrix_from_needs(needs: dict[str, Any]) -> tuple[dict[str, Any] | None, str | None]:
    outputs = _affected_outputs(needs)
    if outputs is None:
        return None, "affected job did not succeed with outputs"
    encoded = outputs.get("matrix")
    if not isinstance(encoded, str) or not encoded:
        return None, "affected outputs.matrix is missing"
    try:
        value = json.loads(encoded)
    except (TypeError, ValueError, json.JSONDecodeError) as exc:
        return None, "affected outputs.matrix is invalid JSON: %s" % exc
    matrix, error = _valid_matrix(value)
    if error:
        return None, "affected outputs.matrix is invalid: %s" % error
    return matrix, None


# Crates besides the engine whose loom models the loom-model job runs.
LOOM_CRATES = {"shamir-index-core", "shamir-metrics", "shamir-server-security", "shamir-tx"}


def _matrix_skip_reason(job: str, matrix: dict[str, Any]) -> str | None:
    """Return why a valid matrix proves this job has no selected work."""
    flags = matrix["flags"]
    crates = matrix["crates"]
    if flags["pipeline"]:
        return None
    if job == "clippy":
        return "matrix selected no crate rows" if not crates else None
    if job == "semver" and not any(row["name"] in PUBLIC_API_CRATES for row in crates):
        return "matrix selected no public API crate"
    has_lib = any(row["lib"] for row in crates)
    if job == "wasm32-guest-check" and not flags["wasm32"]:
        return "matrix wasm32 flag is false"
    if job == "test-build" and not has_lib:
        return "matrix selected no lib tests"
    if job == "test" and not has_lib and not flags["engine"]:
        return "matrix selected no lib tests or engine doctests"
    if job == "integration" and not any(
        row["integration"] == "all" or bool(row["integration"]) for row in crates
    ):
        return "matrix selected no integration binaries"
    if job in {"rustdoc", "engine-features"} and not flags["engine"]:
        return "matrix engine flag is false"
    if job == "loom-model" and not flags["engine"] and not any(
        row["name"] in LOOM_CRATES for row in crates
    ):
        return "matrix engine flag is false"
    if job == "ts-unit" and not flags["ts"]:
        return "matrix ts flag is false"
    if job == "node-binding" and not flags["node"]:
        return "matrix node flag is false"
    if job in {"ts-e2e", "node-e2e"} and not flags["live"]:
        return "matrix live flag is false"
    if job == "deny" and not flags["deny"]:
        return "matrix deny flag is false"
    return None


def evaluate(
    needs: dict[str, Any],
    *,
    event: str,
    draft: bool,
    notices: list[str] | None = None,
) -> list[str]:
    """Pure gate logic: return failure reasons (empty means merge-ready)."""
    reasons: list[str] = []
    is_draft_pr = event == "pull_request" and draft
    affected_outputs = _affected_outputs(needs)
    tree_green = (
        event == "push"
        and affected_outputs is not None
        and affected_outputs.get("tree_green") == "true"
    )
    matrix: dict[str, Any] | None = None
    matrix_error: str | None = None
    if isinstance(needs.get("affected"), dict) and needs["affected"].get("result") == "success":
        matrix, matrix_error = _matrix_from_needs(needs)
    if matrix_error:
        reasons.append("affected outputs.matrix invalid: %s" % matrix_error)
    if (
        event == "workflow_dispatch"
        and affected_outputs is not None
        and affected_outputs.get("manual_partial") == "true"
    ):
        reasons.append(
            "manual run with an explicit range or crates selection is not merge-ready "
            "(use scope=workspace or the default branch range)"
        )

    for job, info in needs.items():
        if job not in REQUIRED_JOBS:
            reasons.append("unknown job in needs: %s" % job)
            continue
        result = info.get("result") if isinstance(info, dict) else None
        if not isinstance(result, str) or result not in VALID_RESULTS:
            reasons.append(
                "job %s: invalid result %r (must be one of %s)"
                % (job, result, ", ".join(sorted(VALID_RESULTS)))
            )
        elif result in ("failure", "cancelled"):
            # Failed/cancelled jobs are never excused by tier, matrix, or tree.
            reasons.append("job %s: %s" % (job, result))
        elif result == "success" and job in REQUIRED_OUTPUTS:
            name, expected = REQUIRED_OUTPUTS[job]
            outputs = info.get("outputs")
            if not isinstance(outputs, dict) or outputs.get(name) != expected:
                reasons.append("job %s: %s did not run" % (job, name))
        elif result == "skipped":
            if job == "matrix-self-check" and event != "pull_request":
                if notices is not None:
                    notices.append(
                        "matrix-self-check skipped: event %s is not pull_request" % event
                    )
                continue

            if job in SCHEDULED_ONLY_JOBS:
                if event in SCHEDULED_EVENTS:
                    reasons.append("job %s unexpectedly skipped" % job)
                continue

            # The fast tier is explicitly not merge-ready. Only full-tier jobs
            # may be absent on an ordinary draft; affected and safety jobs run.
            if is_draft_pr and job in FULL_TIER_ONLY_JOBS:
                continue
            # `fast` is the only job omitted by design in the full tier.
            if not is_draft_pr and job == "fast":
                continue

            # Selected by changed paths, on pull requests only.
            if job == "packaging" and (
                event != "pull_request"
                or (affected_outputs or {}).get("package") == "false"
            ):
                if notices is not None:
                    notices.append("job packaging not selected")
                continue

            if tree_green and job in TREE_SKIP_JOBS:
                if notices is not None:
                    notices.append(
                        "tree skip: job %s (affected.outputs.tree_green=true on push)" % job
                    )
                continue

            # A matrix skip needs the successful affected result and its full,
            # validated JSON contract. Do not consult output reasons as proof.
            if job in REQUIRED_JOBS and job not in {
                "plan",
                "affected",
                "fast",
                "fmt",
                "cooldown",
                "source-integrity",
                "matrix-self-check",
            }:
                if matrix is None and matrix_error is None:
                    matrix, matrix_error = _matrix_from_needs(needs)
                if matrix is not None:
                    reason = _matrix_skip_reason(job, matrix)
                    if reason is not None:
                        if notices is not None:
                            notices.append("matrix skip: job %s (%s)" % (job, reason))
                        continue
            reasons.append("job %s unexpectedly skipped" % job)

    for job in REQUIRED_JOBS:
        if job not in needs:
            reasons.append("missing required job: %s" % job)

    if is_draft_pr:
        reasons.append(DRAFT_MESSAGE)
    return reasons


LIVE_COUNT_KINDS = ("node-runner-log", "vitest-json")
SKIPPED_STATUSES = frozenset({"skipped", "pending", "todo", "disabled"})
SHA1_RE = re.compile(r"[0-9a-f]{40}")
SHA256_RE = re.compile(r"[0-9a-f]{64}")
NODE_SUMMARY_LINES = {
    "passed": re.compile(r"^\s*passed:\s*(\d+)\s*$"),
    "failed": re.compile(r"^\s*failed:\s*(\d+)\s*$"),
    "skipped": re.compile(r"^\s*skipped:\s*(\d+)\s*$"),
}
# The Node runner prints one bullet per registered skip. The bullet glyph
# itself is matched as "any non-space rune" so a console encoding that mangles
# it cannot hide a skipped test from this gate.
NODE_SKIP_LINE = re.compile(r"^\s*\S\s+(?P<name>.+?)\s+skipped\s*$")


def parse_live_counts(text: str, kind: str) -> dict[str, Any]:
    """Extract executed/failed/skipped from one lane's machine-readable output.

    Raises ``ValueError`` on anything it cannot read exactly: a missing count,
    a repeated summary line, or a skip count that disagrees with the named
    skips. The caller turns that into a closed-gate failure.
    """
    if kind == "vitest-json":
        try:
            report = json.loads(text)
        except ValueError as exc:
            raise ValueError("vitest json report is not valid JSON (%s)" % exc) from exc
        if not isinstance(report, dict):
            raise ValueError("vitest json report must be an object")
        numbers: dict[str, int] = {}
        for key in ("numTotalTests", "numPendingTests", "numFailedTests"):
            value = report.get(key)
            if type(value) is not int or value < 0:
                raise ValueError("vitest json report lacks a non-negative integer %s" % key)
            numbers[key] = value
        skipped: list[str] = []
        for suite in report.get("testResults") or ():
            for case in (suite or {}).get("assertionResults") or ():
                if case.get("status") in SKIPPED_STATUSES:
                    skipped.append(str(case.get("fullName") or case.get("title") or "<unnamed>"))
        return {"executed": numbers["numTotalTests"] - numbers["numPendingTests"],
                "failed": numbers["numFailedTests"], "skipped": skipped}
    if kind == "node-runner-log":
        counts: dict[str, int] = {}
        skipped = []
        for line in text.splitlines():
            for key, pattern in NODE_SUMMARY_LINES.items():
                match = pattern.match(line)
                if match:
                    if key in counts:
                        raise ValueError("node e2e log repeats the %s summary line" % key)
                    counts[key] = int(match.group(1))
                    break
            else:
                skip = NODE_SKIP_LINE.match(line)
                if skip:
                    skipped.append(skip.group("name"))
        missing = sorted(set(NODE_SUMMARY_LINES) - set(counts))
        if missing:
            raise ValueError("node e2e log has no %s summary line" % ", ".join(missing))
        if counts["skipped"] != len(skipped):
            raise ValueError("node e2e log reports %d skipped test(s) but names %d"
                             % (counts["skipped"], len(skipped)))
        return {"executed": counts["passed"] + counts["failed"],
                "failed": counts["failed"], "skipped": skipped}
    raise ValueError("unknown live count kind %r (expected one of %s)"
                     % (kind, ", ".join(LIVE_COUNT_KINDS)))


def evaluate_live_evidence(
    *,
    expected_sha: str,
    actual_sha: str,
    server_binary: str,
    server_sha256: str,
    server_binary_present: bool,
    fixtures: list[tuple[str, bool]],
    counts: dict[str, Any] | None,
    counts_error: str | None = None,
    allowed_skips: list[str] | tuple[str, ...] = (),
    notices: list[str] | None = None,
) -> list[str]:
    """Pure live-lane contract: return failure reasons (empty means proven)."""
    reasons: list[str] = []
    if not SHA1_RE.fullmatch(expected_sha or ""):
        reasons.append("expected candidate SHA is missing or not a lowercase 40-hex commit id: %r"
                       % (expected_sha,))
    elif not SHA1_RE.fullmatch(actual_sha or ""):
        reasons.append("checked-out SHA is missing or not a lowercase 40-hex commit id: %r"
                       % (actual_sha,))
    elif actual_sha != expected_sha:
        reasons.append("checked-out commit %s is not the candidate %s" % (actual_sha, expected_sha))

    if not server_binary:
        reasons.append("no server binary path declared")
    elif not server_binary_present:
        reasons.append("server binary %s is missing" % server_binary)
    if not SHA256_RE.fullmatch(server_sha256 or ""):
        reasons.append("server binary digest is not a lowercase 64-hex sha256: %r"
                       % (server_sha256,))

    if not fixtures:
        reasons.append("no required fixture declared")
    for path, present in fixtures:
        if not path:
            reasons.append("declared required fixture path is empty")
        elif not present:
            reasons.append("required fixture %s is missing" % path)

    if counts is None:
        reasons.append(counts_error or "no test counts reported")
        return reasons
    if counts["executed"] < 1:
        reasons.append("no tests executed (0 reported): the lane would pass vacuously")
    if counts["failed"]:
        reasons.append("%d test(s) failed" % counts["failed"])
    allowed = list(allowed_skips)
    for name in counts["skipped"]:
        if name not in allowed:
            reasons.append("required test reported skipped: %s" % name)
    for name in allowed:
        if name not in counts["skipped"] and notices is not None:
            notices.append("declared skip allowance %r no longer skips; retire it" % name)
    return reasons


def _present(path: str, root: str) -> bool:
    return bool(path) and os.path.isfile(path if os.path.isabs(path) else os.path.join(root, path))


def _live_evidence(args: argparse.Namespace) -> int:
    counts: dict[str, Any] | None = None
    counts_error: str | None = None
    if not args.counts or not args.counts_kind:
        counts_error = "no --counts/--counts-kind given for the live lane"
    else:
        try:
            with open(args.counts, encoding="utf-8", errors="replace") as stream:
                counts = parse_live_counts(stream.read(), args.counts_kind)
        except (OSError, ValueError) as exc:
            counts = None
            counts_error = "live test counts unreadable: %s" % exc
    fixtures = [(path, _present(path, args.root)) for path in args.fixture]
    notices: list[str] = []
    reasons = evaluate_live_evidence(
        expected_sha=args.expected_sha or "",
        actual_sha=args.actual_sha or "",
        server_binary=args.server_binary or "",
        server_sha256=args.server_sha256 or "",
        server_binary_present=_present(args.server_binary or "", args.root),
        fixtures=fixtures,
        counts=counts,
        counts_error=counts_error,
        allowed_skips=args.allow_skip,
        notices=notices,
    )
    for notice in notices:
        print("::notice::%s" % notice)
    if reasons:
        for reason in reasons:
            print("live evidence FAILED: %s" % reason, file=sys.stderr)
        return 1
    print("live evidence PASSED: candidate %s, %d test(s) executed, %d fixture(s) present"
          % (args.actual_sha, counts["executed"], len(fixtures)))
    return 0


def main(argv: list[str] | None = None, *, needs_text: str | None = None) -> int:
    """Entry point; ``needs_text`` injects stdin for unit tests."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--event",
        choices=["pull_request", "push", "workflow_dispatch", "schedule"],
        help="github.event_name (with --draft; default mode)",
    )
    parser.add_argument(
        "--draft",
        choices=["true", "false"],
        help="whether the fast draft tier was selected (with --event; default mode)",
    )
    parser.add_argument(
        "--live-evidence",
        action="store_true",
        help="validate one live lane's evidence instead of a needs map",
    )
    parser.add_argument("--expected-sha", help="candidate commit the lane must have checked out")
    parser.add_argument("--actual-sha", help="commit the lane actually checked out")
    parser.add_argument("--server-binary", help="server binary the lane drove")
    parser.add_argument("--server-sha256", help="sha256 recorded for that exact binary")
    parser.add_argument("--fixture", action="append", default=[], help="required fixture path (repeatable)")
    parser.add_argument("--allow-skip", action="append", default=[],
                        help="exact name of a test allowed to report skipped (repeatable)")
    parser.add_argument("--counts", help="file holding the lane's machine-readable test output")
    parser.add_argument("--counts-kind", choices=list(LIVE_COUNT_KINDS))
    parser.add_argument("--root", default=".", help="directory relative fixture/binary paths resolve against")
    args = parser.parse_args(argv)

    if args.live_evidence:
        return _live_evidence(args)
    if not args.event or not args.draft:
        print("merge_gate_check.py: --event and --draft are required unless --live-evidence is set",
              file=sys.stderr)
        return 1

    try:
        if needs_text is None:
            needs_text = sys.stdin.read()
        needs = json.loads(needs_text)
        if not isinstance(needs, dict):
            raise ValueError("needs JSON must be an object")
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print("merge_gate_check.py: unreadable needs JSON: %s" % exc, file=sys.stderr)
        return 1

    notices: list[str] = []
    reasons = evaluate(
        needs,
        event=args.event,
        draft=args.draft == "true",
        notices=notices,
    )
    for notice in notices:
        print("::notice::%s" % notice)
    if reasons:
        for reason in reasons:
            print("merge gate FAILED: %s" % reason, file=sys.stderr)
        return 1
    print("merge gate PASSED: all %d required jobs green" % len(REQUIRED_JOBS))
    return 0


if __name__ == "__main__":
    sys.exit(main())
