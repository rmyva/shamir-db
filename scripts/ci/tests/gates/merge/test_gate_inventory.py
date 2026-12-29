"""Inventory checks for the CI merge gate and its narrowly allowed tree skips."""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(HERE)))))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(HERE))), "gates"))

import merge_gate_check as mgc  # noqa: E402

CI = os.path.join(ROOT, ".github", "workflows", "ci.yml")
RELEASE = os.path.join(ROOT, ".github", "workflows", "release.yml")
NIGHTLY = os.path.join(ROOT, ".github", "workflows", "ts-e2e-nightly.yml")
MACOS = os.path.join(ROOT, ".github", "workflows", "macos.yml")
PERF_GATE = os.path.join(ROOT, ".github", "workflows", "perf-gate.yml")
SUPPLY_CHAIN = os.path.join(ROOT, ".github", "workflows", "supply-chain.yml")
RUNBOOK = os.path.join(ROOT, "docs", "guide-docs", "CI_PERF_GATE_RUNBOOK.md")
OUTSIDE_THE_AGGREGATE = {"engine-features-fast", "merge-gate"}
LIVE_EVIDENCE_JOBS = ("ts-e2e", "node-e2e")
# The one definition of each lane, shared by the gate, nightly and release.
LIVE_ACTIONS = {"ts-e2e": "live-ts", "node-e2e": "live-node"}
LIVE_EVIDENCE_CONSUMERS = ("build", "sbom", "sign", "github-release")
EXPECTED_TREE_SKIP_JOBS = frozenset(
    {
        "test-build",
        "test",
        "integration",
        "ts-unit",
        "loom-model",
        "node-binding",
        "test-discovery",
        "rust-guard-selftest",
        "ts-e2e",
        "node-e2e",
    }
)


def read_ci():
    with open(CI, encoding="utf-8") as handle:
        return handle.read()


def read_workflow(path):
    with open(path, encoding="utf-8") as handle:
        return handle.read()


def read_action(job):
    return read_workflow(os.path.join(ROOT, ".github", "actions", LIVE_ACTIONS[job], "action.yml"))


def job_keys(text):
    jobs = text[text.index("\njobs:\n") :]
    return re.findall(r"^  ([A-Za-z0-9_-]+):\s*$", jobs, re.M)


def job_block(text, name):
    marker = "\n  %s:\n" % name
    start = text.index(marker) + len(marker)
    match = re.search(r"^  [A-Za-z0-9_-]+:\s*$", text[start:], re.M)
    end = start + match.start() if match else len(text)
    return text[start:end]


def merge_gate_needs(text):
    block = job_block(text, "merge-gate")
    match = re.search(r"^    needs: \[([^\]]*)\]\s*$", block, re.M)
    if not match:
        raise AssertionError("merge-gate has no inline `needs: [...]` list")
    return [item.strip() for item in match.group(1).split(",") if item.strip()]


def job_needs(text, name):
    block = job_block(text, name)
    inline = re.search(r"(?m)^    needs: \[([^\]]*)\]\s*$", block)
    if inline:
        return [item.strip() for item in inline.group(1).split(",") if item.strip()]
    wrapped = re.search(r"(?m)^    needs:\s*\n\s+\[([^\]]*)\]\s*$", block)
    if not wrapped:
        raise AssertionError("%s has no inline or wrapped `needs:` list" % name)
    return [item.strip() for item in wrapped.group(1).split(",") if item.strip()]


