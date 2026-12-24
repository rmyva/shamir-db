import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "../../../gates/compiled"))

import engine_handles_check as gate  # noqa: E402


class EngineHandlesTests(unittest.TestCase):
    def test_a_call_outside_the_family_is_found_and_inside_is_not(self):
        with tempfile.TemporaryDirectory() as root:
            for crate in ("server/shamir-server", "engine/shamir-engine"):
                os.makedirs(os.path.join(root, crate, "src"))
                with open(os.path.join(root, crate, "src/a.rs"), "w", encoding="utf-8") as stream:
                    stream.write("fn f(t: &T) { t.data_store(); }\n")
            scanned, found = gate.violations(root)
        self.assertEqual(2, scanned)
        self.assertEqual(1, len(found), found)
        self.assertIn("shamir-server", found[0])


if __name__ == "__main__":
    unittest.main()
