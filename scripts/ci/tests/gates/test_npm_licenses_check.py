"""unittest suite for scripts/ci/gates/npm_licenses_check.py.

The gate reads committed ``package-lock.json`` files only, so every test builds a
tiny lockfile in a temp dir; discovery of tracked files is exercised against a
throwaway ``git init`` repo.  No npm, no network.
"""

import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(
    0,
    os.path.join(
        os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))),
        "gates",
    ),
)

import npm_licenses_check as nlc  # noqa: E402


def lockfile(packages, version=3):
    """A lockfile dict with the root entry plus ``packages`` (key -> info)."""
    return {
        "name": "fixture",
        "lockfileVersion": version,
        "packages": {"": {"name": "fixture"}, **packages},
    }


def write(dirpath, name, content):
    path = Path(dirpath) / name
    path.parent.mkdir(parents=True, exist_ok=True)
    text = content if isinstance(content, str) else json.dumps(content)
    path.write_text(text, encoding="utf-8")
    return path


def run_main(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = nlc.main(argv)
    return code, out.getvalue(), err.getvalue()


class SatisfiedTests(unittest.TestCase):
    def setUp(self):
        self.allowed = nlc._allowed_set()

    def ok(self, expression):
        return nlc.satisfied(expression, self.allowed)

    def test_single_allowed_and_unlisted(self):
        self.assertTrue(self.ok("MIT"))
        self.assertTrue(self.ok("Apache-2.0"))
        self.assertFalse(self.ok("GPL-3.0-only"))
        self.assertFalse(self.ok("MPL-2.0"))

    def test_case_is_ignored(self):
        self.assertTrue(self.ok("mit"))
        self.assertTrue(self.ok("apache-2.0"))

    def test_or_needs_one_operand(self):
        self.assertTrue(self.ok("GPL-3.0-only OR MIT"))
        self.assertTrue(self.ok("MIT OR GPL-3.0-only"))
        self.assertFalse(self.ok("GPL-3.0-only OR AGPL-3.0-only"))

    def test_and_needs_both_operands(self):
        self.assertTrue(self.ok("MIT AND ISC"))
        self.assertFalse(self.ok("MIT AND GPL-3.0-only"))
        self.assertFalse(self.ok("GPL-3.0-only AND MIT"))

    def test_precedence_and_parentheses(self):
        # AND binds tighter than OR.
        self.assertTrue(self.ok("GPL-3.0-only AND MIT OR ISC"))
        self.assertFalse(self.ok("GPL-3.0-only AND (MIT OR ISC)"))
        self.assertTrue(self.ok("(MIT OR GPL-3.0-only) AND (ISC OR AGPL-3.0-only)"))
        self.assertFalse(self.ok("(MIT OR GPL-3.0-only) AND (AGPL-3.0-only OR LGPL-3.0-only)"))

    def test_with_exception(self):
        self.assertTrue(self.ok("Apache-2.0 WITH LLVM-exception"))
        # An exception only adds permissions: the base license being allowed is enough.
        self.assertTrue(self.ok("Apache-2.0 WITH Classpath-exception-2.0"))
        self.assertFalse(self.ok("GPL-2.0-only WITH Classpath-exception-2.0"))

    def test_malformed_expressions_raise(self):
        for bad in ("", "   ", "MIT OR", "OR MIT", "(MIT", "MIT)", "MIT AND AND ISC",
                    "MIT*", "SEE LICENSE IN LICENSE.md", "MIT WITH", "MIT ISC"):
            with self.subTest(expression=bad):
                with self.assertRaises(nlc.ExpressionError):
                    nlc.satisfied(bad, self.allowed)


class SiteExceptionTests(unittest.TestCase):
    PACKAGES = {
        "node_modules/@img/sharp-libvips-linux-x64": {"version": "1.0.0", "license": "LGPL-3.0-or-later"},
        "node_modules/lightningcss": {"version": "1.0.0", "license": "MPL-2.0"},
    }

    def run_on(self, relative):
        with tempfile.TemporaryDirectory() as tmp:
            path = write(tmp, relative, lockfile(self.PACKAGES))
            return run_main(["--root", tmp, str(path)])[0]

    def test_site_lockfile_has_its_own_allowances(self):
        self.assertEqual(self.run_on(nlc.SITE_LOCKFILE), 0)

    def test_other_lockfiles_do_not_get_them(self):
        self.assertEqual(self.run_on("client/package-lock.json"), 1)


class CheckLockfileTests(unittest.TestCase):
    def check(self, packages, **kw):
        with tempfile.TemporaryDirectory() as tmp:
            path = write(tmp, "package-lock.json", lockfile(packages, **kw))
            return nlc.check_lockfile(path)

    def test_all_allowed_passes_and_counts_scopes(self):
        runtime, dev, violations = self.check(
            {
                "node_modules/a": {"version": "1.0.0", "license": "MIT"},
                "node_modules/@scope/b": {"version": "2.0.0", "license": "ISC"},
                "node_modules/c": {"version": "3.0.0", "license": "Apache-2.0", "dev": True},
            }
        )
        self.assertEqual((runtime, dev, violations), (2, 1, []))

    def test_unlisted_license_is_a_violation_naming_the_package(self):
        _, _, violations = self.check(
            {"node_modules/gpl": {"version": "1.2.3", "license": "GPL-3.0-only"}}
        )
        self.assertEqual(len(violations), 1)
        self.assertIn("gpl@1.2.3 [runtime]", violations[0])
        self.assertIn("'GPL-3.0-only' is not allowed", violations[0])

    def test_dev_packages_are_checked_too(self):
        _, _, violations = self.check(
            {"node_modules/d": {"version": "1.0.0", "license": "GPL-3.0-only", "dev": True}}
        )
        self.assertIn("[dev]", violations[0])

    def test_missing_license_fails_closed(self):
        _, _, violations = self.check({"node_modules/x": {"version": "1.0.0"}})
        self.assertIn("no license field", violations[0])

    def test_non_string_and_empty_license_fail_closed(self):
        _, _, violations = self.check(
            {
                "node_modules/legacy": {"version": "1.0.0", "license": {"type": "MIT"}},
                "node_modules/empty": {"version": "1.0.0", "license": " "},
            }
        )
        self.assertEqual(len(violations), 2)
        self.assertTrue(all("not a non-empty string" in v for v in violations))

    def test_unparsable_and_unlicensed_fail_closed(self):
        _, _, violations = self.check(
            {
                "node_modules/u": {"version": "1.0.0", "license": "UNLICENSED"},
                "node_modules/s": {"version": "1.0.0", "license": "SEE LICENSE IN LICENSE"},
            }
        )
        self.assertEqual(len(violations), 2)

    def test_root_entry_and_links_are_skipped(self):
        runtime, dev, violations = self.check(
            {"node_modules/w": {"resolved": "packages/w", "link": True}}
        )
        self.assertEqual((runtime, dev, violations), (0, 0, []))

    def test_nested_node_modules_use_the_innermost_name(self):
        _, _, violations = self.check(
            {"node_modules/a/node_modules/@s/b": {"version": "1.0.0", "license": "GPL-3.0-only"}}
        )
        self.assertIn("@s/b@1.0.0", violations[0])

    def test_per_package_exception_is_scoped_to_that_package(self):
        packages = {
            "node_modules/special": {"version": "1.0.0", "license": "MPL-2.0"},
            "node_modules/other": {"version": "1.0.0", "license": "MPL-2.0"},
        }
        with mock.patch.dict(nlc.EXCEPTIONS, {"special": ("MPL-2.0",)}):
            _, _, violations = self.check(packages)
        self.assertEqual(len(violations), 1)
        self.assertIn("other@1.0.0", violations[0])

    def test_unreadable_lockfile_and_missing_packages_map(self):
        with tempfile.TemporaryDirectory() as tmp:
            bad = write(tmp, "bad/package-lock.json", "{not json")
            self.assertIn("unreadable lockfile", nlc.check_lockfile(bad)[2][0])
            v1 = write(tmp, "v1/package-lock.json", {"lockfileVersion": 1, "dependencies": {}})
            self.assertIn("no `packages` map", nlc.check_lockfile(v1)[2][0])


class MainTests(unittest.TestCase):
    def test_explicit_lockfile_pass_and_fail(self):
        with tempfile.TemporaryDirectory() as tmp:
            good = write(tmp, "good/package-lock.json",
                         lockfile({"node_modules/a": {"version": "1.0.0", "license": "MIT"}}))
            bad = write(tmp, "bad/package-lock.json",
                        lockfile({"node_modules/b": {"version": "1.0.0", "license": "GPL-3.0-only"}}))
            code, out, _ = run_main([str(good)])
            self.assertEqual(code, 0)
            self.assertIn("PASSED: 1 packages (1 runtime, 0 dev) in 1 lockfile(s)", out)
            code, _, err = run_main([str(good), str(bad)])
            self.assertEqual(code, 1)
            self.assertIn("npm license gate FAILED", err)
            self.assertIn("b@1.0.0", err)

    def test_discovery_uses_tracked_lockfiles_and_notes_unlocked_manifests(self):
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["git", "init", "-q", tmp], check=True)
            write(tmp, "pkg/package.json", {"name": "pkg"})
            write(tmp, "pkg/package-lock.json",
                  lockfile({"node_modules/a": {"version": "1.0.0", "license": "MIT"}}))
            write(tmp, "unlocked/package.json", {"name": "unlocked"})
            # A vendored copy under node_modules must never be picked up.
            write(tmp, "pkg/node_modules/z/package-lock.json",
                  lockfile({"node_modules/q": {"version": "1.0.0", "license": "GPL-3.0-only"}}))
            subprocess.run(["git", "-C", tmp, "add", "-A", "-f"], check=True)
            code, out, err = run_main(["--root", tmp])
            self.assertEqual(code, 0, err)
            self.assertIn("PASSED: 1 packages", out)
            self.assertIn("unlocked", out)
            self.assertIn("has no package-lock.json", out)

    def test_no_lockfile_at_all_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["git", "init", "-q", tmp], check=True)
            code, _, err = run_main(["--root", tmp])
            self.assertEqual(code, 1)
            self.assertIn("no package-lock.json to check", err)