class GateInventoryTests(unittest.TestCase):
    def test_merge_gate_needs_equals_required_jobs(self):
        self.assertEqual(sorted(merge_gate_needs(read_ci())), sorted(mgc.REQUIRED_JOBS))

    def test_every_other_job_is_in_the_aggregate(self):
        text = read_ci()
        needed = set(merge_gate_needs(text))
        missing = [job for job in job_keys(text) if job not in needed and job not in OUTSIDE_THE_AGGREGATE]
        self.assertEqual(missing, [], "gating jobs missing from merge-gate.needs")

    def test_exactly_one_job_carries_the_required_check_name(self):
        names = re.findall(r"^    name: merge gate \(required\)\s*$", read_ci(), re.M)
        self.assertEqual(len(names), 1)

    def test_aggregate_has_no_unknown_dependency(self):
        keys = set(job_keys(read_ci()))
        unknown = [job for job in merge_gate_needs(read_ci()) if job not in keys]
        self.assertEqual(unknown, [])

    def test_affected_always_runs_and_publishes_matrix(self):
        text = read_ci()
        block = job_block(text, "affected")
        self.assertNotRegex(block, r"(?m)^    if:")
        self.assertIn("matrix:", block)
        self.assertIn("affected", merge_gate_needs(text))

    def test_matrix_self_check_is_required_and_pull_request_only(self):
        text = read_ci()
        block = job_block(text, "matrix-self-check")
        self.assertRegex(block, r"(?m)^    if:.*github\.event_name\s*==\s*'pull_request'")
        self.assertIn("test_matrix.py", block)
        self.assertIn("matrix-self-check", merge_gate_needs(text))

    def test_semver_job_is_selected_full_tier_and_pins_the_tool(self):
        text = read_ci()
        block = job_block(text, "semver")
        self.assertIn(
            "if: needs.plan.outputs.full == 'true' && needs.affected.outputs.run_semver == 'true'\n",
            block)
        self.assertEqual(job_needs(text, "semver"), ["plan", "affected"])
        self.assertIn("tool: cargo-semver-checks@0.51.0\n", block)
        self.assertIn("fetch-depth: 0", block)
        self.assertIn("scripts/ci/gates/compiled/semver_check.py", block)
        self.assertNotIn("continue-on-error", block)
        self.assertIn("run_semver: ${{ steps.select.outputs.run_semver }}", job_block(text, "affected"))

    def test_perf_gate_registration_boundary_matches_runbook(self):
        workflow = without_comments(read_workflow(PERF_GATE))
        runbook = read_workflow(RUNBOOK)
        gate = job_block(workflow, "perf-gate")
        hosted = job_block(workflow, "scale-envelope")

        self.assertIn("runs-on: [self-hosted, shamir-bench]\n", gate)
        self.assertIn("runs-on: ubuntu-latest\n", hosted)
        self.assertNotRegex(hosted, r"(?m)^    if:.*refs/heads/master")
        self.assertIn("inputs.job == 'scale-envelope'", hosted)
        self.assertRegex(runbook, r"Do not install it as a\s+persistent service")
        self.assertIn("Require approval for all external", runbook)
        self.assertIn("organization runner group restricted to selected", runbook)
        self.assertIn("perf-gate.yml` and `hot-path-ab.yml` at `refs/heads/master`", runbook)
        self.assertIn("A repository-level runner cannot refuse other workflows.", runbook)
        for shell in ("sh", "cmd"):
            self.assertRegex(
                runbook,
                rf"(?m)^\./config\.{shell} --url https://github\.com/<org> "
                r"--runnergroup <GROUP> --ephemeral(?:\s|$)")

    def test_hosted_scale_and_bench_ab_selftest_remain_discoverable_in_ci(self):
        workflow = without_comments(read_workflow(PERF_GATE))
        hosted = job_block(workflow, "scale-envelope")
        ci = without_comments(read_ci())

        self.assertIn("runs-on: ubuntu-latest\n", hosted)
        self.assertIn("cargo bench -p shamir-engine --bench scale_envelope", hosted)
        self.assertIn("python3 -I -m unittest discover -s scripts/bench -p 'test_bench_ab.py'", ci)

    def test_deployment_defaults_use_an_unprivileged_identity(self):
        dockerfile = read_workflow(os.path.join(ROOT, "deploy", "Dockerfile"))
        unit = read_workflow(os.path.join(ROOT, "deploy", "shamir-db.service"))

        self.assertRegex(dockerfile, r"(?m)^RUN useradd .*\-\-uid 10001 ")
        self.assertRegex(dockerfile, r"(?m)^USER shamir$")

        for line in (
            "User=shamir",
            "CapabilityBoundingSet=",
            "ProtectProc=invisible",
            "ProtectKernelLogs=yes",
            "ProtectClock=yes",
            "ProtectHostname=yes",
            "RestrictSUIDSGID=yes",
        ):
            self.assertIn(line + "\n", unit)

    def test_release_test_matrices_are_serialized_by_needs_and_require_wasm(self):
        text = without_comments(read_workflow(RELEASE))
        test = job_block(text, "test")
        integration = job_block(text, "integration")
        self.assertIn("os: [ubuntu-latest, windows-latest, macos-latest]\n", test)
        self.assertIn("os: [ubuntu-latest, windows-latest, macos-latest]\n", integration)
        self.assertEqual(job_needs(text, "test"), ["clippy"])
        self.assertEqual(job_needs(text, "integration"), ["test"])
        for block in (test, integration):
            self.assertNotIn("max-parallel:", block)
            self.assertIn("targets: wasm32-unknown-unknown\n", block)
            self.assertIn("SHAMIR_REQUIRE_WASM_TOOLCHAIN: '1'\n", block)

    def test_release_recursion_runs_outside_pull_requests(self):
        block = job_block(read_ci(), "recursion-release")
        self.assertIn(
            "if: github.event_name == 'schedule' || github.event_name == 'workflow_dispatch'\n",
            block)
        self.assertIn("os: [ubuntu-latest, windows-latest]\n", block)
        self.assertIn("--release", block)
        self.assertIn("--no-tests=fail", block)
        self.assertNotIn("continue-on-error", block)
        self.assertEqual(mgc.SCHEDULED_ONLY_JOBS, {"recursion-release"})

    def test_tree_skip_inventory_is_exact(self):
        self.assertEqual(mgc.TREE_SKIP_JOBS, EXPECTED_TREE_SKIP_JOBS)
        self.assertTrue(
            {
                "clippy",
                "rustdoc",
                "engine-features",
                "deny",
                "source-integrity",
                "affected",
                "cooldown",
                "matrix-self-check",
            }.isdisjoint(mgc.TREE_SKIP_JOBS)
        )
        self.assertNotIn("wasm32-guest-check", mgc.TREE_SKIP_JOBS)

    def test_workflow_tree_job_guards_are_only_on_tree_skip_jobs(self):
        text = read_ci()
        guard = re.compile(r"(?m)^    if:.*tree_green")
        guarded_jobs = {
            job for job in job_keys(text) if guard.search(job_block(text, job))
        }
        self.assertLessEqual(guarded_jobs, EXPECTED_TREE_SKIP_JOBS)
        self.assertNotIn("wasm32-guest-check", guarded_jobs)


