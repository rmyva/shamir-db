#!/usr/bin/env python3
"""Record and verify release provenance for client distribution attachments.

Every client attachment (Rust source bundle, pure TypeScript tarball, native
Node tarball) carries a coreutils `.sha256` sidecar and a `.release-meta`
sidecar recording the release tag and source revision it was built from.
`verify` rejects an attachment whose filename, digest, sidecar metadata or
internal manifest disagrees with the release it claims to match.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import tarfile

NODE_LOADER = "package/native/index.js"
NODE_PACKAGE_NAME = "@shamir/client-node"
REQUIRED_MEMBERS = {
    "rust-bundle": ("Cargo.toml", "Cargo.lock", "crates/client/shamir-client/src/lib.rs"),
    "ts": ("package/dist/index.js", "package/dist/index.d.ts", "package/dist/browser.js",
           "package/LICENSE-MIT", "package/LICENSE-APACHE"),
    "node": ("package/package.json", "package/js/wrapper.js", "package/js/wrapper.d.ts", NODE_LOADER),
}
FILENAME_EXTENSION = {
    "rust-bundle": ".tar.gz",
    "ts": ".tgz",
    "node": ".tgz",
}
FILENAME_PREFIX = {
    "rust-bundle": "shamir-client-bundle",
    "ts": "shamir-client-ts",
    "node": "shamir-client-node-x86_64-pc-windows-msvc",
}


class PackageError(Exception):
    pass


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tar_members(path: pathlib.Path) -> dict[str, bytes]:
    members: dict[str, bytes] = {}
    with tarfile.open(path, "r:gz") as archive:
        for member in archive.getmembers():
            if member.name in (".", "./"):
                raise PackageError(f"{path.name}: an entry for `.` changes the owner of the directory it is unpacked into")
            if not member.isfile():
                continue
            name = member.name.removeprefix("./")
            handle = archive.extractfile(member)
            if handle is None:
                raise PackageError(f"{path.name}: member {name} is not readable")
            members[name] = handle.read()
    return members


def manifest_text(tag: str, revision: str) -> str:
    return f"tag={tag}\nrevision={revision}\n"


def parse_meta(text: str, source: str) -> dict[str, str]:
    fields: dict[str, str] = {}
    for line in text.splitlines():
        key, sep, value = line.partition("=")
        if not sep or not key or not value or key in fields:
            raise PackageError(f"{source}: malformed release metadata line")
        fields[key] = value
    for key in ("tag", "revision"):
        if key not in fields:
            raise PackageError(f"{source}: release metadata is missing {key}")
    return fields


def parse_checksum(text: str, source: str) -> tuple[str, str]:
    match = re.fullmatch(r"([0-9a-f]{64})  (.+)\n?", text)
    if match is None:
        raise PackageError(f"{source}: not a coreutils sha256 checksum line")
    return match.group(1), match.group(2)


def require_members(members: dict[str, bytes], required: tuple[str, ...], source: str) -> None:
    missing = [name for name in required if name not in members]
    if missing:
        raise PackageError(f"{source}: attachment is missing required members: {', '.join(missing)}")


def record(file: pathlib.Path, tag: str, revision: str) -> None:
    # Bytes: a text file written on Windows would end its line with CRLF, which `sha256sum -c` rejects.
    file.with_name(file.name + ".sha256").write_bytes(f"{sha256_file(file)}  {file.name}\n".encode("utf-8"))
    file.with_name(file.name + ".release-meta").write_text(manifest_text(tag, revision), encoding="utf-8")


def verify(kind: str, file: pathlib.Path, tag: str, revision: str,
           node_loader_reference: bytes | pathlib.Path | None = None) -> None:
    expected_name = f"{FILENAME_PREFIX[kind]}-{tag}{FILENAME_EXTENSION[kind]}"
    if file.name != expected_name:
        raise PackageError(f"attachment filename {file.name!r} does not match the release tag {tag!r} (expected {expected_name!r})")
    checksum_text = file.with_name(file.name + ".sha256").read_text(encoding="utf-8")
    digest, recorded_name = parse_checksum(checksum_text, file.name + ".sha256")
    if recorded_name != file.name:
        raise PackageError(f"checksum sidecar names {recorded_name!r}, not {file.name!r}")
    actual_digest = sha256_file(file)
    if digest != actual_digest:
        raise PackageError(f"digest mismatch for {file.name}: sidecar {digest} vs actual {actual_digest}")
    meta = parse_meta(file.with_name(file.name + ".release-meta").read_text(encoding="utf-8"), file.name + ".release-meta")
    if meta["tag"] != tag or meta["revision"] != revision:
        raise PackageError(f"{file.name}: recorded release (tag={meta['tag']}, revision={meta['revision']}) disagrees with the release being verified")
    members = tar_members(file)
    require_members(members, REQUIRED_MEMBERS[kind], file.name)
    if kind == "rust-bundle":
        manifest = parse_meta(members["RELEASE-MANIFEST"].decode("utf-8"), f"{file.name}:RELEASE-MANIFEST")
        if manifest["tag"] != tag or manifest["revision"] != revision:
            raise PackageError(f"{file.name}: internal RELEASE-MANIFEST disagrees with the release being verified")
    if kind == "node":
        try:
            manifest = json.loads(members["package/package.json"].decode("utf-8"))
            if not isinstance(manifest, dict):
                raise ValueError("package.json is not a JSON object")
        except (UnicodeDecodeError, ValueError) as err:
            raise PackageError(f"{file.name}: packaged package.json is not readable JSON: {err}") from err
        if manifest.get("name") != NODE_PACKAGE_NAME:
            raise PackageError(
                f"{file.name}: packaged package.json declares the binding as "
                f"{manifest.get('name')!r}, not {NODE_PACKAGE_NAME!r}"
            )
        if isinstance(node_loader_reference, pathlib.Path):
            trusted_loader = node_loader_reference.read_bytes()
        else:
            trusted_loader = node_loader_reference
        if trusted_loader is None:
            raise PackageError("node verification requires a trusted loader reference (--node-loader-reference)")
        # The checked-in loader may be checked out with CRLF endings; compare
        # after normalizing line endings only (loader.py does the same).
        loader = members[NODE_LOADER].replace(b"\r\n", b"\n")
        if loader != trusted_loader.replace(b"\r\n", b"\n"):
            raise PackageError(
                f"{file.name}: packaged node loader {NODE_LOADER} does not match the trusted "
                "reference loader captured before the build"
            )
        modules = [data for name, data in members.items() if name.startswith("package/native/") and name.endswith(".node")]
        if not modules:
            raise PackageError(f"{file.name}: native binding tarball carries no prebuilt .node module")
        if any(b"VCRUNTIME140" in data.upper() for data in modules):
            raise PackageError(f"{file.name}: the .node module needs the Visual C++ runtime: build it with +crt-static")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    manifest = sub.add_parser("manifest", help="write a RELEASE-MANIFEST file")
    manifest.add_argument("--tag", required=True)
    manifest.add_argument("--revision", required=True)
    manifest.add_argument("--output", required=True, type=pathlib.Path)
    record_parser = sub.add_parser("record", help="write .sha256 and .release-meta sidecars")
    record_parser.add_argument("--file", required=True, type=pathlib.Path)
    record_parser.add_argument("--tag", required=True)
    record_parser.add_argument("--revision", required=True)
    verify_parser = sub.add_parser("verify", help="reject a mislabeled or corrupted attachment")
    verify_parser.add_argument("--kind", required=True, choices=sorted(FILENAME_PREFIX))
    verify_parser.add_argument("--file", required=True, type=pathlib.Path)
    verify_parser.add_argument("--tag", required=True)
    verify_parser.add_argument("--revision", required=True)
    verify_parser.add_argument(
        "--node-loader-reference",
        type=pathlib.Path,
        help="checked-in package/native/index.js captured before the npm build; required for --kind node",
    )
    args = parser.parse_args()
    if args.command == "manifest":
        args.output.write_text(manifest_text(args.tag, args.revision), encoding="utf-8")
    elif args.command == "record":
        record(args.file, args.tag, args.revision)
    else:
        verify(args.kind, args.file, args.tag, args.revision,
               node_loader_reference=args.node_loader_reference)
        print(f"verified {args.file.name} against tag {args.tag} revision {args.revision}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
