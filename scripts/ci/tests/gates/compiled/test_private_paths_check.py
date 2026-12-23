"""unittest suite for scripts/ci/gates/compiled/private_paths_check.py."""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "gates" / "compiled"))

import private_paths_check as check  # noqa: E402


class FindTest(unittest.TestCase):
    def test_private_paths_are_found(self):
        for text in (
            r"see D:\dev\project\file.rs",
            "see D:/dev/project",
            "cd /d/dev/project && make",
            "cd /mnt/c/dev/project",
            r'"C:\\Users\\somebody\\AppData"',
            "C:/Users/somebody/notes.txt",
            r"E:\system_cache\log.txt",
        ):
            with self.subTest(text=text):
                self.assertEqual([number for number, _ in check.find(text)], [1])

    def test_other_paths_are_not(self):
        for text in (
            "crates/dev/x",
            "/dev/null and /dev/shm/x",
            "https://example.org/d/dev/x",
            r"C:\Users\runner\work",
            "C:/Users/me/secret.txt",
            "C:/Users/<operator>/.aws",
            "$REPO/dev/x and ../d/dev/x",
            r"C:\ProgramData\shamir",
        ):
            with self.subTest(text=text):
                self.assertEqual(check.find(text), [])

    def test_the_line_is_reported_without_the_path(self):
        with tempfile.TemporaryDirectory() as root:
            Path(root, "a.md").write_text("ok\nD:/dev/project\n", encoding="utf-8")
            Path(root, "b.bin").write_bytes(b"\0D:/dev/project")
            names = ["a.md", "b.bin", "gone.md"]
            self.assertEqual(check.scan(Path(root), names), ["a.md:2"])


class RepositoryTest(unittest.TestCase):
    def test_no_tracked_file_holds_one(self):
        self.assertEqual(check.scan(check.ROOT, check.tracked(check.ROOT)), [])


if __name__ == "__main__":
    unittest.main()
