"""Unit tests for the public API compatibility helper.

git, cargo and cargo-semver-checks are replaced by an injected runner; the
last test reads the workspace manifests and ``pub use`` lines of the tree.
"""

import contextlib
import io
import json
import os
import re
import sys
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "scripts" / "ci" / "gates" / "compiled"))

import semver_check as sc  # noqa: E402

BASE = "b" * 40
HEAD = "c" * 40
ALPHA = "0.1.0-alpha.1"


class Fake:
    """Answers the helper's commands; records every argv and environment."""

    def __init__(self, *, tags="", merge_base=BASE, versions=None, baseline=None, exits=None, errors=""):
        self.tags = tags
        self.merge_base = merge_base
        self.versions = versions or {"shamir-client": ALPHA, "shamir-sdk": ALPHA}
        self.baseline = self.versions if baseline is None else baseline
        self.exits = exits or {}
        self.errors = errors
        self.calls = []

    def __call__(self, argv, **kwargs):
        self.calls.append((argv, kwargs.get("env")))
        code, out = 0, ""
        if argv[:2] == ["git", "tag"]:
            out = self.tags
        elif argv[:2] == ["git", "merge-base"]:
            out = self.merge_base
        elif argv[:2] == ["git", "rev-parse"]:
            out = HEAD
        elif argv[:2] == ["cargo", "metadata"]:
            here = argv[-1] == os.path.join(".", "Cargo.toml")
            versions = self.versions if here else self.baseline
            out = json.dumps({"packages": [{"name": n, "version": v} for n, v in versions.items()]})
        elif argv[:2] == ["cargo", "semver-checks"]:
            name = argv[argv.index("-p") + 1]
            code = self.exits.get(name, 0)
            out = "--- failure function_missing in %s ---" % name if code else ""
        return SimpleNamespace(returncode=code, stdout=out, stderr=self.errors if code else "")

    def checks(self):
        return [(argv, env) for argv, env in self.calls if argv[:2] == ["cargo", "semver-checks"]]


def run(fake, packages="-p shamir-client -p shamir-sdk", event="pull_request"):
    """Return (exit status, stdout); the baseline export is stubbed."""
    out = io.StringIO()
    with mock.patch.object(sc, "export_tree", return_value="base-tree"), \
            mock.patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": ""}), \
            contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
        code = sc.main(["--event", event, "--packages=" + packages], run=fake)
    return code, out.getvalue()


class PolicyTests(unittest.TestCase):
    def test_only_versions_without_prerelease_suffix_are_strict(self):
        for version in ("0.1.0-alpha.1", "0.1.0-alpha.27", "1.0.0-rc.1+build"):
            self.assertFalse(sc.is_strict(version), version)
        for version in ("0.1.0", "1.2.3", "1.2.3+sha-5"):
            self.assertTrue(sc.is_strict(version), version)

    def test_alpha_forces_a_release_type_so_that_lints_run(self):
        argv = sc.check_command("shamir-sdk", ALPHA, "base-tree")
        self.assertEqual(argv[-2:], ["--release-type", "minor"])
        self.assertNotIn("--release-type", sc.check_command("shamir-sdk", "0.1.0", "base-tree"))

    def test_alpha_reports_breaking_changes_and_passes(self):
        code, out = run(Fake(exits={"shamir-client": 100}))
        self.assertEqual(code, 0)
        self.assertIn("`shamir-client` 0.1.0-alpha.1 (report only): **breaking changes**", out)
        self.assertIn("--- failure function_missing in shamir-client ---", out)
        self.assertIn("`shamir-sdk` 0.1.0-alpha.1 (report only): no breaking changes", out)

    def test_release_version_fails_on_breaking_changes(self):
        fake = Fake(versions={"shamir-client": "0.1.0", "shamir-sdk": "0.1.0"},
                    exits={"shamir-client": 100})
        code, out = run(fake)
        self.assertEqual(code, 1)
        self.assertIn("(strict): **breaking changes**", out)

    def test_tool_error_fails_even_for_alpha_and_other_crates_still_run(self):
        for status in (101, 1, -9):
            with self.subTest(status=status):
                fake = Fake(exits={"shamir-client": status})
                code, out = run(fake)
                self.assertEqual(code, 1)
                self.assertIn("**tool error**", out)
                self.assertEqual(len(fake.checks()), 2)

    def test_unresolvable_dependency_passes_for_alpha_and_fails_for_a_release(self):
        stderr = 'error: failed to select a version for the requirement `saa = "^5.6"`'
        code, out = run(Fake(exits={"shamir-client": 101}, errors=stderr))
        self.assertEqual(code, 0)
        self.assertIn("`shamir-client` 0.1.0-alpha.1 (report only): **not compared**", out)
        self.assertIn("`shamir-sdk` 0.1.0-alpha.1 (report only): no breaking changes", out)
        released = {"shamir-client": "0.1.0", "shamir-sdk": "0.1.0"}
        code, out = run(Fake(versions=released, exits={"shamir-client": 101}, errors=stderr))
        self.assertEqual(code, 1)
        self.assertIn("**tool error**", out)

    def test_tool_resolves_offline_after_locked_fetch_of_both_trees(self):
        fake = Fake()
        run(fake)
        commands = [argv for argv, _ in fake.calls]
        first_check = commands.index(fake.checks()[0][0])
        fetched = [argv[-1] for argv in commands[:first_check] if argv[:3] == ["cargo", "fetch", "--locked"]]
        self.assertEqual(fetched, [os.path.join(tree, "Cargo.toml") for tree in (".", "base-tree")])
        self.assertTrue(all(env["CARGO_NET_OFFLINE"] == "true" for _, env in fake.checks()))

    def test_crate_missing_from_baseline_is_not_checked(self):
        fake = Fake(baseline={"shamir-client": ALPHA})
        code, out = run(fake)
        self.assertEqual(code, 0)
        self.assertIn("not in the baseline", out)
        self.assertEqual(len(fake.checks()), 1)

    def test_private_selection_runs_no_command(self):
        fake = Fake()
        code, out = run(fake, packages="-p shamir-server -p shamir-e2e")
        self.assertEqual((code, fake.calls), (0, []))
        self.assertIn("No public API crate selected", out)