REPO = Path(__file__).resolve().parents[4]
RELEASE = REPO / ".github/workflows/release.yml"

sys.path.insert(0, str(REPO / ".github/actions/gates/dependency-audit"))
import known_vuln_lockfile_check as kvc  # noqa: E402


class ChangelogStepTests(unittest.TestCase):
    """The ACTUAL changelog step of release.yml, isolated with fixtures.

    The step finds the `## [<version>]` heading of the pushed tag by fixed
    text (awk `index($0, heading) == 1`, repair 47.5). These tests extract
    the real awk invocation from the workflow and run it against fixture
    CHANGELOG.md files; no mirror implementation is tested.
    """

    AWK_RE = re.compile(
        r"awk -v heading=\"## \[\$\{TAG_VERSION\}\]\" '([^']*)' CHANGELOG.md")

    def awk_argv(self, version):
        text = RELEASE.read_text(encoding="utf-8")
        _, _, rest = text.partition("Check CHANGELOG.md has appropriate content")
        step = rest.split("\n      - name:", 1)[0]
        self.assertTrue(step, "changelog step not found in release.yml")
        self.assertIsNone(re.search(r"\bsed\b", step),
                          "heading must not be built through sed/regex")
        match = self.AWK_RE.search(step)
        self.assertIsNotNone(
            match, "changelog step no longer matches the heading as fixed text")
        return ["awk", "-v", f"heading=## [{version}]", match.group(1),
                "CHANGELOG.md"]

    def run_step(self, changelog, version):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "CHANGELOG.md", changelog)
            completed = subprocess.run(
                self.awk_argv(version), cwd=tmp, capture_output=True, text=True)
        return completed.returncode

    def test_step_is_the_fixed_text_form(self):
        text = RELEASE.read_text(encoding="utf-8")
        _, _, rest = text.partition("Check CHANGELOG.md has appropriate content")
        self.assertIn("index($0, heading) == 1", rest)
        self.assertIsNone(re.search(r"\bsed\b", rest))

    def test_heading_of_a_metacharacter_version_is_found(self):
        # Red on the pre-47.5 step: a sed-escaped regex could not match a
        # dotted/prerelease version, so the tag release always failed.
        changelog = "# Changelog\n\n## [0.2.0-rc.1+meta.x]\n\nnotes\n"
        self.assertEqual(self.run_step(changelog, "0.2.0-rc.1+meta.x"), 0)

    def test_missing_heading_fails_the_step(self):
        self.assertNotEqual(self.run_step("## [Unreleased]\n", "0.1.0"), 0)

    def test_heading_not_at_line_start_is_not_found(self):
        changelog = "text ## [0.1.0]\n"
        self.assertNotEqual(self.run_step(changelog, "0.1.0"), 0)

    def test_near_miss_longer_heading_is_not_found(self):
        # Fixed text, not a prefix regex: `## [0.1.0]` must not match `## [0.1.01]`.
        self.assertNotEqual(self.run_step("## [0.1.01]\n", "0.1.0"), 0)