class LiveEvidenceInventoryTests(unittest.TestCase):
    """Brief 478 lane A4: the live lanes and the release chain that requires them.

    A live cell that is never executed is not evidence, and a release job that
    does not depend on the live lane is not gated by it. These assertions pin
    the job set, the needs chains and the fail-closed contract text so a later
    edit cannot silently unhook either half.
    """

    def test_release_defines_both_live_lanes_and_every_consumer_needs_them(self):
        text = read_workflow(RELEASE)
        keys = set(job_keys(text))
        for job in LIVE_EVIDENCE_JOBS:
            self.assertIn(job, keys, "release.yml lost the %s live lane" % job)
        for consumer in LIVE_EVIDENCE_CONSUMERS:
            self.assertIn(consumer, keys)
            needs = job_needs(text, consumer)
            for job in LIVE_EVIDENCE_JOBS:
                self.assertIn(job, needs, "%s does not require %s" % (consumer, job))

    def test_release_signs_and_attaches_every_client_package(self):
        text = read_workflow(RELEASE)
        sign = job_block(text, "sign")
        self.assertIn("pattern: client-*", sign)
        self.assertIn("for f in *.tar.gz *.tgz *.zip; do", sign)
        release = job_block(text, "github-release")
        self.assertIn("fail_on_unmatched_files: true", release)
        for attachment in (
            "shamir-client-bundle-*.tar.gz",
            "shamir-client-ts-*.tgz",
            "shamir-client-node-x86_64-pc-windows-msvc-*.tgz",
        ):
            for suffix in ("", ".sha256", ".bundle", ".release-meta"):
                self.assertRegex(
                    release,
                    r"(?m)^            artifacts/\*\*/%s%s$"
                    % (re.escape(attachment), re.escape(suffix)),
                )
        for archive in ("shamir-server-*.tar.gz", "shamir-server-*.zip"):
            for suffix in ("", ".sha256", ".bundle"):
                self.assertRegex(
                    release,
                    r"(?m)^            artifacts/\*\*/%s%s$"
                    % (re.escape(archive), re.escape(suffix)),
                )
        self.assertRegex(release, r"(?m)^            artifacts/\*\*/\*\.cdx\.json$")

        verification = release.index("name: Validate release archives and verify signatures")
        notes = release.index("name: Extract release notes from CHANGELOG")
        publish = release.index("uses: softprops/action-gh-release@")
        self.assertLess(verification, notes)
        self.assertLess(notes, publish)
        verify_step = release[verification:notes]
        self.assertIn("release_publication_check.py", verify_step)
        notes_step = release[notes:publish]
        self.assertIn("(${blob}/deploy/VERIFY.md)", notes_step)
        for package in (
            "shamir-client-bundle-", "shamir-client-ts-",
            "shamir-client-node-x86_64-pc-windows-msvc-",
        ):
            self.assertRegex(release, r"(?m)^            artifacts/\*\*/%s.*\.release-meta$" % re.escape(package))

    def test_live_lanes_fail_closed_on_their_own_evidence(self):
        for path in (RELEASE, NIGHTLY):
            text = read_workflow(path)
            for job, action in LIVE_ACTIONS.items():
                with self.subTest(workflow=os.path.basename(path), job=job):
                    self.assertIn("uses: ./.github/actions/%s\n" % action, job_block(text, job))
        for job in LIVE_EVIDENCE_JOBS:
            action = read_action(job)
            with self.subTest(job=job):
                self.assertIn("scripts/ci/gates/merge_gate_check.py --live-evidence", action)
                self.assertIn('--expected-sha "$GITHUB_SHA"', action)
                self.assertIn('--actual-sha "$(git rev-parse HEAD)"', action)
                self.assertIn('--server-binary "${SHAMIR_SERVER_BIN:-}"', action)
                self.assertIn('--server-sha256 "${SHAMIR_SERVER_SHA256:-}"', action)
                self.assertIn("--fixture crates/query/shamir-query-types", action)
                self.assertIn("--fixture crates/devtools/shamir-e2e/tests/matrix/legacy", action)
                self.assertRegex(action, r"(?m)^      if: always\(\)$")
                self.assertNotIn("continue-on-error", action)

    def test_the_ts_lane_runs_the_browser_suite_under_its_own_evidence(self):
        action = read_action("ts-e2e")
        self.assertIn("npm run test:browser", action)
        self.assertEqual(action.count("merge_gate_check.py --live-evidence"), 2)
        self.assertIn('--counts "$RUNNER_TEMP/ts-browser.json"', action)

    def test_gate_nightly_and_release_share_one_definition_per_lane(self):
        for path in (CI, RELEASE, NIGHTLY):
            text = read_workflow(path)
            for job, action in LIVE_ACTIONS.items():
                block = job_block(text, job)
                with self.subTest(workflow=os.path.basename(path), job=job):
                    self.assertIn("uses: actions/checkout@", block)
                    self.assertIn("uses: ./.github/actions/%s\n" % action, block)
                    self.assertNotRegex(block, r"(?m)^\s+(- )?run:",
                                        "a lane step outside the shared action is a second copy")

    def test_the_gate_runs_the_offline_account_switch_and_requires_its_output(self):
        block = job_block(read_ci(), "ts-e2e")
        self.assertIn(
            "offline_account_switch: ${{ steps.account.outputs.result }}\n", block)
        self.assertRegex(
            block,
            r"(?m)^      - uses: \./\.github/actions/live-ts\n(?:      #.*\n)*"
            r"      - id: account\n        uses: \./\.github/actions/offline-account-switch\n")
        self.assertIn("offline_account_switch", mgc.REQUIRED_OUTPUTS["ts-e2e"])
        folder = os.path.join(ROOT, ".github", "actions", "offline-account-switch")
        action = read_workflow(os.path.join(folder, "action.yml"))
        self.assertIn('"$GITHUB_ACTION_PATH/switch_check.py" "${SHAMIR_SERVER_BIN:?', action)
        self.assertIn("value: ${{ steps.switch.outputs.result }}", action)
        self.assertNotRegex(action, r"(?m)^\s+(if|continue-on-error):")
        script = read_workflow(os.path.join(folder, "switch_check.py"))
        self.assertEqual(script.count("result=passed\\n"), 1)

    def test_lanes_keep_their_two_platforms(self):
        for path in (CI, RELEASE, NIGHTLY):
            text = read_workflow(path)
            self.assertIn("runs-on: ubuntu-latest", job_block(text, "ts-e2e"))
            self.assertIn("runs-on: windows-latest", job_block(text, "node-e2e"))

    def test_no_live_lane_declares_a_skip_allowance(self):
        for job in LIVE_EVIDENCE_JOBS:
            with self.subTest(job=job):
                self.assertNotIn("--allow-skip", read_action(job),
                                 "every live lane must run every suite")

    def test_gate_lanes_are_selected_full_tier_and_only_they_drop_fat_lto(self):
        ci = read_workflow(CI)
        for job in LIVE_EVIDENCE_JOBS:
            block = job_block(ci, job)
            with self.subTest(job=job):
                self.assertIn(job, merge_gate_needs(ci))
                self.assertEqual(job_needs(ci, job), ["plan", "affected"])
                self.assertIn(
                    "if: needs.plan.outputs.full == 'true' && needs.affected.outputs.run_live == 'true' "
                    "&& needs.affected.outputs.tree_green != 'true'\n", block)
                self.assertNotIn("continue-on-error", block)
                self.assertIn('CARGO_PROFILE_RELEASE_LTO: "false"', block)
                for path in (RELEASE, NIGHTLY):
                    self.assertNotIn("CARGO_PROFILE_", job_block(read_workflow(path), job))
        self.assertIn("run_live: ${{ steps.select.outputs.run_live }}", job_block(ci, "affected"))

    def test_the_fast_tier_has_time_for_a_cold_storage_rebuild(self):
        # A change deep in the storage crates recompiles nearly everything,
        # about 30 minutes cold before the tests: half an hour cut the run off.
        block = job_block(read_ci(), "fast")
        minutes = re.search(r"^    timeout-minutes: (\d+)$", block, re.M)
        self.assertIsNotNone(minutes)
        self.assertGreaterEqual(int(minutes.group(1)), 60)

    def test_macos_runs_only_in_its_own_workflow_one_job_at_a_time(self):
        # macOS runs only on workflow_dispatch/schedule (owner decision
        # 2026-12-14); jobs queued together lose the few macOS machines.
        self.assertNotIn("macos-latest", read_ci())
        text = read_workflow(MACOS)
        self.assertNotIn("pull_request", text)
        self.assertNotIn("push:", text)
        self.assertIn("  schedule:\n", text)
        self.assertIn("  workflow_dispatch:\n", text)
        self.assertIn("runs-on: macos-latest\n", text)
        self.assertNotIn("inputs.runner", text)
        self.assertNotIn("runner:\n", text)
        block = job_block(text, "macos")
        self.assertIn("max-parallel: 1\n", block)
        self.assertIn("--release", block)
        self.assertNotIn("continue-on-error", block)

    def test_release_jobs_use_official_repo_guard_release_env_and_safe_publishing(self):
        text = read_workflow(RELEASE)
        guard = "if: github.repository == 'shamir-db/shamir-db'\n"
        env = "environment: release\n"
        for job in ("sign", "github-release"):
            with self.subTest(job=job):
                block = job_block(text, job)
                self.assertIn(guard, block, "%s lost the official repository guard" % job)
                self.assertIn(env, block, "%s lost the release environment" % job)
        release = job_block(text, "github-release")
        self.assertIn("persist-credentials: false", release,
                      "github-release checkout must not persist credentials")
        self.assertIn(
            "prerelease: ${{ contains(github.ref_name, '-') }}\n",
            release,
            "prerelease must be derived from the tag suffix expression",
        )
        # The publish step must be preceded by an explicit `gh release view`
        # refusal so an existing release is never replaced (fail closed).
        steps = re.split(r"\n(?=      - )", release)
        view_idx = publish_idx = None
        for idx, step in enumerate(steps):
            if 'gh release view "$GITHUB_REF_NAME"' in step:
                view_idx = idx
            if "softprops/action-gh-release" in step:
                publish_idx = idx
        self.assertIsNotNone(view_idx, "no `gh release view` guard step found")
        self.assertIsNotNone(publish_idx, "no GitHub release publish step found")
        self.assertLess(
            view_idx, publish_idx,
            "the `gh release view` refusal must run before publishing",
        )


