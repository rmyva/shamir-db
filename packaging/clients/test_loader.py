"""The shipped Node loader asks for no package by name."""

import re
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from loader import strip_loader  # noqa: E402

BINDING = HERE.parents[1] / "crates" / "client" / "shamir-client-node"


class LoaderTests(unittest.TestCase):
    def setUp(self):
        self.source = (BINDING / "native" / "index.js").read_text(encoding="utf-8")

    def test_only_node_builtins_and_local_files_are_required(self):
        names = re.findall(r"""require(?:\.resolve)?\(\s*['"]([^'"]+)['"]""", self.source)
        self.assertIn("./shamir-client.win32-x64-msvc.node", names)
        foreign = [n for n in names if n not in ("fs", "child_process") and not n.startswith("./")]
        self.assertEqual(foreign, [])
        self.assertNotRegex(self.source, r"""['"]shamir-client-""")

    def test_committed_loader_is_already_processed(self):
        self.assertEqual(strip_loader(self.source), self.source)

    def test_changed_generator_shape_fails(self):
        with self.assertRaises(ValueError):
            strip_loader(self.source + "require('shamir-client-new-shape')\n")

    def test_both_builds_run_the_step(self):
        package = (BINDING / "package.json").read_text(encoding="utf-8")
        self.assertEqual(package.count("packaging/clients/loader.py native/index.js"), 2)


if __name__ == "__main__":
    unittest.main()
