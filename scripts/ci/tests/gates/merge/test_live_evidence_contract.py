"""Live-lane evidence contract: a job that ran is not a live cell that passed."""

import json
import os
import sys
import tempfile
import unittest
from typing import Any

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "gates"))

import merge_gate_check as mgc  # noqa: E402

CANDIDATE = "0123456789abcdef0123456789abcdef01234567"
OTHER = "89abcdef0123456789abcdef0123456789abcdef"
BINARY_SHA = "5c2f1b" * 10 + "abcd"

VITEST_OK: dict[str, Any] = {
    "numTotalTests": 3,
    "numPassedTests": 3,
    "numFailedTests": 0,
    "numPendingTests": 0,
    "success": True,
    "testResults": [
        {
            "name": "src/__tests__/data/e2e-data.test.ts",
            "assertionResults": [
                {"fullName": "e2e data > inserts a row", "status": "passed"},
                {"fullName": "e2e data > reads it back", "status": "passed"},
            ],
        }
    ],
}

NODE_LOG = """────────────────────────────────────────────────────────────
tests/16-replication.test.js
────────────────────────────────────────────────────────────
  ✓ id 8 status rows match the named control (41ms)
  ◌ numeric connection: replication_status returns the same rows as the named reply skipped

────────────────────────────────────────────────────────────
Summary
────────────────────────────────────────────────────────────
  files:  1
  passed: 1
  failed: 0
  skipped: 1
"""

ALLOWED_SKIP = "numeric connection: replication_status returns the same rows as the named reply"


def live_evidence(**overrides):
    """Contract arguments of a fully proven lane; override one field to break it."""
    arguments = {
        "expected_sha": CANDIDATE,
        "actual_sha": CANDIDATE,
        "server_binary": "target/release/shamir-server",
        "server_sha256": BINARY_SHA,
        "server_binary_present": True,
        "fixtures": [("docs/wire.json", True)],
        "counts": {"executed": 2, "failed": 0, "skipped": []},
    }
    arguments.update(overrides)
    return mgc.evaluate_live_evidence(**arguments)


class LiveCountsTest(unittest.TestCase):
    def test_vitest_report_counts_executed_and_names_every_skip(self):
        counts = mgc.parse_live_counts(json.dumps(VITEST_OK), "vitest-json")
        self.assertEqual(counts, {"executed": 3, "failed": 0, "skipped": []})

        skipped = json.loads(json.dumps(VITEST_OK))
        skipped["numTotalTests"] = 4
        skipped["numPendingTests"] = 2
        skipped["testResults"][0]["assertionResults"].append(
            {"fullName": "e2e data > resumes", "status": "skipped"})
        skipped["testResults"][0]["assertionResults"].append(
            {"fullName": "e2e data > replays", "status": "pending"})
        parsed = mgc.parse_live_counts(json.dumps(skipped), "vitest-json")
        self.assertEqual(parsed["executed"], 2)
        self.assertEqual(parsed["skipped"], ["e2e data > resumes", "e2e data > replays"])

    def test_node_runner_log_counts_and_names_skips(self):
        counts = mgc.parse_live_counts(NODE_LOG, "node-runner-log")
        self.assertEqual(counts, {"executed": 1, "failed": 0, "skipped": [ALLOWED_SKIP]})
        mangled = NODE_LOG.replace("◌", "\ufffd")
        self.assertEqual(mgc.parse_live_counts(mangled, "node-runner-log")["skipped"], [ALLOWED_SKIP])

    def test_unreadable_counts_fail_closed(self):
        cases = {
            "vitest-json": ["{not json", json.dumps([1, 2]),
                            json.dumps({"numTotalTests": 1}),
                            json.dumps({"numTotalTests": "3", "numPendingTests": 0, "numFailedTests": 0}),
                            json.dumps({"numTotalTests": 3, "numPendingTests": -1, "numFailedTests": 0})],
            "node-runner-log": ["", "Summary\n  passed: 1\n  failed: 0\n",
                                NODE_LOG.replace("  passed: 1\n", ""),
                                NODE_LOG + "  passed: 2\n",
                                NODE_LOG.replace("  skipped: 1", "  skipped: 2")],
        }
        for kind, texts in cases.items():
            for text in texts:
                with self.subTest(kind=kind, text=text[:40]), self.assertRaises(ValueError):
                    mgc.parse_live_counts(text, kind)
        with self.assertRaises(ValueError):
            mgc.parse_live_counts(NODE_LOG, "unknown-kind")


