#!/usr/bin/env python3
"""Generate the reference data directory fixture (release-1 epoch 1).

Placement note: the migration design names `scripts/release/`, but `scripts/`
already holds 7 entries; this script lives under `scripts/runners/` (5 -> 6
entries) to keep every folder at or below the 7-entry layout limit.

Runs the release server binary against an empty data directory and lets the
Rust helper `crates/devtools/shamir-e2e/examples/reference_fixture.rs` apply
the FIXED DDL + data scenario over the native plain-TCP loopback listener
(built with `cargo build -p shamir-e2e --example reference_fixture`). The
stored functions of the scenario contract are installed in-process by
`crates/devtools/shamir-e2e/examples/reference_fixture_install.rs` (built
with `cargo build -p shamir-e2e --example reference_fixture_install`) while
the server is stopped. This script drives the phases: first boot creates the
admin superuser and stops cleanly; then the installer opens the unlocked
data directory and installs the functions; second boot runs the helper over
the native plain-TCP loopback listener using the admin's SCRAM session (the
helper verifies the applied scenario over its own SCRAM session); then it
prunes `cache/` and generated secrets, enforces the ~1 MiB size cap and
records the generating binary version. Stdlib only; run with `python -I`.

Scenario contract (crates/server/shamir-server/tests/misc/reference_compat.rs
and fixtures/reference_epoch_1/README.md): db `default`, repo `main`; tables
`ref_schema_basic` (r1/r2/r3 -> n 10/20/30) and `ref_schema_versioned`
(v1/v2 -> n 7/8, schema_version > 1); one index of each kind on
`ref_schema_basic` (`ref_hash_idx`, `ref_sorted_idx`, `ref_vector_idx`,
`ref_fulltext_idx`); functions `ref_wasm_fn` (compiled) and `ref_lang_fn`
(shamir scalar `x + 1` with persisted call_signature); principals `admin`
(superuser, bootstrap password) and `ref_user` (read on `default.main`);
a group with a member and extra ACL/right rows (contract extras, not
asserted individually); an unfinished WAL; a valid `format.stamp` at epoch 1.

Deterministic: fixed scenario order, fixed literals only. Inherently
non-deterministic server-written fields (timestamps, user ids)
are noted in docs/dev-artifacts/design/migration-framework.md 7.2 — the
compatibility test compares those semantically, not byte-wise.

The generated `GENERATED_BY.txt` inside the output directory records the
`--version` output of the binary that wrote the fixture.
"""

import argparse
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

DEFAULT_TCP_PORT = 17692
BOOTSTRAP_PASSWORD = "reference-epoch-1-admin"
SIZE_CAP_BYTES = 1024 * 1024
READY_TIMEOUT_SECS = 60
SERVER_LOG_TAIL_LINES = 40


class FixtureError(Exception):
    pass


def require(cond, message):
    if not cond:
        raise FixtureError(message)


def write_config(path, data_dir, tcp_port):
    # Listener syntax per crates/server/shamir-server/src/boot/config.rs:
    # native TCP uses `kind: tcp` + `profile: plain`, which validate()
    # accepts only on loopback (TRANSPORT_TCP §2.2). The top-level `tls:`
    # block has no serde default in Config, so it must stay.
    tls_cert = os.path.join(data_dir, "cert.pem")
    tls_key = os.path.join(data_dir, "key.pem")
    config = (
        f"data_dir: {data_dir}\n"
        "\n"
        "logging: {\n"
        "    level: warn\n"
        "}\n"
        "\n"
        "kdf_defaults: {\n"
        "    memory_kb: 19456\n"
        "    time: 2\n"
        "    parallelism: 1\n"
        "    argon2_version: 19\n"
        "}\n"
        "\n"
        "argon2_concurrent_max: 4\n"
        "\n"
        "listeners: [\n"
        "    {\n"
        "        kind: tcp\n"
        f"        addr: 127.0.0.1:{tcp_port}\n"
        "        profile: plain\n"
        "    }\n"
        "]\n"
        "\n"
        "tls: {\n"
        f"    cert_path: {tls_cert}\n"
        f"    key_path: {tls_key}\n"
        "}\n"
        "\n"
        # Default auth_init_rate_per_second is 10/s, which yields only a
        # 2-token burst during the 60 s post-boot warmup window (rate/4);
        # readiness probes plus the boot-1 persisted rate-limit snapshot
        # would otherwise starve the helper's SCRAM handshake before the
        # challenge ("server closed before challenge"). Raise the rate so
        # loopback connects are never limited (same value as the in-tree
        # matrix fixture).
        "security: {\n"
        "    auth_init_rate_per_second: 1000\n"
        "}\n"
    )
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(config)


