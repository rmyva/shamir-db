import json
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[3]
GUIDE = ROOT / "docs" / "guide-docs" / "guide"
NODE_MANIFEST = ROOT / "crates" / "client" / "shamir-client-node" / "package.json"
WORKFLOWS = ROOT / ".github" / "workflows"
POLICY = ROOT / "docs" / "guide-docs" / "COMPATIBILITY_POLICY.md"
# An import in either quote, or a label that calls the Node package by the old
# name. The Rust crate keeps `shamir-client`.
OLD_IMPORT = re.compile(
    r"""(?:require\(|from |import\()['"]shamir-client['"]|Node(?:\.js)? `shamir-client`"""
)


class Extract(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = pathlib.Path(temp.name)

    def run_on(self, out, text=None, page=None):
        if page is None:
            page = self.dir / "page.md"
            page.write_text(text, encoding="utf-8")
        done = subprocess.run(
            [sys.executable, "-I", str(HERE / "extract.py"), str(self.dir / out), str(page)],
            capture_output=True,
            text=True,
        )
        code = (self.dir / out).read_text(encoding="utf-8") if done.returncode == 0 else ""
        return done, code

    def test_javascript_shares_requires_and_declares_free_values(self):
        _, code = self.run_on(
            "out.mjs",
            "<!-- js-declare kid: string -->\n"
            "```js\nconst { Batch } = require('@shamir/client');\n```\n"
            "```js\nconst { UnknownServerError } = require('@shamir/client-node');\nuse(kid);\n```\n"
            "```ts\nnotJavaScript();\n```\n",
        )
        self.assertIn("import { Batch } from '@shamir/client';", code)
        self.assertIn("import { ShamirClient, UnknownServerError } from '@shamir/client-node';", code)
        self.assertIn(" * @param {string} kid\n", code)
        self.assertIn("function example0(client, kid)", code)
        self.assertNotIn("require(", code)
        self.assertNotIn("example1", code)
        self.assertNotIn("notJavaScript", code)

    def test_rust_shares_imports_without_importing_a_name_twice(self):
        _, code = self.run_on(
            "out.rs",
            "<!-- rust-declare pin: [u8; 32] -->\n"
            "```rust\nuse shamir_client::{Client, ConnectOptions};\none();\n```\n"
            "1. item\n\n   ```rust\n   use shamir_client::ConnectOptions;\n   two();\n   ```\n",
        )
        self.assertEqual(code.count("pub use shamir_client::ConnectOptions;"), 1)
        self.assertEqual(code.count("pub use shamir_client::Client;"), 1)
        self.assertEqual(code.count("pub async fn run(client: Client, pin: [u8; 32])"), 2)
        self.assertIn("two();", code)

    def test_rust_refuses_one_name_from_two_paths(self):
        done, _ = self.run_on("out.rs", "```rust\nuse a::Query;\n```\n```rust\nuse b::Query;\n```\n")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("two paths", done.stderr)

    def test_a_page_without_a_block_of_the_language_fails(self):
        for out in ("out.ts", "out.mjs", "out.rs"):
            done, _ = self.run_on(out, "```text\nprose\n```\n")
            self.assertNotEqual(done.returncode, 0, out)
            self.assertIn("example", done.stderr)

    def test_the_old_binding_name_is_refused(self):
        done, code = self.run_on(
            "out.mjs",
            "```js\nconst { ShamirClient } = require('shamir-client');\nuse(client);\n```\n",
        )
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("@shamir/client-node", done.stderr)
        self.assertNotIn("use(client);", code)

    def test_the_node_manifest_uses_the_scoped_name(self):
        manifest = json.loads(NODE_MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(
            manifest["name"],
            "@shamir/client-node",
            "the Node binding must be the scoped @shamir/client-node, not shamir-client",
        )

    def test_the_old_npm_name_is_gone_from_workflows_and_the_guide(self):
        offenders = sorted(
            str(path.relative_to(ROOT))
            for path in [*WORKFLOWS.glob("*.yml"), *GUIDE.rglob("*.md"), POLICY]
            if OLD_IMPORT.search(path.read_text(encoding="utf-8"))
        )
        self.assertEqual(
            offenders,
            [],
            "files still importing the old 'shamir-client' npm name (use @shamir/client-node)",
        )

    def test_the_node_raw_tarball_name_follows_the_scoped_package(self):
        ci = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
        # `npm pack` of @shamir/client-node strips the scope: shamir-client-node-<v>.tgz.
        self.assertNotIn(
            "shamir-client-0.1.0.tgz",
            ci,
            "the Node raw tarball is named for @shamir/client-node",
        )
        self.assertIn("shamir-client-node-0.1.0.tgz", ci)

    def test_the_ts_raw_pack_filename_is_unaffected(self):
        # @shamir/client also packs scope-stripped as shamir-client-<v>.tgz.
        ci = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
        # `npm pack` prints the name: a new version needs no change here.
        self.assertIn('npm install "$RUNNER_TEMP/client-ts/$tarball"', ci)
        packaging = (WORKFLOWS / "package-artifacts.yml").read_text(encoding="utf-8")
        self.assertIn("mv shamir-client-*.tgz", packaging)

    def test_the_client_guides_extract(self):
        for out, page in (("out.mjs", "node-client.md"), ("out.rs", "rust-client.md")):
            done, _ = self.run_on(out, page=GUIDE / page)
            self.assertEqual(done.returncode, 0, done.stderr)


if __name__ == "__main__":
    unittest.main()
