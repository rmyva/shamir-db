"""The shipped Node loader asks for no package by name."""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from loader import strip_loader  # noqa: E402

BINDING = HERE.parents[1] / "crates" / "client" / "shamir-client-node"


class LoaderTests(unittest.TestCase):
    def setUp(self):
        self.source = (BINDING / "native" / "index.js").read_text(encoding="utf-8")

    # Behavioral harness: executes the actual loader under Node in a vm
    # sandbox. CI-only (GitHub runners ship Node, and the provenance-test
    # jobs install it explicitly below); never runs on a developer machine,
    # per the repo's compile/build/test policy.
    #
    # The sandbox require() records every requested name, serves inert `fs`
    # and `child_process` stubs (any filesystem access throws) and rejects
    # every other specifier with MODULE_NOT_FOUND — exactly the shape a fresh
    # npm install without the binding sees. `process` is a representative
    # linux-x64 glibc environment with no NAPI_RS_* override, so the loader
    # must fall through to its explicit missing-binding error.
    HARNESS = r"""
'use strict'
const fs = require('node:fs')
const vm = require('node:vm')
const path = require('node:path')

const source = fs.readFileSync(process.argv[2], 'utf8')
const requested = []
const notFound = (spec) => {
  const err = new Error(`Cannot find module '${spec}'`)
  err.code = 'MODULE_NOT_FOUND'
  return err
}
const sandboxRequire = (spec) => {
  requested.push(spec)
  if (spec === 'fs') {
    return {
      readFileSync: () => {
        throw notFound('/usr/bin/ldd')
      },
    }
  }
  if (spec === 'child_process') {
    return {
      execSync: () => {
        throw new Error('execSync disabled in the sandbox')
      },
    }
  }
  throw notFound(spec)
}
sandboxRequire.resolve = (spec) => {
  requested.push(spec)
  throw notFound(spec)
}

const dirname = path.dirname(process.argv[2])
const context = vm.createContext({
  require: sandboxRequire,
  process: {
    platform: 'linux',
    arch: 'x64',
    env: {},
    config: { variables: {} },
    report: {
      getReport: () => ({
        header: {},
        sharedObjects: ['/lib/x86_64-linux-gnu/libc.so.6'],
      }),
    },
  },
  module: { exports: {} },
  exports: {},
  __filename: path.join(dirname, 'index.js'),
  __dirname: dirname,
  console,
})
let error = null
try {
  vm.runInContext(source, context, { filename: 'native/index.js' })
} catch (err) {
  error = err && typeof err.message === 'string' ? err.message : String(err)
}
process.stdout.write(JSON.stringify({ requested, error }))
"""

    def run_loader_in_node_sandbox(self):
        node = shutil.which("node")
        if node is None:
            self.skipTest("node not available")
        if not os.environ.get("CI"):
            self.skipTest("Node subprocesses run on CI only, not locally")
        with tempfile.TemporaryDirectory() as tmp:
            harness = Path(tmp) / "harness.cjs"
            harness.write_text(self.HARNESS, encoding="utf-8")
            proc = subprocess.run(
                [node, str(harness), str(BINDING / "native" / "index.js")],
                capture_output=True,
                text=True,
                timeout=120,
            )
        self.assertEqual(
            proc.returncode, 0, f"harness failed: {proc.stderr or proc.stdout}"
        )
        return json.loads(proc.stdout)

    def test_sandboxed_loader_never_names_a_platform_package(self):
        result = self.run_loader_in_node_sandbox()
        requested = result["requested"]
        bare = [
            name
            for name in requested
            if not name.startswith("./") and name not in ("fs", "child_process")
        ]
        self.assertEqual(bare, [], f"loader requested foreign modules: {bare}")
        packages = [n for n in requested if n.startswith("shamir-client-")]
        self.assertEqual(packages, [])
        self.assertNotIn("shamir-client-linux-x64-gnu", requested)

    def test_sandboxed_loader_reports_missing_binding_on_linux_x64(self):
        result = self.run_loader_in_node_sandbox()
        self.assertIn("Cannot find native binding of shamir-client for linux-x64", result["error"])
        self.assertIn("none is published", result["error"])

    def test_sandboxed_loader_attempts_the_local_linux_x64_path(self):
        result = self.run_loader_in_node_sandbox()
        self.assertIn("./shamir-client.linux-x64-gnu.node", result["requested"])
        self.assertIn("./shamir-client.wasi.cjs", result["requested"])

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