class ServerProcess:
    def __init__(self, binary, config_path):
        self.log_file = tempfile.NamedTemporaryFile(
            mode="w+b", prefix="shamir-ref-server-", suffix=".log",
            delete=False)
        self.log_path = self.log_file.name
        self.proc = subprocess.Popen(
            [binary, "--config", config_path, "--bootstrap-password",
             BOOTSTRAP_PASSWORD],
            stdout=self.log_file,
            stderr=subprocess.STDOUT,
        )

    def log_tail(self, lines=SERVER_LOG_TAIL_LINES):
        try:
            self.log_file.flush()
            with open(self.log_path, "r", encoding="utf-8",
                      errors="replace") as handle:
                content = handle.read()
            return "\n".join(content.splitlines()[-lines:])
        except OSError as error:
            return f"<server log unavailable: {error}>"

    def stop_cleanly(self):
        try:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=60)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                raise FixtureError("server did not stop within 60 s of SIGTERM")
            if self.proc.returncode != 0:
                raise FixtureError(
                    f"server exited with status {self.proc.returncode} "
                    "on SIGTERM"
                )
        finally:
            try:
                self.log_file.close()
            except OSError:
                pass
            try:
                os.remove(self.log_path)
            except OSError:
                pass


def wait_tcp_acceptable(port):
    deadline = time.monotonic() + READY_TIMEOUT_SECS
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=5):
                return
        except OSError:
            time.sleep(0.2)
    raise FixtureError(f"TCP listener on 127.0.0.1:{port} not accepting "
                       f"within {READY_TIMEOUT_SECS}s")


# ---------------------------------------------------------------------------
# Fixture helper invocation
# ---------------------------------------------------------------------------

def run_install_helper(install_helper, out_dir):
    # The scenario contract's stored functions are installed in-process
    # through the embedded executor while the server is STOPPED and the data
    # directory is unlocked (between the first boot's clean stop and the
    # second boot).
    proc = subprocess.run(
        [install_helper, "--data-dir", out_dir],
        capture_output=True, text=True, check=False,
    )
    if proc.returncode != 0 or "REFERENCE_INSTALL_OK" not in proc.stdout:
        tail = "\n".join((proc.stdout + proc.stderr).splitlines()[-20:])
        raise FixtureError(
            f"reference_fixture_install helper failed (exit {proc.returncode}, "
            f"no REFERENCE_INSTALL_OK):\n{tail}"
        )


def run_fixture_helper(helper, tcp_port, credentials_file, server):
    proc = subprocess.run(
        [helper, "--addr", f"127.0.0.1:{tcp_port}",
         "--credentials-file", credentials_file],
        capture_output=True, text=True, check=False,
    )
    if proc.returncode != 0 or "REFERENCE_FIXTURE_OK" not in proc.stdout:
        tail = "\n".join((proc.stdout + proc.stderr).splitlines()[-20:])
        raise FixtureError(
            f"reference_fixture helper failed (exit {proc.returncode}, "
            f"no REFERENCE_FIXTURE_OK):\n{tail}\n"
            f"--- server log (last 40 lines) ---\n{server.log_tail()}"
        )


# ---------------------------------------------------------------------------
# Driver
# ---------------------------------------------------------------------------

def binary_version(binary):
    out = subprocess.run([binary, "--version"], capture_output=True, text=True)
    require(out.returncode == 0,
            f"{binary} --version failed: {out.stderr.strip()}")
    return out.stdout.strip()