GUARD = "github.ref_type != 'tag'"
CACHE_USES = ("swatinem/rust-cache", "mozilla-actions/sccache-action",
              "actions/cache@", "actions/cache/restore@")
CACHE_INPUT_RE = re.compile(r"^\s*cache:\s*(\S.*)$")
STEP_START_RE = re.compile(r"^\s*-\s+(?:uses|run|name):")
LOCAL_REF_RE = re.compile(
    r"uses:\s*\./\.github/(workflows|actions)/([\w\-/]+)")
TAGS_RE = re.compile(r"^\s+tags\s*:", re.MULTILINE)
RELEASE_REL = ".github/workflows/release.yml"


def step_block(lines, index):
    """(start, end) line span of the YAML step containing line `index`."""
    start = index
    while start >= 0 and not STEP_START_RE.match(lines[start]):
        start -= 1
    if start < 0:
        return index, index + 1
    indent = len(lines[start]) - len(lines[start].lstrip())
    end = start + 1
    while end < len(lines):
        line = lines[end]
        if line.strip() and (line.lstrip().startswith("- ") or
                             len(line) - len(line.lstrip()) <= indent):
            break
        end += 1
    return start, end


def cache_restores(text):
    """[(lineno, guarded)] for every cache-restore step of one file."""
    lines = text.splitlines()
    found = []
    for i, line in enumerate(lines):
        is_cache = any(marker in line.lower() for marker in CACHE_USES)
        input_match = CACHE_INPUT_RE.match(line)
        if input_match:
            is_cache = input_match.group(1).strip("'\"") != ""
        if not is_cache:
            continue
        start, end = step_block(lines, i)
        guarded = any(GUARD in lines[j] for j in range(start, end))
        found.append((i + 1, guarded))
    return found


