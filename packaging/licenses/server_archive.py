"""Verify and smoke-test a finished server archive on its native runner."""

from __future__ import annotations

import argparse
import ctypes
import hashlib
import pathlib
import re
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile

PROFILES = (
    "server.example.ktav",
    "server.small.example.ktav",
    "server.medium.example.ktav",
    "server.large.example.ktav",
)
# The newest glibc symbol version the archive README allows the Linux binary to need.
GLIBC_MINOR = 39
COMMON = ("LICENSE-MIT", "LICENSE-APACHE", "README.md", "VERIFY.md", *PROFILES, "THIRD-PARTY-LICENSES")


def contents(archive: pathlib.Path, kind: str) -> dict[str, bytes]:
    result: dict[str, bytes] = {}
    if kind == "zip":
        with zipfile.ZipFile(archive) as package:
            for item in package.infolist():
                if item.is_dir():
                    continue
                name = item.filename
                if name in result:
                    raise ValueError(f"duplicate archive member: {name}")
                if item.external_attr >> 16 & 0o170000 not in (0, 0o100000):
                    raise ValueError(f"non-regular archive member: {name}")
                result[name] = package.read(item)
        return result
    with tarfile.open(archive, "r:gz") as package:
        for item in package.getmembers():
            name = item.name.removeprefix("./")
            if item.name in (".", "./"):
                raise ValueError("an entry for `.` changes the owner of the directory it is unpacked into")
            if item.isdir():
                continue
            if not item.isfile():
                raise ValueError(f"non-regular archive member: {name}")
            if name in result:
                raise ValueError(f"duplicate archive member: {name}")
            stream = package.extractfile(item)
            if stream is None:
                raise ValueError(f"unreadable archive member: {name}")
            result[name] = stream.read()
    return result


def verify(archive: pathlib.Path, kind: str, stage: pathlib.Path, windows: bool, linux: bool = False) -> pathlib.Path:
    binary = "shamir-server.exe" if windows else "shamir-server"
    expected_names = {*COMMON, binary}
    if linux:
        expected_names.add("shamir-db.service")
    actual = contents(archive, kind)
    expected = {name: (stage / name).read_bytes() for name in expected_names}
    if set(actual) != expected_names or actual != expected:
        raise ValueError(f"archive contents mismatch: missing={sorted(expected_names - set(actual))}, extra={sorted(set(actual) - expected_names)}")
    verify_needs(actual[binary], windows, linux)
    return pathlib.Path(binary)


def verify_needs(binary: bytes, windows: bool, linux: bool) -> None:
    """The binary needs nothing from the system that the archive README does not name."""
    if windows and b"VCRUNTIME140" in binary.upper():
        raise ValueError("the server needs the Visual C++ runtime: build it with +crt-static")
    if linux:
        newest = max((int(minor) for minor in re.findall(rb"GLIBC_2\.(\d+)", binary)), default=0)
        if newest > GLIBC_MINOR:
            raise ValueError(f"the server needs glibc 2.{newest}, the archive README says 2.{GLIBC_MINOR}")


def verify_checksum(archive: pathlib.Path) -> None:
    """`<hex>  <name>` in the file beside the archive, as VERIFY.md and the release read it."""
    recorded = archive.with_name(archive.name + ".sha256").read_bytes().decode("ascii")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if recorded.replace("\r\n", "\n") != f"{digest}  {archive.name}\n":
        raise ValueError(f"checksum file does not match the archive: {recorded!r}")


def request_ready() -> bool:
    try:
        for endpoint in ("healthz", "readyz"):
            with urllib.request.urlopen(f"http://127.0.0.1:9090/{endpoint}", timeout=3) as response:
                if response.status != 200:
                    return False
        return True
    except (OSError, urllib.error.URLError, TimeoutError):
        return False


def smoke(archive: pathlib.Path, kind: str, stage: pathlib.Path, windows: bool, linux: bool) -> None:
    binary = verify(archive, kind, stage, windows, linux)
    root = pathlib.Path(tempfile.mkdtemp(prefix="shamir-archive-smoke-"))
    unpacked = root / "unpacked"
    unpacked.mkdir()
    if kind == "zip":
        with zipfile.ZipFile(archive) as package:
            package.extractall(unpacked)
    else:
        with tarfile.open(archive, "r:gz") as package:
            package.extractall(unpacked)
    config = "data_dir: data\nkdf_defaults: { memory_kb: 19456, time: 2, parallelism: 1, argon2_version: 19 }\nlisteners: [{ kind: tcp, addr: 127.0.0.1:7331, profile: tls_exporter }]\ntls: { cert_path: data/cert.pem, key_path: data/key.pem }\nobservability: { addr: 127.0.0.1:9090 }\n"
    (root / "server.ktav").write_text(config, encoding="utf-8")
    log = open(root / "server.log", "w", encoding="utf-8")
    process = None
    try:
        if windows:
            kernel = ctypes.windll.kernel32
            kernel.FreeConsole()
            if not kernel.AllocConsole():
                raise OSError("AllocConsole failed")
            if not kernel.SetConsoleCtrlHandler(None, False):
                raise OSError("SetConsoleCtrlHandler reset failed")
        process = subprocess.Popen([str(unpacked / binary), "--config", "server.ktav"], cwd=root, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
        if windows:
            # The new console reset Python's own handler: ignore Ctrl+C here, after
            # the server has inherited the normal handling.
            if not kernel.SetConsoleCtrlHandler(None, True):
                raise OSError("SetConsoleCtrlHandler ignore failed")
        deadline = time.monotonic() + 150
        while time.monotonic() < deadline and process.poll() is None and not request_ready():
            time.sleep(1)
        if process.poll() is not None or not request_ready():
            raise RuntimeError("extracted server did not become healthy and ready")
        if windows:
            if not ctypes.windll.kernel32.GenerateConsoleCtrlEvent(0, 0):
                raise OSError("GenerateConsoleCtrlEvent failed")
        else:
            process.send_signal(signal.SIGTERM)
        process.wait(timeout=180)
        if process.returncode != 0:
            raise RuntimeError(f"graceful stop returned {process.returncode}")
    finally:
        if process is not None and process.poll() is None:
            process.kill()
            process.wait(timeout=10)
        log.close()
        print((root / "server.log").read_text(encoding="utf-8", errors="replace"), flush=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=pathlib.Path)
    parser.add_argument("kind", choices=("tar", "zip"))
    parser.add_argument("stage", type=pathlib.Path)
    parser.add_argument("--windows", action="store_true")
    parser.add_argument("--linux", action="store_true")
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    sys.stdout.reconfigure(errors="replace")
    if args.windows and args.linux:
        parser.error("--windows and --linux are mutually exclusive")
    verify_checksum(args.archive)
    if args.smoke:
        smoke(args.archive, args.kind, args.stage, args.windows, args.linux)
    else:
        verify(args.archive, args.kind, args.stage, args.windows, args.linux)
    print("validated server archive")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
