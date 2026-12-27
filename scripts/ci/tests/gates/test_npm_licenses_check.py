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
import shutil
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
STEP_START_RE = re.compile(r"^\s*-\s+(?:uses|run|name|if|with|env|id):")
LOCAL_REF_RE = re.compile(
    r"uses:\s*\./\.github/(workflows|actions)/([\w./-]+)")
RELEASE_REL = ".github/workflows/release.yml"
# Exact effective step-level `if:` guard; a trailing comment is allowed,
# but a guard mentioned in a comment alone, an `|| true` variant or a
# nested `with:` input never match.
GUARD_IF_RE = re.compile(
    r"^if:\s*(?:\$\{\{\s*)?github\.ref_type\s*!=\s*['\"]tag['\"]"
    r"\s*(?:\}\})?(?:\s*#.*)?$")
# Exact guarded cache input: `cache: ${{ github.ref_type != 'tag' &&
# '<manager>' || '' }}` — any other expression restores unguarded.
GUARD_TERNARY_RE = re.compile(
    r"^\$\{\{\s*github\.ref_type\s*!=\s*['\"]tag['\"]\s*&&\s*"
    r"['\"][\w.-]+['\"]\s*\|\|\s*['\"]{2}\s*\}\}(?:\s*#.*)?$")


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


def ends_on_its_line(lines, j, key_indent):
    """False when the value of line ``j`` continues on a deeper line: YAML
    folds it into the condition."""
    follow = next((line for line in lines[j + 1:]
                   if line.strip() and not line.lstrip().startswith("#")), "")
    return len(follow) - len(follow.lstrip()) <= key_indent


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
        dash_indent = len(lines[start]) - len(lines[start].lstrip())
        # The guard must be a key of the STEP itself: indented exactly at
        # the dash + 2. A nested `with:` `if:` (deeper) never counts.
        guarded = any(
            len(lines[j]) - len(lines[j].lstrip()) == dash_indent + 2 and
            GUARD_IF_RE.match(lines[j].strip()) and
            ends_on_its_line(lines, j, dash_indent + 2)
            for j in range(start + 1, end))
        # A step may begin with `- if:`; its own first line is then the
        # guard (or not) at the dash.
        if not guarded and start != i:
            guarded = bool(GUARD_IF_RE.match(
                lines[start].lstrip().removeprefix("- ").strip())) and \
                ends_on_its_line(lines, start, dash_indent + 2)
        if input_match and not guarded:
            guarded = bool(GUARD_TERNARY_RE.match(
                input_match.group(1).strip()))
        found.append((i + 1, guarded))
    return found


def read_local(root, rel):
    """Text of a local workflow (`.yml`/`.yaml`) or composite action."""
    if not rel.endswith((".yml", ".yaml")):
        candidates = [root / f"{rel}.yml", root / f"{rel}.yaml",
                      root / rel / "action.yml", root / rel / "action.yaml"]
    else:
        candidates = [root / rel, root / rel / "action.yml",
                      root / rel / "action.yaml"]
    for candidate in candidates:
        if candidate.is_file():
            return candidate.read_text(encoding="utf-8")
    return None


def push_trigger(text):
    """'tag' | 'push' (unrestricted push) | None from a workflow's `on:`."""
    parts = re.split(r"(?m)^['\"]?on['\"]?:(?=\s|$)", text, maxsplit=1)
    if len(parts) != 2:
        return None
    lines = parts[1].splitlines()
    head = lines[0].split("#", 1)[0].strip() if lines else ""
    if head:  # inline list or scalar: `on: [push]`, `on: push`
        return "push" if re.search(r"\b['\"]?push['\"]?\b", head) else None
    entries = []  # (indent, key) in file order; list items and comments skipped
    for line in lines[1:]:
        if not line.strip() or line.lstrip().startswith("#"):
            pass
        elif not line[0].isspace():
            break  # the next top-level key ends the `on:` block
        else:
            match = re.match(r"(\s+)(['\"]?[\w-]+['\"]?):\s*(.*)$", line)
            if match:
                entries.append((len(match.group(1)),
                                match.group(2).strip("'\"")))

    def children(index):
        """Keys belonging to entries[index] until its next sibling."""
        indent = entries[index][0]
        result = []
        for j in range(index + 1, len(entries)):
            if entries[j][0] <= indent:
                break
            if entries[j][0] == indent + 2:
                result.append(entries[j][1])
        return result

    for index, (indent, key) in enumerate(entries):
        if key != "push":
            continue
        child_keys = children(index)
        if not child_keys:
            return "push"  # `push:` with no children: unrestricted
        if "tags" in child_keys:
            return "tag"
        if "tags-ignore" in child_keys:
            return "push"  # every tag outside the ignored patterns
        if "branches" in child_keys or "branches-ignore" in child_keys:
            return None  # a branches-only push never runs on a tag
        return "push"  # a filter such as `paths:` still covers tags
    # Block list form: `on:\n  - push` (or without push: no push trigger).
    # With mapping keys, a `- push` line is a list value, not a trigger.
    for line in [] if entries else lines[1:]:
        if line.strip() and not line[0].isspace():
            break
        if re.match(r"\s*-\s*['\"]?push['\"]?\s*$", line.split("#", 1)[0]):
            return "push"
    return None


