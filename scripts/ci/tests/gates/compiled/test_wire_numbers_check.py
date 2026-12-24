import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "scripts" / "ci" / "gates" / "compiled"))

import wire_numbers_check as check  # noqa: E402


def dictionary(variants, reserved=None):
    entry = {"variants": [{"name": n} if i is None else {"name": n, "id": i} for n, i in variants]}
    if reserved is not None:
        entry["reserved"] = reserved
    return {"numbering": 1, "types": {"Op": entry}}


BASE = dictionary([("A", None), ("B", None)])


class WireNumbers(unittest.TestCase):
    def test_appending_passes(self):
        head = dictionary([("A", None), ("B", None), ("C", None)])
        self.assertEqual(check.compare(BASE, head), [])

    def test_removal_is_named(self):
        found = check.compare(BASE, dictionary([("A", None)]))
        self.assertEqual(found, ["Op: number 1 (B) was removed"])

    def test_insertion_reuses_a_number(self):
        head = dictionary([("A", None), ("C", None), ("B", None)])
        self.assertEqual(check.compare(BASE, head), ["Op: number 1 was B and now is C"])

    def test_retiring_passes_and_reuse_of_retired_fails(self):
        retired = dictionary([("A", 0)], [1])
        self.assertEqual(check.compare(BASE, retired), [])
        found = check.compare(retired, dictionary([("A", 0), ("C", 1)]))
        self.assertIn("Op: retired number 1 was freed", found)

    def test_base_without_numbering_checks_head_only(self):
        head = dictionary([("A", 3), ("B", 3)])
        self.assertEqual(check.compare({}, head), ["Op: number 3 is used by A, B"])

    def test_committed_dictionary_is_consistent(self):
        head = json.loads((ROOT / check.DICTIONARY).read_text(encoding="utf-8"))
        self.assertEqual(check.self_findings(head), [])


if __name__ == "__main__":
    unittest.main()
