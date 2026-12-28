"""What the manual and release workflows name must match what the repository holds."""
import os
import re
import tomllib
import unittest

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "../.."))


def read(path):
    with open(os.path.join(ROOT, path), encoding="utf-8") as handle:
        return handle.read()


class WorkflowInputsTest(unittest.TestCase):
    def test_every_performance_gate_key_is_registered(self):
        block = re.search(r'^WORKLOADS="\n(.*?)\n"$', read("scripts/bench/bench_gate.sh"), re.M | re.S)
        registered = {line.split(" = ")[0] for line in read("bench-iters.txt").splitlines()}
        keys = [entry.split("::", 1)[1] for entry in block.group(1).split()]
        self.assertEqual(len(keys), 9)
        self.assertEqual([key for key in keys if key not in registered], [])

    def test_the_hang_probe_looks_for_the_binary_of_the_tested_crate(self):
        workflow = read(".github/workflows/hnsw-recall-matrix.yml")
        package = tomllib.loads(read("crates/index/shamir-vector/Cargo.toml"))["package"]["name"]
        patterns = re.findall(r"pgrep -f '([^']+)'", workflow)
        self.assertEqual(len(patterns), 2)
        binary = package.replace("-", "_") + "-0123abcd quantized_graph_tests"
        for pattern in patterns:
            self.assertRegex(binary, pattern)

    def test_the_diagnostic_series_keep_their_status_and_logs(self):
        workflow = read(".github/workflows/hnsw-recall-matrix.yml")
        self.assertEqual(workflow.count("repeat_runs.py"), 7)
        self.assertNotIn("|| true", workflow)
        self.assertNotIn("exit 0\n", workflow)
        self.assertIn("name: hnsw-logs-${{ matrix.os }}", workflow)

    def test_the_macos_archive_is_started(self):
        workflow = read(".github/workflows/package-artifacts.yml")
        step = workflow.split("- name: Start the packaged server (macOS)")[1].split("- name:")[0]
        self.assertIn("if: matrix.target == 'aarch64-apple-darwin'", step)
        self.assertIn('"$run/unpacked/shamir-server" --config', step)
        self.assertIn('wait "$server"', step)


if __name__ == "__main__":
    unittest.main()