def tag_reachable(root):
    """{rel: text} for push- or tag-triggered workflows + local refs."""
    reachable = {}
    pending = set()
    wf_dir = root / ".github/workflows"
    if wf_dir.is_dir():
        for path in sorted(list(wf_dir.glob("*.yml")) +
                           list(wf_dir.glob("*.yaml"))):
            if push_trigger(path.read_text(encoding="utf-8")):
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
            ref = f".github/{kind}/{name}".rstrip(".")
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

    def test_list_value_named_push_is_not_a_push_trigger(self):
        # A dispatch input may offer "push" as a choice (fuzz-nightly.yml).
        body = ("on:\n  workflow_dispatch:\n    inputs:\n      target:\n"
                "        options:\n          - push\njobs: {}\n")
        self.assertIsNone(push_trigger(body))
        self.assertEqual(push_trigger("on:\n  - push\njobs: {}\n"), "push")

    def test_fixture_guarded_cache_passes(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                f"        if: {GUARD}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_expression_wrapped_guard_passes(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                "        if: ${{ github.ref_type != 'tag' }}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_guard_mentioned_only_in_a_comment_fails(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                f"        # if: {GUARD}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_guard_with_or_true_is_not_a_guard(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                f"        if: {GUARD} || true\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_guard_continued_on_the_next_line_is_not_a_guard(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                f"        if: {GUARD}\n"
                "          || true\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_pushes_that_still_reach_a_tag_are_scanned(self):
        steps = ("jobs:\n  b:\n    steps:\n"
                 "      - uses: Swatinem/rust-cache@v2\n")
        for trigger in (
                "on:\n  push:\n    branches: [main]\n"
                "    tags-ignore: ['nightly*']\n",
                "on:\n  - push # all pushes\n"):
            with self.subTest(trigger=trigger), \
                    tempfile.TemporaryDirectory() as tmp:
                write(tmp, RELEASE_REL, trigger + steps)
                self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_nested_input_guard_is_not_a_guard(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n"
                "        with:\n"
                "          prefix-key: ${{ github.ref_type != 'tag' }}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_exact_cache_input_ternary_passes(self):
        steps = "      - uses: actions/setup-node@v4\n" \
                "        with:\n" \
                "          cache: ${{ github.ref_type != 'tag' " \
                "&& 'npm' || '' }}\n"
        body = "on:\n  push:\n    tags:\n      - 'v*'\n" \
               "jobs:\n  b:\n    steps:\n" + steps
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_wrong_cache_input_ternary_fails(self):
        steps = "      - uses: actions/setup-node@v4\n" \
                "        with:\n" \
                "          cache: ${{ github.ref_type != 'tag' " \
                "|| 'npm' }}\n"
        body = "on:\n  push:\n    tags:\n      - 'v*'\n" \
               "jobs:\n  b:\n    steps:\n" + steps
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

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

    def test_fixture_nested_with_if_is_not_a_guard(self):
        # An `if:` nested inside `with:` is a step input, not a condition:
        # the cache input below stays unguarded.
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: actions/setup-node@v4\n"
                "        with:\n"
                f"          if: {GUARD}\n"
                "          cache: npm\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_step_beginning_with_if_is_seen(self):
        # `- if:` as the step's first key must own the guard, not inherit
        # the previous step's.
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - run: echo one\n"
                "      - if: ${{ github.ref_type != 'tag' }}\n"
                "        uses: Swatinem/rust-cache@v2\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_unrestricted_push_with_pull_request_branches_sibling(self):
        # `pull_request: branches:` must not scope into the childless
        # `push:` sibling: the push is unrestricted, the cache is reachable.
        body = ("on:\n"
                "  push:\n"
                "  pull_request:\n"
                "    branches:\n      - master\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, ".github/workflows/any.yml", body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_yaml_extension_is_also_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, ".github/workflows/rel.yaml",
                  "on:\n  push:\n    tags:\n      - 'v*'\n"
                  "jobs:\n  b:\n    steps:\n"
                  "      - uses: Swatinem/rust-cache@v2\n")
            write(tmp, RELEASE_REL,
                  "on:\n  push:\n    tags:\n      - 'v*'\n"
                  "jobs:\n  b:\n    steps:\n"
                  "      - uses: ./.github/actions/helper\n")
            write(tmp, ".github/actions/helper/action.yaml",
                  "name: helper\nruns:\n  using: composite\n  steps:\n"
                  "    - uses: Swatinem/rust-cache@v2\n")
            violations = unguarded_tag_caches(Path(tmp))
        self.assertEqual(len(violations), 2)
        self.assertTrue(any("rel.yaml" in v for v in violations))
        self.assertTrue(any(".github/actions/helper" in v for v in violations))

    def test_fixture_cache_save_only_is_not_a_restore(self):
        body = ("on:\n  push:\n    tags:\n      - 'v*'\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: actions/cache/save@v4\n        with: {}\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, RELEASE_REL, body)
            self.assertEqual(unguarded_tag_caches(Path(tmp)), [])

    def test_fixture_unrestricted_push_list_is_reachable_and_reported(self):
        # `on: [push]` runs on tag pushes too: its caches must be guarded.
        body = ("on: [push]\njobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, ".github/workflows/any.yml", body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_unrestricted_push_mapping_is_reachable_and_reported(self):
        body = ("on:\n  push:\n"
                "jobs:\n  b:\n    steps:\n"
                "      - uses: Swatinem/rust-cache@v2\n")
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, ".github/workflows/any.yml", body)
            self.assertEqual(len(unguarded_tag_caches(Path(tmp))), 1)

    def test_fixture_branch_only_push_is_out_of_reach(self):
        # A branches-only push never runs on a tag: no guard needed there.
        body = ("on:\n  push:\n    branches:\n      - master\n"
                "jobs:\n  b:\n    steps:\n"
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

    Classification is exercised at the mocked subprocess boundary; the
    action's own bash run block is executed against a stub npm below.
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

    def test_critical_severity_is_treated_as_the_fixture_advisory(self):
        # The gate accepts high and critical alike; the boundary's upper
        # tier must also read as a detection.
        document = {"vulnerabilities": {kvc.FIXTURE_PACKAGE:
                                        {"severity": "critical"}}}
        code, out, _ = self.run_check(1, json.dumps(document))
        self.assertEqual(code, 0)
        self.assertIn("PASSED", out)
        self.assertIn("advisory", out)

    def test_moderate_severity_is_not_treated_as_the_fixture_advisory(self):
        # Immediately below the high threshold: moderate must not pass,
        # mirroring the low case on the other side of the boundary.
        document = {"vulnerabilities": {kvc.FIXTURE_PACKAGE:
                                        {"severity": "moderate"}}}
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

    def test_network_failure_fails_closed_distinct_from_an_advisory(self):
        document = {"error": {"code": "ENOTFOUND",
                              "summary": "getaddrinfo ENOTFOUND "
                                         "registry.npmjs.org"}}
        code, out, err = self.run_check(1, json.dumps(document))
        self.assertEqual(code, 1)
        self.assertIn("network failure", err)
        self.assertNotIn("unexpected", err)  # distinct from a broken audit
        self.assertNotIn("PASSED", out + err)

    def test_unexpected_npm_failure_fails_the_check(self):
        code, _, err = self.run_check(2, "not json")
        self.assertEqual(code, 1)
        self.assertIn("unexpected", err)

    def test_missing_npm_fails_closed(self):
        with mock.patch.object(kvc.shutil, "which", return_value=None):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), \
                    contextlib.redirect_stderr(err):
                code = kvc.main([])
        self.assertEqual(code, 1)
        self.assertIn("npm is not available", err.getvalue())
        self.assertNotIn("PASSED", out.getvalue() + err.getvalue())

    def test_timeout_fails_closed(self):
        with mock.patch.object(kvc.shutil, "which",
                               return_value="/usr/bin/npm"), \
                mock.patch.object(kvc.subprocess, "run",
                                  side_effect=subprocess.TimeoutExpired(
                                      "npm", 300)):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), \
                    contextlib.redirect_stderr(err):
                code = kvc.main([])
        self.assertEqual(code, 1)
        self.assertIn("network failure", err.getvalue())
        self.assertNotIn("PASSED", out.getvalue() + err.getvalue())

    def test_fixture_lockfile_pins_a_vulnerable_production_dependency(self):
        document = kvc.fixture_lockfile()
        entry = document["packages"][f"node_modules/{kvc.FIXTURE_PACKAGE}"]
        self.assertEqual(entry["version"], kvc.FIXTURE_VERSION)
        self.assertNotIn("dev", entry)  # production, not dev-only
        self.assertEqual(kvc.AUDIT_FLAGS,
                         ["--package-lock-only", "--omit=dev",
                          "--audit-level=high"])  # same flags as the gate


def action_audit_run_block():
    """The exact `run:` block of the production npm audit step."""
    action = (REPO / ".github/actions/gates/dependency-audit/action.yml"
              ).read_text(encoding="utf-8")
    _, _, rest = action.partition("name: npm audit")
    lines = rest.splitlines()
    start = next(i for i, line in enumerate(lines)
                 if line.strip() == "run: |")
    indent = len(lines[start + 1]) - len(lines[start + 1].lstrip())
    block = []
    for line in lines[start + 1:]:
        if line.strip() and not line.startswith(" " * indent):
            break
        block.append(line[indent:] if line.strip() else "")
    return "\n".join(block) + "\n"


STUB_NPM = """#!/usr/bin/env bash
# Stub npm: fails the first STUB_FAIL_PROD production audits (--omit=dev)
# and the full report when STUB_FAIL_REPORT=1; otherwise exits green.
state="$(dirname "$0")/prod_calls"
count=0
[ -f "$state" ] && count="$(cat "$state")"
case " $* " in
  *" --omit=dev "*)
    echo "$((count + 1))" > "$state"
    if [ "${count:-0}" -lt "${STUB_FAIL_PROD:-0}" ]; then
      echo 'stub production advisory' >&2
      exit 1
    fi
    ;;
  *)
    if [ "${STUB_FAIL_REPORT:-0}" = "1" ]; then
      echo 'stub dev advisories found' >&2
      exit 1
    fi
    ;;
esac
exit 0
"""


class ActionPropagationTests(unittest.TestCase):
    """The actual audit run block: a production finding blocks the job.

    The real bash run block extracted from action.yml is executed with a
    stub npm first in PATH, against dummy lockfile directories and a dummy
    step summary. No network, no real npm.
    """

    def run_block(self, env_extra):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            stub = bin_dir / "npm"
            stub.write_text(STUB_NPM, encoding="utf-8")
            stub.chmod(0o755)
            for name in ("crates/client/shamir-client-ts",
                         "crates/client/shamir-client-node", "website"):
                (root / name).mkdir(parents=True)
                (root / name / "package-lock.json").write_text(
                    json.dumps(kvc.fixture_lockfile()), encoding="utf-8")
            summary = root / "summary.md"
            env = {"PATH": os.pathsep.join(
                       [str(bin_dir), os.environ.get("PATH", "")]),
                   "GITHUB_STEP_SUMMARY": str(summary),
                   **env_extra}
            script = root / "audit_block.sh"
            script.write_text(action_audit_run_block(), encoding="utf-8")
            completed = subprocess.run(
                ["bash", script.as_posix()],
                cwd=str(root), env=env, capture_output=True, text=True)
            calls = bin_dir / "prod_calls"
            prod_calls = int(calls.read_text(encoding="utf-8")) \
                if calls.is_file() else 0
            summary_text = summary.read_text(encoding="utf-8") \
                if summary.is_file() else ""
        return (completed.returncode, completed.stdout, completed.stderr,
                summary_text, prod_calls)

    @unittest.skipIf(shutil.which("bash") is None, "bash unavailable")
    def test_one_production_failure_then_green_still_blocks_the_job(self):
        # Red on a run block that lost the status: the first production
        # audit fails (the stub's advisory), the later two are green, yet
        # the block must still exit nonzero.
        code, out, err, summary, prod_calls = self.run_block(
            {"STUB_FAIL_PROD": "1"})
        self.assertNotEqual(code, 0)
        self.assertEqual(prod_calls, 3)  # all three dirs were audited
        self.assertIn("stub production advisory", out + err)
        self.assertIn("npm audit", summary)

    @unittest.skipIf(shutil.which("bash") is None, "bash unavailable")
    def test_dev_only_failure_is_reported_but_nonblocking(self):
        code, out, err, summary, prod_calls = self.run_block(
            {"STUB_FAIL_REPORT": "1"})
        self.assertEqual(code, 0)
        self.assertEqual(prod_calls, 3)  # production audits stay green
        # The report branch is redirected into the step summary, so the
        # dev-only failure surfaces there, not on the step log.
        self.assertIn("stub dev advisories found", summary)
        self.assertIn("npm audit", summary)

    @unittest.skipIf(shutil.which("bash") is None, "bash unavailable")
    def test_all_green_passes_the_block(self):
        code, out, err, _, prod_calls = self.run_block({})
        self.assertEqual(code, 0)
        self.assertEqual(prod_calls, 3)
        self.assertEqual(out + err, "")


if __name__ == "__main__":
    unittest.main()