def read_local(root, rel):
    path = root / rel
    if not path.is_file():
        path = root / rel / "action.yml"
    try:
        return path.read_text(encoding="utf-8")
    except OSError:
        return None


def tag_reachable(root):
    """{rel: text} for tag-triggered workflows + local refs, recursively."""
    reachable = {}
    pending = set()
    wf_dir = root / ".github/workflows"
    if wf_dir.is_dir():
        for path in sorted(wf_dir.glob("*.yml")):
            text = path.read_text(encoding="utf-8")
            parts = re.split(r"(?m)^on:\s*$", text, maxsplit=1)
            if len(parts) == 2 and TAGS_RE.search(
                    parts[1].split("\n\n", 1)[0]):
                pending.add(path.relative_to(root).as_posix())
    while pending:
        rel = pending.pop()
        if rel in reachable:
            continue
        text = read_local(root, rel)
        reachable[rel] = text
        if text is None:
            continue
        for kind, name in LOCAL_REF_RE.findall(text):
            ref = f".github/{kind}/{name}"
            if kind == "workflows" and not ref.endswith(".yml"):
                ref += ".yml"
            pending.add(ref)
    return {rel: text for rel, text in reachable.items() if text is not None}


def unguarded_tag_caches(root):
    """Violation strings for cache restores reachable from a tag build."""
    violations = []
    for rel, text in sorted(tag_reachable(root).items()):
        for lineno, guarded in cache_restores(text):
            if not guarded:
                violations.append(f"{rel}:{lineno}: cache restore without "
                                  f"a '{GUARD}' guard")
    return violations