def prune_and_check(out_dir):
    cache = os.path.join(out_dir, "cache")
    if os.path.isdir(cache):
        shutil.rmtree(cache)
    # The bootstrap token and the generated TLS key pair are secrets of the
    # generator run; the server regenerates TLS material when it is absent.
    for secret in ("bootstrap_token.txt", "key.pem", "cert.pem"):
        path = os.path.join(out_dir, secret)
        if os.path.exists(path):
            os.remove(path)
    total = 0
    biggest = []
    for root, _dirs, files in os.walk(out_dir):
        for name in files:
            path = os.path.join(root, name)
            size = os.path.getsize(path)
            total += size
            biggest.append((size, path))
    biggest.sort(reverse=True)
    if total > SIZE_CAP_BYTES:
        listing = "\n".join(f"  {size} {path}" for size, path in biggest[:10])
        raise FixtureError(
            f"fixture tree is {total} bytes, over the {SIZE_CAP_BYTES} cap:\n"
            f"{listing}"
        )
    return total


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Generate the reference data directory fixture.")
    parser.add_argument("--server-binary", required=True,
                        help="path to the shamir-server binary")
    parser.add_argument("--fixture-helper", required=True,
                        help="path to the reference_fixture example binary "
                             "(cargo build -p shamir-e2e "
                             "--example reference_fixture)")
    parser.add_argument("--install-helper", required=True,
                        help="path to the reference_fixture_install example "
                             "binary (cargo build -p shamir-e2e "
                             "--example reference_fixture_install)")
    parser.add_argument("--out", required=True,
                        help="output data directory (must not exist or be empty)")
    parser.add_argument("--tcp-port", type=int, default=DEFAULT_TCP_PORT,
                        help="loopback native TCP (profile plain) port for "
                             "the fixture helper")
    args = parser.parse_args(argv)

    binary = os.path.abspath(args.server_binary)
    require(os.path.isfile(binary), f"server binary not found: {binary}")
    helper = os.path.abspath(args.fixture_helper)
    require(os.path.isfile(helper), f"fixture helper not found: {helper}")
    install_helper = os.path.abspath(args.install_helper)
    require(os.path.isfile(install_helper),
            f"install helper not found: {install_helper}")
    out_dir = os.path.abspath(args.out)
    if os.path.isdir(out_dir):
        require(not os.listdir(out_dir), f"output dir not empty: {out_dir}")
    else:
        os.makedirs(out_dir)
    config_path = out_dir + ".ktav"
    write_config(config_path, out_dir, args.tcp_port)

    version = binary_version(binary)

    # Phase A: first boot creates the admin superuser, then a clean stop.
    server = ServerProcess(binary, config_path)
    try:
        wait_tcp_acceptable(args.tcp_port)
    finally:
        server.stop_cleanly()

    # The data directory is unlocked after the clean stop: install the
    # scenario contract's stored functions in-process (network artifact
    # refusal keeps them off the wire) before the second boot.
    run_install_helper(install_helper, out_dir)

    # Second boot: runs the Rust helper over the plain-TCP loopback listener
    # using the admin's SCRAM session. The credentials file lives in a
    # throwaway temp dir, never inside the fixture tree, and is removed with it.
    server = ServerProcess(binary, config_path)
    try:
        wait_tcp_acceptable(args.tcp_port)
        with tempfile.TemporaryDirectory(prefix="shamir-ref-creds") as tmp:
            creds_file = os.path.join(tmp, "credentials.txt")
            with open(creds_file, "w", encoding="utf-8") as handle:
                handle.write(f"username=admin\n"
                             f"password={BOOTSTRAP_PASSWORD}\n")
            run_fixture_helper(helper, args.tcp_port, creds_file, server)
    finally:
        server.stop_cleanly()

    total = prune_and_check(out_dir)
    with open(os.path.join(out_dir, "GENERATED_BY.txt"), "w",
              encoding="utf-8") as handle:
        handle.write(version + "\n")
    os.remove(config_path)
    print(f"fixture written to {out_dir}: {total} bytes "
          f"(cap {SIZE_CAP_BYTES}), generated with {version}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except FixtureError as error:
        print(f"error: {error}", file=sys.stderr)
        sys.exit(1)
