"""Fixture coverage for client attachment provenance recording and verification."""

from __future__ import annotations

import importlib.util
import io
import json
import pathlib
import tarfile
import tempfile
import unittest

SOURCE = pathlib.Path(__file__).with_name("client_packages.py")
SPEC = importlib.util.spec_from_file_location("client_packages", SOURCE)
packages = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(packages)

RUST_MANIFEST = "tag=pr-7\nrevision=abc123\n"
TS_PACKAGE_JSON = b'{"name": "@shamir/client", "version": "0.1.0-alpha.1"}\n'
NODE_PACKAGE_JSON = b'{"name": "@shamir/client-node", "version": "0.1.0"}\n'
OLD_NODE_PACKAGE_JSON = b'{"name": "shamir-client", "version": "0.1.0"}\n'
NODE_LOADER = b"module.exports = require('./shamir-client.node');\n"
LIB_RS = b"pub fn placeholder() {}\n"


def write_tar(path: pathlib.Path, members: list[tuple[str, bytes]], prefix: str = "./") -> None:
    with tarfile.open(path, "w:gz") as archive:
        for name, data in members:
            info = tarfile.TarInfo(prefix + name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))


class ClientPackageTests(unittest.TestCase):
    def build(self, name: str, members: list[tuple[str, bytes]]) -> pathlib.Path:
        root = pathlib.Path(tempfile.mkdtemp())
        file = root / name
        write_tar(file, members)
        packages.record(file, "pr-7", "abc123")
        return file

    def rust_bundle(self, name: str = "shamir-client-bundle-pr-7.tar.gz", tag: str = "pr-7") -> pathlib.Path:
        return self.build(name, [
            ("RELEASE-MANIFEST", f"tag={tag}\nrevision=abc123\n".encode()),
            ("Cargo.toml", b"[workspace]\n"),
            ("Cargo.lock", b"version = 4\n"),
            ("crates/client/shamir-client/src/lib.rs", LIB_RS),
        ])

    def ts_tarball(self, name: str = "shamir-client-ts-pr-7.tgz") -> pathlib.Path:
        return self.build(name, [
            ("package/package.json", TS_PACKAGE_JSON),
            ("package/dist/index.js", b"export {}\n"),
            ("package/dist/index.d.ts", b"export declare function login(): Promise<unknown>;\n"),
            ("package/dist/browser.js", b"export {}\n"),
            ("package/LICENSE-MIT", b"MIT\n"),
            ("package/LICENSE-APACHE", b"Apache\n"),
        ])

    def node_tarball(self, name: str = "shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz") -> pathlib.Path:
        return self.build(name, [
            ("package/package.json", NODE_PACKAGE_JSON),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/index.js", NODE_LOADER),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\x00binary binding\x00"),
        ])

    def test_manifest_command_writes_tag_and_revision(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        output = root / "RELEASE-MANIFEST"
        output.write_text(packages.manifest_text("v0.1.0", "deadbeef"), encoding="utf-8")
        self.assertEqual(output.read_text(encoding="utf-8"), "tag=v0.1.0\nrevision=deadbeef\n")

    def test_verify_accepts_each_kind(self) -> None:
        for kind, file in (
            ("rust-bundle", self.rust_bundle()),
            ("ts", self.ts_tarball()),
            ("node", self.node_tarball()),
        ):
            packages.verify(kind, file, "pr-7", "abc123",
                            node_loader_reference=NODE_LOADER if kind == "node" else None)

    def test_the_checksum_line_ends_with_a_plain_newline_on_every_system(self) -> None:
        file = self.ts_tarball()
        line = file.with_name(file.name + ".sha256").read_bytes()
        self.assertEqual(line, f"{packages.sha256_file(file)}  {file.name}\n".encode())

    def test_verify_rejects_a_ts_tarball_without_its_licences(self) -> None:
        file = self.build("shamir-client-ts-pr-7.tgz", [
            ("package/package.json", TS_PACKAGE_JSON),
            ("package/dist/index.js", b"export {}\n"),
            ("package/dist/index.d.ts", b"export {}\n"),
            ("package/dist/browser.js", b"export {}\n"),
        ])
        with self.assertRaisesRegex(packages.PackageError, "LICENSE-MIT, package/LICENSE-APACHE"):
            packages.verify("ts", file, "pr-7", "abc123")

    def test_the_ts_package_lists_the_licences_npm_would_leave_out(self) -> None:
        manifest = SOURCE.parents[2] / "crates/client/shamir-client-ts/package.json"
        files = json.loads(manifest.read_text(encoding="utf-8"))["files"]
        self.assertLessEqual({"LICENSE-MIT", "LICENSE-APACHE"}, set(files))

    def test_verify_rejects_an_entry_for_the_current_directory(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        file = root / "shamir-client-bundle-pr-7.tar.gz"
        with tarfile.open(file, "w:gz") as archive:
            entry = tarfile.TarInfo(".")
            entry.type = tarfile.DIRTYPE
            archive.addfile(entry)
        packages.record(file, "pr-7", "abc123")
        with self.assertRaisesRegex(packages.PackageError, "owner of the directory"):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_node_module_that_needs_the_visual_cpp_runtime(self) -> None:
        file = self.build("shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz", [
            ("package/package.json", NODE_PACKAGE_JSON),
            ("package/js/wrapper.js", b"\n"),
            ("package/js/wrapper.d.ts", b"\n"),
            ("package/native/index.js", NODE_LOADER),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\0VCRUNTIME140.dll\0"),
        ])
        with self.assertRaisesRegex(packages.PackageError, "Visual C"):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_rejects_a_filename_mislabeled_for_the_release(self) -> None:
        file = self.rust_bundle(name="shamir-client-bundle-pr-8.tar.gz")
        with self.assertRaises(packages.PackageError):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_wrong_extension_for_the_kind(self) -> None:
        file = self.rust_bundle(name="shamir-client-bundle-pr-7.tgz")
        with self.assertRaises(packages.PackageError):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_corrupted_digest(self) -> None:
        file = self.rust_bundle()
        corrupted = file.with_name(file.name + ".sha256")
        corrupted.write_text(f"{'0' * 64}  {file.name}\n", encoding="utf-8")
        with self.assertRaises(packages.PackageError):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_checksum_sidecar_for_another_file(self) -> None:
        file = self.rust_bundle()
        sidecar = file.with_name(file.name + ".sha256")
        sidecar.write_text(f"{packages.sha256_file(file)}  other.tar.gz\n", encoding="utf-8")
        with self.assertRaises(packages.PackageError):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_recorded_revision_disagreeing_with_the_release(self) -> None:
        file = self.rust_bundle()
        file.with_name(file.name + ".release-meta").write_text(RUST_MANIFEST.replace("abc123", "def456"), encoding="utf-8")
        with self.assertRaises(packages.PackageError):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_bundle_whose_internal_manifest_disagrees(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        file = root / "shamir-client-bundle-pr-7.tar.gz"
        write_tar(file, [
            ("RELEASE-MANIFEST", b"tag=pr-9\nrevision=abc123\n"),
            ("Cargo.toml", b"[workspace]\n"),
            ("Cargo.lock", b"version = 4\n"),
            ("crates/client/shamir-client/src/lib.rs", LIB_RS),
        ])
        packages.record(file, "pr-7", "abc123")
        with self.assertRaises(packages.PackageError):
            packages.verify("rust-bundle", file, "pr-7", "abc123")

    def test_verify_rejects_a_ts_tarball_without_browser_dist(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        file = root / "shamir-client-ts-pr-7.tgz"
        write_tar(file, [
            ("package/package.json", TS_PACKAGE_JSON),
            ("package/dist/index.js", b"export {}\n"),
            ("package/dist/index.d.ts", b"export declare function login(): Promise<unknown>;\n"),
        ])
        packages.record(file, "pr-7", "abc123")
        with self.assertRaises(packages.PackageError):
            packages.verify("ts", file, "pr-7", "abc123")

    def test_verify_rejects_a_node_tarball_carrying_the_old_package_name(self) -> None:
        file = self.build("shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz", [
            ("package/package.json", OLD_NODE_PACKAGE_JSON),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/index.js", NODE_LOADER),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\x00binary binding\x00"),
        ])
        with self.assertRaisesRegex(packages.PackageError, "@shamir/client-node"):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_rejects_a_node_tarball_with_unreadable_package_json(self) -> None:
        file = self.build("shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz", [
            ("package/package.json", b"not json at all\n"),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/index.js", NODE_LOADER),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\x00binary binding\x00"),
        ])
        with self.assertRaisesRegex(packages.PackageError, "package.json"):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_rejects_a_node_tarball_whose_package_json_is_not_an_object(self) -> None:
        file = self.build("shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz", [
            ("package/package.json", b"[1, 2]\n"),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/index.js", NODE_LOADER),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\x00binary binding\x00"),
        ])
        with self.assertRaisesRegex(packages.PackageError, "package.json"):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_rejects_a_node_tarball_without_a_prebuilt_module(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        file = root / "shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz"
        write_tar(file, [
            ("package/package.json", NODE_PACKAGE_JSON),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/index.js", b"module.exports = require('./shamir-client.node');\n"),
        ])
        packages.record(file, "pr-7", "abc123")
        with self.assertRaises(packages.PackageError):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_rejects_a_node_tarball_whose_loader_is_missing(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        file = root / "shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz"
        write_tar(file, [
            ("package/package.json", NODE_PACKAGE_JSON),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\x00binary binding\x00"),
        ])
        packages.record(file, "pr-7", "abc123")
        with self.assertRaisesRegex(packages.PackageError, "package/native/index.js"):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_rejects_a_node_tarball_with_a_foreign_require_in_the_loader(self) -> None:
        file = self.build("shamir-client-node-x86_64-pc-windows-msvc-pr-7.tgz", [
            ("package/package.json", NODE_PACKAGE_JSON),
            ("package/js/wrapper.js", b"module.exports = require('./native/index.js');\n"),
            ("package/js/wrapper.d.ts", b"export declare class ShamirClient {}\n"),
            ("package/native/index.js", b"require('left-pad');\n" + NODE_LOADER),
            ("package/native/shamir-client.win32-x64-msvc.node", b"\x00binary binding\x00"),
        ])
        with self.assertRaisesRegex(packages.PackageError, "does not match the trusted"):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=NODE_LOADER)

    def test_verify_node_tolerates_a_crlf_checked_out_reference(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        reference = root / "native-index.js"
        reference.write_bytes(NODE_LOADER.replace(b"\n", b"\r\n"))
        packages.verify("node", self.node_tarball(), "pr-7", "abc123", node_loader_reference=reference)

    def test_verify_rejects_a_node_tarball_when_no_loader_reference_is_supplied(self) -> None:
        file = self.node_tarball()
        with self.assertRaises(packages.PackageError):
            packages.verify("node", file, "pr-7", "abc123", node_loader_reference=None)

    def test_verify_node_accepts_a_trusted_loader_reference_from_a_path(self) -> None:
        root = pathlib.Path(tempfile.mkdtemp())
        reference = root / "native-index.js"
        reference.write_bytes(NODE_LOADER)
        packages.verify("node", self.node_tarball(), "pr-7", "abc123", node_loader_reference=reference)


if __name__ == "__main__":
    raise SystemExit(unittest.main())
