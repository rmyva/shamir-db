"""Fail-closed validation for the six signed release attachments."""

import argparse
import hashlib
import re
import subprocess
import sys
from pathlib import Path

TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
)
CLIENTS = (
    "shamir-client-bundle-{}.tar.gz",
    "shamir-client-ts-{}.tgz",
    "shamir-client-node-x86_64-pc-windows-msvc-{}.tgz",
)
ISSUER = "https://token.actions.githubusercontent.com"
IDENTITY = "https://github.com/shamir-db/shamir-db/.github/workflows/release.yml@refs/tags/{}"
HEX = re.compile(r"[0-9a-f]{64}\Z")


def expected_archives(tag):
    result = {
        "shamir-server-{}-{}.{}".format(
            tag, target, "zip" if target == TARGETS[-1] else "tar.gz"
        ) for target in TARGETS
    }
    result.update(pattern.format(tag) for pattern in CLIENTS)
    return result


def validate(root, tag, revision):
    root = Path(root)
    expected = expected_archives(tag)
    client_prefixes = ("shamir-client-bundle-", "shamir-client-ts-", "shamir-client-node-")
    archive_paths = [p for p in root.rglob("*") if p.is_file() and
                     p.name.endswith((".tar.gz", ".zip", ".tgz"))]
    archives = {p.name: p for p in archive_paths}
    if len(archives) != len(archive_paths) or set(archives) != expected:
        raise ValueError("six-archive set mismatch: missing={}, unexpected/duplicate={}".format(
            sorted(expected - set(archives)), sorted(set(archives) - expected)))

    expected_sidecars = {name + suffix for name in expected
                         for suffix in (".sha256", ".bundle")}
    sidecar_paths = [p for p in root.rglob("*") if p.is_file() and
                     p.name.endswith((".sha256", ".bundle"))]
    actual_sidecars = {p.name for p in sidecar_paths}
    if len(actual_sidecars) != len(sidecar_paths) or actual_sidecars != expected_sidecars:
        raise ValueError("sidecar set mismatch: checksum/signature files do not match the expected six archives")
    metadata_paths = [p for p in root.rglob("*.release-meta") if p.is_file()]
    metadata_files = {p.name for p in metadata_paths}
    expected_metadata = {name + ".release-meta" for name in expected
                         if name.startswith(client_prefixes)}
    if len(metadata_files) != len(metadata_paths) or metadata_files != expected_metadata:
        raise ValueError("sidecar set mismatch: release metadata files do not match the expected clients")
    allowed_files = expected | expected_sidecars | expected_metadata
    unknown = [p.name for p in root.rglob("*") if p.is_file() and
               p.name not in allowed_files and
               not p.name.endswith(".cdx.json") and
               not p.name.startswith("NOTICE-") and
               p.name != "THIRD-PARTY-LICENSES"]
    if unknown:
        raise ValueError("unexpected artifact files: {}".format(sorted(unknown)))

    for name, archive in archives.items():
        records = archive.with_name(name + ".sha256").read_text(encoding="ascii").splitlines()
        if len(records) != 1:
            raise ValueError("invalid checksum record for {}".format(name))
        match = re.fullmatch(r"([0-9a-f]{64})  (.+)", records[0])
        if match is None or match.group(2) != name or not HEX.fullmatch(match.group(1)):
            raise ValueError("invalid checksum record for {}".format(name))
        if match.group(1) != hashlib.sha256(archive.read_bytes()).hexdigest():
            raise ValueError("checksum mismatch for {}".format(name))
        if name.startswith(client_prefixes):
            meta = archive.with_name(name + ".release-meta").read_text(encoding="utf-8")
            if meta != "tag={}\nrevision={}\n".format(tag, revision):
                raise ValueError("invalid release metadata for {}".format(name))

    for name, archive in archives.items():
        bundle = archive.with_name(name + ".bundle")
        if not bundle.is_file():
            candidates = [p for p in root.rglob(name + ".bundle") if p.is_file()]
            if len(candidates) != 1:
                raise ValueError("missing or duplicate signature bundle for {}".format(name))
            bundle = candidates[0]
        subprocess.run([
            "cosign", "verify-blob", "--bundle", str(bundle),
            "--certificate-identity", IDENTITY.format(tag),
            "--certificate-oidc-issuer", ISSUER, str(archive),
        ], check=True)
    return sorted(expected)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True, type=Path)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--revision", required=True)
    args = parser.parse_args(argv)
    try:
        validate(args.root, args.tag, args.revision)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print("release publication gate failed: {}".format(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