COSIGN_STUB = """\
#!/usr/bin/env bash
printf '%s\\n' "$*" >> calls.log
prev=""
for a in "$@"; do
  if [ "$prev" = "--bundle" ]; then : > "$a"; fi
  prev="$a"
done
exit 0
"""


class WorkflowSigningTests(unittest.TestCase):
    """#2614: master still signed with the cosign 2 flags `--output-signature
    *.sig --output-certificate *.pem`; cosign 3 never writes those files, so a
    release built on the old script attaches nothing verifiable. The real sign
    run block is executed against a stub `cosign` to pin the one-bundle-only
    behaviour."""

    @staticmethod
    def sign_script():
        scripts = run_blocks(job_block(read_workflow(RELEASE), "sign"))
        signing = [s for s in scripts if "cosign sign-blob" in s]
        assert len(signing) == 1, "the sign job must have exactly one signing run block"
        return signing[0]

    @classmethod
    def run_sign(cls, tmp, files):
        for name in files:
            with open(os.path.join(tmp, name), "w", newline="\n") as handle:
                handle.write("archive\n")
        with open(os.path.join(tmp, "cosign"), "w", newline="\n") as handle:
            handle.write(COSIGN_STUB)
        os.chmod(os.path.join(tmp, "cosign"), 0o755)
        # A bare "bash" on Windows finds the WSL launcher first; $PWD keeps the
        # stub on PATH without converting between path styles.
        script = 'export PATH="$PWD:$PATH"\n' + cls.sign_script()
        return subprocess.run(
            [shutil.which("bash")],
            input=script.encode("utf-8"),
            cwd=tmp,
            capture_output=True,
        )

    @staticmethod
    def calls(tmp):
        path = os.path.join(tmp, "calls.log")
        if not os.path.exists(path):
            return []
        with open(path, encoding="utf-8") as handle:
            return handle.read().splitlines()

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_zero_archives_fails_without_calling_cosign(self):
        with tempfile.TemporaryDirectory() as tmp:
            done = self.run_sign(tmp, [])
            self.assertNotEqual(done.returncode, 0)
            self.assertIn("no archives found", done.stderr.decode("utf-8", "replace"))
            self.assertEqual(self.calls(tmp), [], "cosign ran with nothing to sign")

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_each_archive_gets_exactly_one_bundle_and_nothing_else(self):
        archives = ["server.tar.gz", "client.tgz", "win.zip"]
        with tempfile.TemporaryDirectory() as tmp:
            done = self.run_sign(tmp, archives + ["notes.md"])
            self.assertEqual(done.returncode, 0, done.stderr)
            expected = [
                "sign-blob --yes --bundle %s.bundle %s" % (name, name) for name in archives
            ]
            self.assertEqual(self.calls(tmp), expected, "cosign called wrongly")
            for name in archives:
                self.assertTrue(os.path.exists(os.path.join(tmp, name + ".bundle")), name)
            leftovers = [
                name for name in os.listdir(tmp)
                if name.endswith((".sig", ".pem"))
            ]
            self.assertEqual(leftovers, [], "old cosign 2 side files were written")
            self.assertNotIn("notes.md", " ".join(self.calls(tmp)))

    def test_sign_static_contract_is_bundle_only_and_fails_closed(self):
        sign = job_block(read_workflow(RELEASE), "sign")
        self.assertIn("cosign sign-blob --yes", sign)
        self.assertIn('--bundle "${f}.bundle"', sign)
        for old_flag in ("--output-signature", "--output-certificate", "--key"):
            self.assertNotIn(old_flag, sign, "cosign 2 flag back on master")
        self.assertIn("path: '*.bundle'", sign)
        self.assertIn("if-no-files-found: error", sign)
        release = job_block(read_workflow(RELEASE), "github-release")
        self.assertIn("fail_on_unmatched_files: true", release)
        for pattern in (
            "artifacts/**/shamir-server-*.tar.gz.bundle",
            "artifacts/**/shamir-server-*.zip.bundle",
            "artifacts/**/shamir-client-bundle-*.tar.gz.bundle",
            "artifacts/**/shamir-client-ts-*.tgz.bundle",
            "artifacts/**/shamir-client-node-x86_64-pc-windows-msvc-*.tgz.bundle",
        ):
            self.assertIn(pattern, release)
        attached = re.findall(r"(?m)^            artifacts/\S+$", release)
        self.assertEqual(
            [line for line in attached if re.search(r"\.(sig|pem)$", line)],
            [],
            "a stray .sig/.pem is attached to the release",
        )


