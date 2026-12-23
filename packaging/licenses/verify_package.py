"""Validate packaged license notices against a collector output."""

from __future__ import annotations

import argparse
import pathlib
import tarfile
import zipfile

NOTICE = "THIRD-PARTY-LICENSES"


def archive_members(path: pathlib.Path, mode: str) -> list[tuple[str, bytes]]:
    if mode == "tar":
        with tarfile.open(path, "r:gz") as archive:
            # `tar -C dir -czf x .` names every member `./<path>`: compare the path without that prefix.
            return [(member.name.removeprefix("./"), archive.extractfile(member).read()) for member in archive.getmembers()
                    if member.isfile() and archive.extractfile(member) is not None]
    with zipfile.ZipFile(path) as archive:
        return [(item.filename, archive.read(item)) for item in archive.infolist() if not item.is_dir()]


def verify_archive(path: pathlib.Path, mode: str, expected: bytes, package_prefix: str = "") -> None:
    members = archive_members(path, mode)
    notice_name = package_prefix + NOTICE
    notices = [(name, data) for name, data in members if name.rstrip("/").split("/")[-1] == NOTICE]
    if len(notices) != 1 or notices[0][0] != notice_name or notices[0][1] != expected:
        raise ValueError("archive must contain exactly one notice at its required path with validated bytes")
    root_names = {pathlib.PurePosixPath(name).name for name, _ in members if len(pathlib.PurePosixPath(name).parts) == 1}
    if not package_prefix and (not {"LICENSE-MIT", "LICENSE-APACHE"}.issubset(root_names) or not notices or notices[0][1] != expected):
        raise ValueError("release archive is missing a project license or the validated third-party notice")
    text = expected.decode("utf-8")
    if package_prefix:
        if "PACKAGE napi " not in text and "PACKAGE napi-sys " not in text:
            raise ValueError("binding notice lacks an actual napi license association")
        if "PACKAGE @msgpack/msgpack " not in text or "LICENSE ISC" not in text:
            raise ValueError("binding notice lacks its npm runtime ISC association")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("tar", "zip", "npm"))
    parser.add_argument("archive", type=pathlib.Path)
    parser.add_argument("expected", type=pathlib.Path)
    args = parser.parse_args()
    prefix = "package/" if args.mode == "npm" else ""
    verify_archive(args.archive, "tar" if args.mode == "npm" else args.mode, args.expected.read_bytes(), prefix)
    print(f"validated {args.mode} notice")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