class BaselineTests(unittest.TestCase):
    def test_newest_release_tag_follows_semver_precedence(self):
        tags = ["v0.1.0-alpha.9", "v0.1.0-alpha.10", "v0.1.0-alpha.2"]
        self.assertEqual(sc.newest_release_tag(tags), "v0.1.0-alpha.10")
        self.assertEqual(sc.newest_release_tag(tags + ["v0.1.0"]), "v0.1.0")
        self.assertIsNone(sc.newest_release_tag(["backup/pre-rewrite", "v1", "vnext"]))

    def test_release_tag_wins_over_the_merge_base(self):
        rev, description = sc.select_baseline("pull_request", "", Fake(tags="v0.1.0-alpha.1\n"))
        self.assertEqual((rev, description), ("refs/tags/v0.1.0-alpha.1", "release tag v0.1.0-alpha.1"))

    def test_without_a_tag_the_event_decides(self):
        self.assertEqual(sc.select_baseline("pull_request", "", Fake())[0], BASE)
        self.assertEqual(sc.select_baseline("push", "a" * 40, Fake())[0], "a" * 40)
        self.assertEqual(sc.select_baseline("workflow_dispatch", "", Fake(merge_base=HEAD))[0], "HEAD^")
        for before in ("", "0" * 40):
            with self.assertRaises(RuntimeError):
                sc.select_baseline("push", before, Fake())


class CrateListTests(unittest.TestCase):
    def test_connect_selection_includes_only_shamir_client(self):
        # `shamir-connect` is `publish = false`: it is not a semver-gated
        # public API crate even when the matrix selects it, because the
        # native Rust client consumes `server::rest_nonce` internally and
        # the shared-only API stays reachable via `shamir-client` re-exports.
        self.assertEqual(
            sc.selected_crates("-p shamir-connect -p shamir-client"),
            ["shamir-client"],
        )

    def test_list_covers_every_reexported_library_crate(self):
        # The only `shamir-connect` re-exports intentionally outside the
        # semver gate: three targeted paths in `shamir-client` (key login
        # authority rule, user public key, push envelope). Coverage for all
        # other reexports is unchanged.
        client_connect_reexports = {
            "shamir_connect::common::key_login::canonical_authority",
            "shamir_connect::common::credential::UserPublicKey",
            "shamir_connect::common::push_envelope::{PushEnvelope, PushKind}",
        }
        manifests = {}
        for path in ROOT.glob("crates/*/*/Cargo.toml"):
            data = tomllib.loads(path.read_text(encoding="utf-8"))
            manifests[data["package"]["name"]] = (path.parent, data.get("lib", {}).get("proc-macro", False))
        for name in sc.PUBLIC_API_CRATES:
            self.assertIn(name, manifests)
            directory, proc_macro = manifests[name]
            self.assertFalse(proc_macro, name)
            for source in directory.glob("src/**/*.rs"):
                for crate, tail in re.findall(
                    r"(?m)^\s*pub use (?:::)?(shamir_\w+)([^\r\n;]*)", source.read_text(encoding="utf-8")
                ):
                    if source == manifests["shamir-client"][0] / "src" / "lib.rs" and crate + tail.strip() in client_connect_reexports:
                        continue
                    target = crate.replace("_", "-")
                    if not manifests[target][1]:
                        self.assertIn(target, sc.PUBLIC_API_CRATES, "%s re-exports it" % source)


if __name__ == "__main__":
    unittest.main()
