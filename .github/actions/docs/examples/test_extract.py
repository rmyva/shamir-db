import pathlib
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
GUIDE = HERE.parents[3] / "docs" / "guide-docs" / "guide"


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
            "```js\nconst { UnknownServerError } = require('shamir-client');\nuse(kid);\n```\n"
            "```ts\nnotJavaScript();\n```\n",
        )
        self.assertIn("import { Batch } from '@shamir/client';", code)
        self.assertIn("import { ShamirClient, UnknownServerError } from 'shamir-client';", code)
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

    def test_the_client_guides_extract(self):
        for out, page in (("out.mjs", "node-client.md"), ("out.rs", "rust-client.md")):
            done, _ = self.run_on(out, page=GUIDE / page)
            self.assertEqual(done.returncode, 0, done.stderr)


if __name__ == "__main__":
    unittest.main()