class TagCacheGuardTests(unittest.TestCase):
    """No cache restore reachable from a `v*` tag build without the guard."""

    def committed_files(self):
        reachable = tag_reachable(REPO)
        restores = {rel: cache_restores(text)
                    for rel, text in reachable.items()}
        return reachable, restores

    def test_fixture_unguarded_cache_in_tag_workflow_is_reported(self):
        # Error-path fixture lives at <tmp>/.github/workflows/release.yml,
        # the same shape the real tree has, not a bare release.yml.
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(
                unguarded_tag_caches(Path(tmp)),
                [f"{RELEASE_REL}:8: cache restore without a '{GUARD}' guard"])

    def test_fixture_guarded_cache_passes(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                f"        if: {GUARD}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_cache_hidden_in_local_composite_is_caught(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL,
                  "on:\n  push:\n    tags:\n      - 'v*'\n"
                  "jobs:\n  b:\n    steps:\n"
                  "      - uses: ./.github/actions/helper\n")
            write(tmp, ".github/actions/helper/action.yml",
                  "name: helper\nruns:\n  using: composite\n  steps:\n"
                  "    - uses: Swatinem/rust-cache@v2\n")
            violations = unguarded_tag_caches(Path(tmp))
        self.assertEqual(len(violations), 1)
        self.assertIn(".github/actions/helper", violations[0])

    def test_fixture_cache_save_only_is_not_a_restore(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: actions/cache/save@v4\n        with: {}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_untagged_workflow_is_out_of_reach(self):
        body = ("on: [push]\njobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, ".github/workflows/ci.yml", body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_committed_tree_nonvacuous_and_green(self):
        reachable, restores = self.committed_files()
        # Nonvacuous: the scan must see the real release pipeline and its
        # composites, and a real number of guarded cache restores.
        self.assertIn(RELEASE_REL, reachable)
        self.assertIn(".github/workflows/package-artifacts.yml", reachable)
        self.assertIn(".github/actions/live-ts", reachable)
        self.assertIn(".github/actions/live-node", reachable)
        examined = sum(len(v) for v in restores.values())
        self.assertGreaterEqual(examined, 10, "scan saw too few cache restores")
        # Red before the `if: github.ref_type != 'tag'` guards were added.
        self.assertEqual(unguarded_tag_caches(REPO), [])


class AuditSelfCheckTests(unittest.TestCase):
    """The live npm audit self-check: advisory, broken audit, network.

    `npm` itself never runs here (no npm, no network on this machine); the
    subprocess boundary is mocked and the classification is exercised.
    """

    def run_check(self, returncode, stdout):
        completed = subprocess.CompletedProcess([], returncode,
                                                stdout=stdout, stderr="")
        with mock.patch.object(kvc.shutil, "which",
                               return_value="/usr/bin/npm"), \
                mock.patch.object(kvc.subprocess, "run",
                                  return_value=completed):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), \
                    contextlib.redirect_stderr(err):
                code = kvc.main([])
        return code, out.getvalue(), err.getvalue()

    def test_audit_flags_the_fixture_advisory(self):
        document = {"vulnerabilities": {"vitest": {"severity": "high"}}}
        code, out, _ = self.run_check(1, json.dumps(document))
        self.assertEqual(code, 0)
        self.assertIn("PASSED", out)
        self.assertIn("advisory", out)

    def test_audit_missing_the_advisory_fails_the_check(self):
        code, _, err = self.run_check(0, json.dumps({"vulnerabilities": {}}))
        self.assertEqual(code, 1)
        self.assertIn("no advisory", err)

    def test_green_exit_with_advisory_json_is_never_a_detection(self):
        # rc 0 always means "no advisory": vulnerability JSON under a green
        # exit must not read as a pass of the self-check.
        document = {"vulnerabilities": {kvc.FIXTURE_PACKAGE:
                                        {"severity": "high"}}}
        code, _, err = self.run_check(0, json.dumps(document))
        self.assertEqual(code, 1)
        self.assertIn("no advisory", err)

    def test_wrong_package_is_not_treated_as_the_fixture_advisory(self):
        document = {"vulnerabilities": {"lodash": {"severity": "high"}}}
        code, _, err = self.run_check(1, json.dumps(document))
        self.assertEqual(code, 1)
        self.assertIn("unexpected", err)

    def test_sub_high_severity_is_not_treated_as_the_fixture_advisory(self):
        document = {"vulnerabilities": {kvc.FIXTURE_PACKAGE:
                                        {"severity": "low"}}}
        code, _, err = self.run_check(1, json.dumps(document))
        self.assertEqual(code, 1)
        self.assertIn("unexpected", err)

    def test_selfcheck_runs_in_the_composite_action_with_blocking_flags(self):
        action = (REPO / ".github/actions/gates/dependency-audit/action.yml"
                  ).read_text(encoding="utf-8")
        self.assertIn("known_vuln_lockfile_check.py", action)
        audit_step = action.partition("npm audit --package-lock-only")[2]
        self.assertIn("--omit=dev", audit_step)
        self.assertIn("--audit-level=high", audit_step)
        # The fixture must use the same flags, not a weaker variant.
        self.assertEqual(kvc.AUDIT_FLAGS,
                         ["--package-lock-only", "--omit=dev",
                          "--audit-level=high"])

    def test_network_failure_is_inconclusive_never_a_pass(self):
        document = {"error": {"code": "ENOTFOUND",
                              "summary": "getaddrinfo ENOTFOUND "
                                         "registry.npmjs.org"}}
        code, out, err = self.run_check(1, json.dumps(document))
        self.assertEqual(code, 0)
        self.assertIn("network failure", err)
        self.assertIn("inconclusive", err)
        self.assertNotIn("PASSED", out + err)

    def test_unexpected_npm_failure_fails_the_check(self):
        code, _, err = self.run_check(2, "not json")
        self.assertEqual(code, 1)
        self.assertIn("unexpected", err)

    def test_missing_npm_is_a_skip(self):
        with mock.patch.object(kvc.shutil, "which", return_value=None):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), \
                    contextlib.redirect_stderr(err):
                code = kvc.main([])
        self.assertEqual(code, 0)
        self.assertIn("skipped", out)

    def test_fixture_lockfile_pins_a_vulnerable_production_dependency(self):
        document = kvc.fixture_lockfile()
        entry = document["packages"][f"node_modules/{kvc.FIXTURE_PACKAGE}"]
        self.assertEqual(entry["version"], kvc.FIXTURE_VERSION)
        self.assertNotIn("dev", entry)  # production, not dev-only
        self.assertEqual(kvc.AUDIT_FLAGS,
                         ["--package-lock-only", "--omit=dev",
                          "--audit-level=high"])  # same flags as the gate


if __name__ == "__main__":
    unittest.main()
