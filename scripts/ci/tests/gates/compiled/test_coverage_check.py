import os
import sys
import tempfile
import unittest

ROOT = os.path.normpath(os.path.join(os.path.dirname(__file__), "../../../../.."))
sys.path.insert(0, os.path.join(ROOT, "scripts/ci/gates/compiled"))
sys.path.insert(0, os.path.join(ROOT, "scripts/ci/matrix"))

import checks  # noqa: E402
import coverage_check as cc  # noqa: E402

SOURCES = {
    "crates/a/Cargo.toml": "",
    "crates/a/src/lib.rs": "mod m;\n",
    "crates/a/src/m.rs": '#[cfg(test)]\n#[path = "../../b/src/tests/shared_tests.rs"]\nmod shared;\n',
    "crates/b/src/lib.rs": "#[cfg(test)]\n#[path = \"tests/shared_tests.rs\"]\nmod shared;\n",
    "crates/b/src/tests/shared_tests.rs": (
        '#[test]\nfn plain() { let _ = "}"; }\n'
        '#[cfg(feature = "extra")]\nmod gated {\n    #[tokio::test]\n    async fn needs_feature() {}\n}\n'
        '#[test]\n#[ignore]\nfn skipped() {}\n'
    ),
}


def package(root, name, kind="lib", dependencies=(), features=None):
    return {
        "name": name,
        "id": name,
        "manifest_path": os.path.join(root, f"crates/{name}/Cargo.toml"),
        "dependencies": list(dependencies),
        "features": features or {},
        "targets": [{"kind": [kind], "name": name,
                     "src_path": os.path.join(root, f"crates/{name}/src/lib.rs")}],
    }


class CoverageCheckTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = self.tmp.name
        for path, text in SOURCES.items():
            full = os.path.join(self.root, path)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w", encoding="utf-8") as stream:
                stream.write(text)
        uses = {"name": "b", "kind": "dev", "features": ["extra"], "uses_default_features": True}
        self.metadata = {"workspace_members": ["a", "b"], "packages": [
            package(self.root, "a", dependencies=[uses],
                    features={"default": ["extra"], "extra": []}),
            package(self.root, "b", features={"extra": []}),
        ]}

    def read(self, path):
        try:
            with open(os.path.join(self.root, path), encoding="utf-8") as stream:
                return stream.read()
        except OSError:
            return None

    def rows(self):
        return cc.compiled_tests(self.root, self.metadata, self.read)[0]

    def test_scan_follows_path_modules_and_keeps_their_gates(self):
        found = {(r[0], r[5]) for r in self.rows()}
        self.assertEqual(
            {(p, n) for p in ("a", "b") for n in ("plain", "needs_feature", "skipped")}, found)

    def test_a_lane_without_its_command_and_an_ignored_test_are_findings(self):
        findings = "\n".join(cc.lane_findings(self.metadata, self.rows(), ""))
        self.assertIn("lane lib is gone", findings)
        self.assertIn("plain runs in no CI job", findings)
        self.assertIn("skipped is #[ignore]", findings)

    def test_a_change_of_a_shared_test_file_must_select_every_compiler(self):
        edges = {"edge": [], "canary": []}
        findings = cc.selection_findings(
            self.metadata, self.rows(), self.root, edges, self.read, list(SOURCES))
        self.assertEqual(1, len(findings), findings)
        self.assertIn("does not run a lib test", findings[0])
        edges["edge"] = [{"paths": ["crates/b/src/tests/shared_tests.rs"], "crates": ["a"], "reason": "r"}]
        self.assertEqual([], cc.selection_findings(
            self.metadata, self.rows(), self.root, edges, self.read, list(SOURCES)))

    def test_features_come_from_the_selected_packages(self):
        self.assertIn("extra", cc.unified_features(self.metadata, ("a", "b"))["b"])
        self.assertNotIn("extra", cc.unified_features(self.metadata, ("b",))["b"])

    def test_a_repository_file_read_by_a_test_needs_an_edge(self):
        path = "crates/a/src/tests/read_tests.rs"
        text = 'const PAGE: &str = "../../../../docs/page.md";\n'
        os.makedirs(os.path.join(self.root, "docs"))
        with open(os.path.join(self.root, "docs/page.md"), "w", encoding="utf-8") as stream:
            stream.write("x")
        found = checks._runtime_reads(self.root, self.metadata, [], lambda _: text, [path])
        self.assertIn("a reads docs/page.md", found[0])
        edges = [{"paths": ["docs/page.md"], "crates": ["a"]}]
        self.assertEqual(
            [], checks._runtime_reads(self.root, self.metadata, edges, lambda _: text, [path]))

    def test_a_test_of_an_on_disk_store_must_be_serialised(self):
        row = ("shamir-db", "lib", "l", "src/tests/x_tests.rs", "tests::x_tests", "t", 1, (), False)
        read = lambda _: "BoxRepoFactory::fjall(path)"
        listed = 'filter = "package(shamir-db) and test(/(x_tests)::/)"\n'
        self.assertEqual([], cc.fsync_findings([row], read, listed))
        other = listed.replace("x_tests", "y_tests")
        self.assertEqual(1, len(cc.fsync_findings([row], read, other)))


if __name__ == "__main__":
    unittest.main()