class ReleaseRefusalTests(unittest.TestCase):
    """#2595: the github-release publish is preceded by a `gh release view`
    guard that refuses to replace an existing release and, just as
    importantly, refuses to publish when it cannot tell whether the release
    exists (lookup error != "release not found"). The real run block is
    executed against a stub `gh` shell function; no network is touched."""

    @staticmethod
    def refusal_script():
        scripts = run_blocks(job_block(read_workflow(RELEASE), "github-release"))
        guards = [s for s in scripts if "gh release view" in s]
        assert len(guards) == 1, (
            "the github-release job must have exactly one `gh release view` guard block"
        )
        return guards[0]

    def run_refusal(self, gh_exit, gh_stderr):
        stderr = gh_stderr.replace("'", "")
        stub = (
            "gh() {\n"
            '  printf "%s\\n" "$*" >> gh_calls.log\n'
            "  printf '%s\\n' '" + stderr + "' >&2\n"
            "  return " + str(gh_exit) + "\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            script = stub + self.refusal_script()
            # A bare "bash" on Windows finds the WSL launcher first; run with
            # cwd=tmp and a timeout like the other workflow-script tests.
            done = subprocess.run(
                [shutil.which("bash")],
                input=("export GITHUB_REF_NAME=v0.1.0 GITHUB_REPOSITORY=shamir-db/shamir-db\n"
                       + script).encode("utf-8"),
                cwd=tmp,
                capture_output=True,
                timeout=120,
            )
            calls = []
            log = os.path.join(tmp, "gh_calls.log")
            if os.path.exists(log):
                with open(log, encoding="utf-8") as handle:
                    calls = handle.read().splitlines()
            return done, calls

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_existing_release_refuses_with_error_annotation(self):
        done, calls = self.run_refusal(0, "release v0.1.0 exists")
        self.assertNotEqual(done.returncode, 0)
        out = done.stdout.decode("utf-8", "replace")
        self.assertIn("already exists", out)
        self.assertIn("::error::release v0.1.0 already exists", out)

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_absent_release_allows_publishing(self):
        done, calls = self.run_refusal(1, "release not found")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(calls, ["release view v0.1.0 --repo shamir-db/shamir-db"])

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_lookup_error_fails_closed(self):
        done, calls = self.run_refusal(1, "gh: auth: token expired")
        self.assertNotEqual(done.returncode, 0)
        out = done.stdout.decode("utf-8", "replace")
        self.assertIn("cannot tell whether the release exists", out)
        self.assertIn("token expired", out)

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_stub_argv_pins_the_lookup_arguments(self):
        # The absent-release case already asserts the exact argv; here it is
        # repeated as its own named contract so a silent flag change fails a
        # dedicated test.
        done, calls = self.run_refusal(1, "release not found")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0].split(), ["release", "view", "v0.1.0", "--repo", "shamir-db/shamir-db"])


