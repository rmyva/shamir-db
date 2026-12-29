"""Deterministic regression tests for the release publication gate."""

import hashlib
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_publication_check as gate  # noqa: E402


class PublicationGateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name) / "artifacts"
        self.root.mkdir()
        self.signatures = self.root / "signatures"
        self.tag = "v1.2.3-rc.1"
        self.revision = "0123456789abcdef"
        self.archives = {}
        names = gate.expected_archives(self.tag)
        for name in sorted(names):
            directory = self.root / ("binary" if name.startswith("shamir-server") else "client")
            directory.mkdir(exist_ok=True)
            path = directory / name
            path.write_bytes((name + " fixture").encode())
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            path.with_name(name + ".sha256").write_text(digest + "  " + name + "\n", encoding="ascii")
            # One artifact holds all signatures, apart from the archives.
            self.signatures.mkdir(exist_ok=True)
            (self.signatures / (name + ".bundle")).write_text("sigstore fixture", encoding="ascii")
            if name.startswith(("shamir-client-bundle-", "shamir-client-ts-", "shamir-client-node-")):
                path.with_name(name + ".release-meta").write_text(
                    "tag={}\nrevision={}\n".format(self.tag, self.revision), encoding="utf-8")
            self.archives[name] = path

    def tearDown(self):
        self.temp.cleanup()

    @mock.patch.object(gate.subprocess, "run")
    def test_valid_six_archives_verify_identity_and_issuer(self, run):
        self.assertEqual(len(gate.validate(self.root, self.tag, self.revision)), 6)
        self.assertEqual(run.call_count, 6)
        for call in run.call_args_list:
            command = call.args[0]
            self.assertEqual(command[0:2], ["cosign", "verify-blob"])
            self.assertIn(gate.IDENTITY.format(self.tag), command)
            self.assertIn(gate.ISSUER, command)
            self.assertIn("--certificate-identity", command)
            self.assertIn("--certificate-oidc-issuer", command)

    @mock.patch.object(gate.subprocess, "run")
    def test_missing_and_unexpected_client_archives_fail(self, run):
        missing = self.archives["shamir-client-ts-{}.tgz".format(self.tag)]
        missing.unlink()
        with self.assertRaisesRegex(ValueError, "six-archive set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        self.assertEqual(run.call_count, 0)
        extra = self.root / "client" / "extra.zip"
        extra.write_bytes(b"unexpected")
        with self.assertRaisesRegex(ValueError, "six-archive set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        extra.unlink()
        extra = self.root / "client" / "shamir-client-ts-v9.9.9.tgz"
        extra.write_bytes(b"unexpected")
        with self.assertRaisesRegex(ValueError, "six-archive set mismatch"):
            gate.validate(self.root, self.tag, self.revision)

    @mock.patch.object(gate.subprocess, "run")
    def test_missing_and_duplicate_bundle_in_signature_directory_fail(self, run):
        name = next(n for n in self.archives if n.startswith("shamir-client-ts-"))
        bundle = self.signatures / (name + ".bundle")
        bundle.unlink()
        with self.assertRaisesRegex(ValueError, "sidecar set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        bundle.write_text("fixture", encoding="ascii")
        self.archives[name].with_name(bundle.name).write_text("duplicate", encoding="ascii")
        with self.assertRaisesRegex(ValueError, "sidecar set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        self.assertEqual(run.call_count, 0)

    @mock.patch.object(gate.subprocess, "run")
    def test_unrelated_extra_zip_alone_fails(self, run):
        extra = self.root / "client" / "extra.zip"
        extra.write_bytes(b"unexpected")
        with self.assertRaisesRegex(ValueError, "six-archive set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        self.assertEqual(run.call_count, 0)

    @mock.patch.object(gate.subprocess, "run")
    def test_orphan_checksum_and_missing_meta_fail(self, run):
        server = self.archives[next(n for n in self.archives if n.startswith("shamir-server-"))]
        (server.parent / "orphan.sha256").write_text("0" * 64 + "  orphan\n", encoding="ascii")
        with self.assertRaisesRegex(ValueError, "sidecar set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        (server.parent / "orphan.sha256").unlink()
        client = self.archives["shamir-client-bundle-{}.tar.gz".format(self.tag)]
        client.with_name(client.name + ".release-meta").unlink()
        with self.assertRaisesRegex(ValueError, "sidecar set mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        self.assertEqual(run.call_count, 0)

    @mock.patch.object(gate.subprocess, "run")
    def test_bad_client_digest_or_tag_or_revision_fails(self, run):
        client = self.archives["shamir-client-ts-{}.tgz".format(self.tag)]
        checksum = client.with_name(client.name + ".sha256")
        checksum.write_text("0" * 64 + "  " + client.name + "\n", encoding="ascii")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            gate.validate(self.root, self.tag, self.revision)
        digest = hashlib.sha256(client.read_bytes()).hexdigest()
        checksum.write_text(digest + "  " + client.name + "\n", encoding="ascii")
        client.with_name(client.name + ".release-meta").write_text(
            "tag=v0.0.0\nrevision={}\n".format(self.revision), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "release metadata"):
            gate.validate(self.root, self.tag, self.revision)
        self.assertEqual(run.call_count, 0)

    @mock.patch.object(gate.subprocess, "run", side_effect=gate.subprocess.CalledProcessError(1, "cosign"))
    def test_cosign_failure_blocks_gate(self, run):
        with self.assertRaises(gate.subprocess.CalledProcessError):
            gate.validate(self.root, self.tag, self.revision)
        run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
