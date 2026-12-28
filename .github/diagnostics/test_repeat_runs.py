"""The repeat helper of the diagnostic workflows keeps logs and a total status."""
import contextlib
import io
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from repeat_runs import main

# Fails on the first call only: the marker file records that it has run.
FAIL_ONCE = """
import os, sys
if not os.path.exists(sys.argv[1]):
    open(sys.argv[1], "w").close()
    print("value=1")
    print("FAIL first")
    sys.exit(3)
print("value=2")
"""


def run(arguments, script, *script_args):
    output = io.StringIO()
    with contextlib.redirect_stdout(output):
        code = main([*arguments, "--", sys.executable, "-c", script, *script_args])
    return code, output.getvalue()


class RepeatRunsTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.prefix = os.path.join(self.directory.name, "log")

    def options(self, runs, *extra):
        return ["--runs", str(runs), "--log-prefix", self.prefix, *extra]

    def test_a_failure_does_not_stop_the_series_and_fails_it(self):
        marker = os.path.join(self.directory.name, "ran")
        code, output = run(self.options(2, "--require", "value=", "--on-failure", "FAIL"), FAIL_ONCE, marker)
        self.assertEqual(code, 1)
        self.assertIn("runs=2 failed=[1] without_measurement=[]", output)
        self.assertIn("FAIL first", output)
        with open(f"{self.prefix}-2.log", encoding="utf-8") as log:
            self.assertEqual(log.read(), "value=2\n")

    def test_a_green_run_without_a_measurement_fails(self):
        code, output = run(self.options(1, "--require", "value="), "print('nothing')")
        self.assertEqual(code, 1)
        self.assertIn("without_measurement=[1]", output)

    def test_every_marker_of_a_failed_run_is_shown_in_log_order(self):
        script = "import sys\nfor i in range(40, 0, -1): print('SQ8-PHASE', i); print('noise'); print('SQ8-PHASE same')\nsys.exit(1)"
        code, output = run(self.options(1, "--on-failure", "SQ8-PHASE"), script)
        self.assertEqual(code, 1)
        shown = [line for line in output.splitlines() if line.startswith("SQ8-PHASE")]
        expected = [line for i in range(40, 0, -1) for line in (f"SQ8-PHASE {i}", "SQ8-PHASE same")]
        self.assertEqual(shown, expected)
        self.assertNotIn("noise", output)

    def test_the_lines_behind_a_context_match_are_shown(self):
        script = "import sys\nprint('panicked at x'); print('first'); print('second'); print('third'); sys.exit(1)"
        code, output = run(self.options(1, "--context", "panicked at", "--after", "2"), script)
        self.assertIn("first\nsecond\n", output)
        self.assertNotIn("third", output)

    def test_a_command_that_cannot_start_fails_every_run(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            code = main([*self.options(2), "--", os.path.join(self.directory.name, "absent")])
        self.assertEqual(code, 1)
        self.assertIn("failed=[1, 2]", output.getvalue())


if __name__ == "__main__":
    unittest.main()