def run_blocks(text):
    """The dedented script of every `run: |` step in a job."""
    scripts = []
    for match in re.finditer(r"^( +)(?:- )?run: \|\n((?:\1 .*\n|\n)+)", text, re.M):
        lines = match.group(2).splitlines()
        indent = min(len(l) - len(l.lstrip()) for l in lines if l.strip())
        scripts.append("\n".join(l[indent:] for l in lines) + "\n")
    return scripts


def without_comments(text):
    return "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#")) + "\n"


def release_reachable():
    """release.yml and every local workflow or action it reaches."""
    pending, seen = [".github/workflows/release.yml"], {}
    while pending:
        name = pending.pop()
        if name in seen:
            continue
        seen[name] = read_workflow(os.path.join(ROOT, name))
        for used in re.findall(r"^ *(?:- )?uses: \./(\S+)", seen[name], re.M):
            pending.append(used if used.endswith(".yml") else used + "/action.yml")
    return seen


def cache_restores(text):
    """Steps that could restore a shared cache in a build for a tag."""
    off_on_tag = "github.ref_type != 'tag'"
    found = []
    for step in re.split(r"\n(?= *- )", without_comments(text)):
        if re.search(r"uses: *(Swatinem/rust-cache|actions/cache|mozilla-actions/sccache)", step):
            if not re.search(r"^ *(- )?if: " + re.escape(off_on_tag), step, re.M):
                found.append(step.strip())
        for value in re.findall(r"^ *cache: *(\S.*)$", step, re.M):
            if off_on_tag not in value:
                found.append(value)
    return found


class PackageArtifactsInventoryTests(unittest.TestCase):
    def test_server_archive_smokes_unix_and_windows_and_stages_release_contents(self):
        text = read_workflow(os.path.join(ROOT, ".github", "workflows", "package-artifacts.yml"))
        build = job_block(text, "build")
        self.assertIn("server_archive.py", build)
        self.assertIn(".zip' zip stage --windows --smoke", build)
        self.assertIn(".tar.gz' tar stage --linux --smoke", build)
        for staged in (
            "deploy/server.example.ktav",
            "deploy/server.small.example.ktav",
            "deploy/server.medium.example.ktav",
            "deploy/server.large.example.ktav",
            "deploy/VERIFY.md",
            "deploy/shamir-db.service",
        ):
            self.assertIn(staged, build)
        self.assertIn("if [ '${{ runner.os }}' = Linux ]; then cp deploy/shamir-db.service stage/shamir-db.service; fi", build)
        self.assertIn(".tar.gz' tar stage --smoke", build)

    def test_every_staged_file_selects_the_packaging_of_a_pull_request(self):
        build = job_block(
            read_workflow(os.path.join(ROOT, ".github", "workflows", "package-artifacts.yml")),
            "build",
        )
        pattern = re.search(r"paths='(\^\(Cargo[^']+)'", read_ci()).group(1)
        staged = set(re.findall(r"deploy/[\w.-]+", build))
        self.assertGreaterEqual(len(staged), 7)
        for path in sorted(staged):
            self.assertTrue(os.path.isfile(os.path.join(ROOT, path)), path)
            self.assertRegex(path, pattern)

    def test_validated_linux_notice_is_staged_and_consumed(self):
        text = read_workflow(os.path.join(ROOT, ".github", "workflows", "package-artifacts.yml"))
        notice = job_block(text, "linux-notice")
        docker = job_block(text, "docker")
        self.assertIn("name: notice-x86_64-unknown-linux-gnu", notice)
        self.assertIn("name: validated-linux-notice", notice)
        self.assertIn("name: validated-linux-notice", docker)
        self.assertIn("needs: [build, linux-notice]", docker)