class LiveEvidenceContractTest(unittest.TestCase):
    def test_fully_proven_lane_has_no_failure_reasons(self):
        self.assertEqual(live_evidence(), [])

    def test_wrong_or_missing_candidate_sha_fails(self):
        self.assertEqual(live_evidence(expected_sha="", actual_sha=CANDIDATE),
                         ["expected candidate SHA is missing or not a lowercase 40-hex commit id: ''"])
        self.assertEqual(live_evidence(expected_sha=CANDIDATE.upper()),
                         ["expected candidate SHA is missing or not a lowercase 40-hex commit id: %r"
                          % CANDIDATE.upper()])
        self.assertEqual(live_evidence(actual_sha=OTHER),
                         ["checked-out commit %s is not the candidate %s" % (OTHER, CANDIDATE)])
        self.assertEqual(live_evidence(actual_sha=""),
                         ["checked-out SHA is missing or not a lowercase 40-hex commit id: ''"])

    def test_missing_or_unhashed_server_binary_fails(self):
        self.assertEqual(live_evidence(server_binary=""),
                         ["no server binary path declared"])
        self.assertEqual(live_evidence(server_binary_present=False),
                         ["server binary target/release/shamir-server is missing"])
        self.assertEqual(live_evidence(server_sha256=""),
                         ["server binary digest is not a lowercase 64-hex sha256: ''"])

    def test_missing_fixture_and_undeclared_fixture_list_fail(self):
        self.assertEqual(live_evidence(fixtures=[]), ["no required fixture declared"])
        self.assertEqual(live_evidence(fixtures=[("docs/wire.json", False)]),
                         ["required fixture docs/wire.json is missing"])
        self.assertEqual(live_evidence(fixtures=[("", True)]),
                         ["declared required fixture path is empty"])

    def test_zero_tests_failed_tests_and_undeclared_skips_fail(self):
        self.assertEqual(live_evidence(counts={"executed": 0, "failed": 0, "skipped": []}),
                         ["no tests executed (0 reported): the lane would pass vacuously"])
        self.assertEqual(live_evidence(counts={"executed": 2, "failed": 2, "skipped": []}),
                         ["2 test(s) failed"])
        self.assertEqual(live_evidence(counts={"executed": 2, "failed": 0, "skipped": ["e2e data > ping"]}),
                         ["required test reported skipped: e2e data > ping"])

    def test_unreadable_counts_are_reported_as_the_only_reason(self):
        self.assertEqual(live_evidence(counts=None, counts_error="live test counts unreadable: boom"),
                         ["live test counts unreadable: boom"])
        self.assertEqual(live_evidence(counts=None), ["no test counts reported"])

    def test_declared_skip_allowance_passes_and_a_stale_one_is_only_a_notice(self):
        declared = {"executed": 2, "failed": 0, "skipped": [ALLOWED_SKIP]}
        self.assertEqual(live_evidence(counts=declared, allowed_skips=[ALLOWED_SKIP]), [])
        notices: list[str] = []
        self.assertEqual(live_evidence(counts={"executed": 2, "failed": 0, "skipped": []},
                                       allowed_skips=[ALLOWED_SKIP], notices=notices), [])
        self.assertEqual(notices, ["declared skip allowance %r no longer skips; retire it" % ALLOWED_SKIP])


class LiveEvidenceCliTest(unittest.TestCase):
    def write(self, root: str, name: str, text: str) -> str:
        path = os.path.join(root, name)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(text)
        return path

    def cli(self, root: str, counts: str, sha: str = CANDIDATE) -> int:
        return mgc.main([
            "--live-evidence",
            "--expected-sha", CANDIDATE,
            "--actual-sha", sha,
            "--server-binary", "shamir-server",
            "--server-sha256", BINARY_SHA,
            "--fixture", "numeric_vectors.json",
            "--counts", counts,
            "--counts-kind", "vitest-json",
            "--root", root,
        ])

    def test_cli_passes_a_proven_lane(self):
        with tempfile.TemporaryDirectory() as root:
            self.write(root, "numeric_vectors.json", "{}\n")
            self.write(root, "shamir-server", "")
            counts = self.write(root, "counts.json", json.dumps(VITEST_OK))
            self.assertEqual(self.cli(root, counts), 0)

    def test_cli_fails_closed_on_a_wrong_candidate_sha(self):
        with tempfile.TemporaryDirectory() as root:
            self.write(root, "numeric_vectors.json", "{}\n")
            self.write(root, "shamir-server", "")
            counts = self.write(root, "counts.json", json.dumps(VITEST_OK))
            self.assertEqual(self.cli(root, counts, sha=OTHER), 1)

    def test_cli_fails_closed_when_the_counts_file_is_absent(self):
        with tempfile.TemporaryDirectory() as root:
            self.write(root, "numeric_vectors.json", "{}\n")
            self.write(root, "shamir-server", "")
            self.assertEqual(self.cli(root, os.path.join(root, "missing.json")), 1)

    def test_cli_fails_closed_when_the_fixture_is_absent(self):
        with tempfile.TemporaryDirectory() as root:
            self.write(root, "shamir-server", "")
            counts = self.write(root, "counts.json", json.dumps(VITEST_OK))
            self.assertEqual(self.cli(root, counts), 1)

    def test_default_mode_still_requires_event_and_draft(self):
        self.assertEqual(mgc.main([]), 1)


if __name__ == "__main__":
    unittest.main()