class ReleaseSafetyTest(unittest.TestCase):
    SERVICE_MOD = os.path.join(
        ROOT, "crates", "server", "shamir-server-security", "src", "security", "service", "mod.rs"
    )

    def test_windows_service_creation_uses_the_virtual_account(self):
        with open(self.SERVICE_MOD, encoding="utf-8") as handle:
            text = handle.read()
        self.assertIn(r"NT SERVICE\shamir-server", text)
        # Split at `fn install_windows(` and `.status()` so only the
        # privileged `sc.exe create` block is checked.
        start = text.index("fn install_windows(")
        end = text.index(".status()", start)
        block = text[start:end]
        # "obj=" immediately followed by WINDOWS_SERVICE_ACCOUNT,
        # with any whitespace in between.
        self.assertRegex(block, r'"obj=",\s*WINDOWS_SERVICE_ACCOUNT,')

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_changelog_heading_check(self):
        job = job_block(read_workflow(RELEASE), "version-consistency")
        script = run_blocks(job)[-1]  # the CHANGELOG step is the job's last
        cases = (
            ("v0.1.0", "## [0.1.0] - 2026-12-31", True),
            ("v0.1.0-alpha.2", "## [0.1.0-alpha.2] - 2026-12-31", True),
            ("v0.1.0", "## [0x1x0] - 2026-12-31", False),
            ("v0.1.0", "## [0.1.0-alpha.1] - 2026-07-26", False),
            ("v0.1.0", "see the `## [0.1.0]` heading", False),
        )
        # The text of a release has a limit; what follows the section does not count.
        long = "x" * 99 + "\n"
        cases += (
            ("v0.1.0", "## [0.1.0]\n" + long * 1300, False),
            ("v0.1.0", "## [0.1.0]\nshort\n\n## Development log\n" + long * 1300, True),
        )
        for tag, line, expected in cases:
            with self.subTest(tag=tag, line=line[:80], size=len(line)), tempfile.TemporaryDirectory() as tmp:
                with open(os.path.join(tmp, "CHANGELOG.md"), "w", newline="\n") as handle:
                    handle.write("# Changelog\n\n%s\n" % line)
                # The full path: a bare "bash" on Windows finds the WSL launcher first.
                done = subprocess.run(
                    [shutil.which("bash")],
                    input=("GITHUB_REF_NAME=%s\n%s" % (tag, script)).encode("utf-8"),
                    cwd=tmp,
                    capture_output=True,
                )
                self.assertEqual(done.returncode == 0, expected, done.stdout + done.stderr)

    @unittest.skipUnless(shutil.which("bash"), "bash is required")
    def test_release_notes_extract_only_the_exact_tag_section(self):
        job = job_block(read_workflow(RELEASE), "github-release")
        scripts = [s for s in run_blocks(job) if "release-notes.md" in s]
        assert len(scripts) == 1, "exactly one run block should write release-notes.md"
        changelog = (
            "# Changelog\n"
            "\n"
            "## [0x1x0] - 2026-01-01\n"
            "wrong-0x1x0-body\n"
            "\n"
            "## [0.1.0] - 2026-12-31\n"
            "correct-010-body\n"
            "\n"
            "## Development log\n"
            "wrong-log-body\n"
            "\n"
            "## [0.1.01] - 2026-02-02\n"
            "wrong-0101-body\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            with open(os.path.join(tmp, "CHANGELOG.md"), "w", newline="\n") as handle:
                handle.write(changelog)
            done = subprocess.run(
                [shutil.which("bash")],
                input=("GITHUB_REF_NAME=v0.1.0\n%s" % scripts[0]).encode("utf-8"),
                cwd=tmp,
                capture_output=True,
            )
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            with open(os.path.join(tmp, "release-notes.md"), encoding="utf-8") as handle:
                notes = handle.read()
        self.assertIn("correct-010-body", notes)
        self.assertIn("/blob/v0.1.0/deploy/VERIFY.md", notes)
        for wrong in ("wrong-0x1x0-body", "wrong-0101-body", "wrong-log-body"):
            self.assertNotIn(wrong, notes)
        # v0.1.0 is no pre-release, and what is gone is not advertised.
        self.assertTrue(notes.startswith("**Early release of a single-node database"), notes)
        for gone in ("Alpha", "storage-migration", "Rust-to-WASM"):
            self.assertNotIn(gone, notes)

    def test_the_next_release_text_fits_and_names_only_what_exists(self):
        with open(os.path.join(ROOT, "CHANGELOG.md"), encoding="utf-8") as handle:
            section = re.split(r"(?m)^## ", handle.read().split("## [", 1)[1], maxsplit=1)[0]
        self.assertLess(len(section.encode("utf-8")), 120000)
        for gone in ("No online backup", "migration API", "Rust→WASM"):
            self.assertNotIn(gone, section)

    @unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "bash and jq are required")
    def test_the_typescript_version_must_match_the_tag(self):
        job = job_block(read_workflow(RELEASE), "version-consistency")
        scripts = [s for s in run_blocks(job) if "shamir-client-ts" in s]
        self.assertEqual(len(scripts), 1)
        peer = {"peerDependencies": {"@shamir/client": "0.1.0"}}
        good = {
            "shamir-client-ts/package.json": {"version": "0.1.0"},
            "shamir-client-ts/package-lock.json": {"version": "0.1.0", "packages": {"": {"version": "0.1.0"}}},
            "shamir-client-node/package.json": peer,
            "shamir-client-node/package-lock.json": {"packages": {"": peer}},
        }
        old_peer = {"peerDependencies": {"@shamir/client": "0.1.0-alpha.1"}}
        stale = {
            "shamir-client-ts/package.json": {"version": "0.1.0-alpha.1"},
            "shamir-client-ts/package-lock.json": {"version": "0.1.0", "packages": {"": {"version": "0.1.0-alpha.1"}}},
            "shamir-client-node/package.json": old_peer,
            "shamir-client-node/package-lock.json": {"packages": {"": old_peer}},
        }
        for changed in (None, *stale):
            files = dict(good)
            if changed:
                files[changed] = stale[changed]
            with self.subTest(changed=changed), tempfile.TemporaryDirectory() as tmp:
                for name, value in files.items():
                    path = os.path.join(tmp, "crates", "client", name)
                    os.makedirs(os.path.dirname(path), exist_ok=True)
                    with open(path, "w", encoding="utf-8") as handle:
                        json.dump(value, handle)
                done = subprocess.run(
                    [shutil.which("bash")],
                    input=("GITHUB_REF_NAME=v0.1.0\n%s" % scripts[0]).encode("utf-8"),
                    cwd=tmp,
                    capture_output=True,
                )
                self.assertEqual(done.returncode == 0, changed is None, done.stdout + done.stderr)

    def test_dependabot_sections_keep_their_directories_and_triggers(self):
        config = read_workflow(os.path.join(ROOT, ".github", "dependabot.yml"))
        blocks = config[config.index("updates:") :].split("  - package-ecosystem:")
        sections = {block.split("\n", 1)[0].strip().strip('"'): block for block in blocks[1:]}

        actions = sections["github-actions"]
        self.assertIn('- "/"\n', actions)
        self.assertIn('- "/.github/actions/**"\n', actions)

        docker = sections["docker"]
        self.assertIn('directory: "/deploy"', docker)
        self.assertIn("open-pull-requests-limit: 0", docker,
                      "the /deploy docker section must stay paused")

        # The flake-loop workflow stays dispatch-only: `workflow_dispatch`
        # retained, no automatic `push:` trigger.
        flake = read_workflow(os.path.join(ROOT, ".github", "workflows", "flake-loop.yml"))
        self.assertIn("  workflow_dispatch:\n", flake)
        self.assertNotIn("  push:\n", flake)

    def test_nothing_reached_by_a_release_tag_restores_a_cache(self):
        reached = release_reachable()
        self.assertIn(".github/workflows/package-artifacts.yml", reached)
        self.assertIn(".github/actions/live-ts/action.yml", reached)
        for name, text in reached.items():
            self.assertEqual(cache_restores(text), [], name)

    def test_self_hosted_workflows_run_from_master_and_not_for_pull_requests(self):
        folder = os.path.join(ROOT, ".github", "workflows")
        checked = []
        for name in sorted(os.listdir(folder)):
            code = without_comments(read_workflow(os.path.join(folder, name)))
            own = [
                job
                for job in job_keys(code)
                if re.search(r"runs-on:.*self-hosted", job_block(code, job))
            ]
            if not own:
                continue
            checked.append(name)
            self.assertNotRegex(code, r"(?m)^  pull_request(_target)?:", name)
            for job in own:
                body = job_block(code, job)
                self.assertRegex(body, r"(?m)^    if:.*github\.ref == 'refs/heads/master'", name)
                self.assertNotIn("rust-cache", body, name)
        self.assertEqual(checked, ["hot-path-ab.yml", "perf-gate.yml"])

    def test_tool_dependency_checks_cover_both_tools_in_both_jobs(self):
        # #2595: tools/fuzz and tools/rust-guard carry their own manifests and
        # lockfiles; the CI deny gate and the supply-chain audit must check
        # both, so an advisory on a tool-only dependency cannot slip through.
        deny = without_comments(job_block(read_workflow(CI), "deny"))
        for tool in ("fuzz", "rust-guard"):
            self.assertIn(
                "cargo deny --manifest-path tools/%s/Cargo.toml check advisories\n" % tool,
                deny)

        audit = without_comments(job_block(read_workflow(SUPPLY_CHAIN), "audit"))
        for tool in ("fuzz", "rust-guard"):
            self.assertIn("cargo audit --file tools/%s/Cargo.lock\n" % tool, audit)

    def test_npm_audit_is_wired_into_deny_and_periodic_audit(self):
        # #2593: the npm audit gate runs both per-PR (ci.yml `deny`, inside the
        # merge gate) and time-decoupled (supply-chain.yml `audit`), which only
        # runs on schedule or manual dispatch.
        uses = "uses: ./.github/actions/gates/dependency-audit"
        self.assertIn(uses, job_block(read_ci(), "deny"))
        supply = read_workflow(SUPPLY_CHAIN)
        audit = job_block(supply, "audit")
        self.assertIn(uses, audit)
        self.assertRegex(audit, r"(?m)^    if:.*(github\.event_name == 'schedule'|github\.event_name == 'workflow_dispatch')")


if __name__ == "__main__":
    unittest.main()