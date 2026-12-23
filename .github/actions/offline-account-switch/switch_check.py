#!/usr/bin/env python3
"""Offline commands started as root continue as the owner of the data.

Linux CI only, with passwordless sudo and the server binary the lane built.
Two unprivileged accounts are created and one of them gets a data directory.
The offline commands run on it under sudo; after each one nothing in the data
directory, or in what a command wrote beside it, may belong to anybody else.
Then the owner starts the server, rows are written through the shell (a seed
needs content), and unsafe ownership is refused without a change. Any failure
exits non-zero; `result=passed` is written only at the end.

Usage: switch_check.py SERVER_BINARY
"""

from __future__ import annotations

import json
import os
import pwd
import re
import subprocess
import sys
import tempfile
import time

OWNER = "shamir-offline"
STRANGER = "shamir-stranger"
PASSWORD = "correct horse battery staple"
NEW_PASSWORD = "another correct horse battery staple"
READY = "shamir-server ready"
REFUSAL = "unsafe data ownership"
SECRET_LINE = "one-time token"
DEADLINE = 180
TABLE = "seeded"
PROFILE = """address: 127.0.0.1:{port}
transport: tls-tcp
username: admin
database: default
"""
LISTENING = re.compile(r"listener bound.*?local_addr=127\.0\.0\.1:(\d+)")
ANSI = re.compile(r"\x1b\[[0-9;]*m")

CONFIG = """data_dir: {data}

logging: {{
    level: info
}}

kdf_defaults: {{
    memory_kb: 19456
    time: 2
    parallelism: 1
    argon2_version: 19
}}

argon2_concurrent_max: 4

observability: {{
    addr: 127.0.0.1:0
}}

listeners: [
    {{
        kind: tcp
        addr: 127.0.0.1:0
        profile: tls_exporter
    }}
]

tls: {{
    cert_path: {base}/cert.pem
    key_path: {base}/key.pem
}}
"""


class Failed(Exception):
    pass


def root(*argv, check=True, stdin=None, cwd="/"):
    """Run `argv` as root and echo what it said."""
    done = subprocess.run(
        ["sudo", "-n", "--", *argv],
        input=stdin,
        capture_output=True,
        text=True,
        timeout=DEADLINE,
        cwd=cwd,
    )
    said = "\n".join(
        line for line in (done.stdout + done.stderr).splitlines() if SECRET_LINE not in line
    )
    print("$ sudo %s -> %d\n%s" % (" ".join(argv), done.returncode, said), flush=True)
    if check and done.returncode != 0:
        raise Failed("command failed: %s" % " ".join(argv))
    return done


class Fixture:
    """One root-owned directory with the binary, the configs and the data."""

    def __init__(self, binary):
        for name in (OWNER, STRANGER):
            root("useradd", "--system", "--no-create-home", "--shell", "/usr/sbin/nologin", name)
        owner = pwd.getpwnam(OWNER)
        self.uid, self.gid = owner.pw_uid, owner.pw_gid
        # Every directory above the data has to be root's or the owner's.
        self.base = root("mktemp", "-d", "/srv/shamir-offline.XXXXXX").stdout.strip()
        root("chmod", "0755", self.base)
        self.server = self.base + "/shamir-server"
        root("install", "-m", "0755", binary, self.server)
        root(
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
            "-keyout", self.base + "/key.pem", "-out", self.base + "/cert.pem",
            "-days", "1", "-subj", "/CN=localhost",
            "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost",
        )
        root("chmod", "0644", self.base + "/key.pem", self.base + "/cert.pem")
        self.data = self.directory("data", OWNER, "0700")
        self.out = self.directory("out", OWNER, "0700")
        self.run_dir = self.directory("run", OWNER, "0700")

    def directory(self, name, user, mode, group=None):
        path = "%s/%s" % (self.base, name)
        group = group or pwd.getpwnam(user).pw_gid
        root("install", "-d", "-o", user, "-g", str(group), "-m", mode, path)
        return path

    def config(self, name, data):
        path = "%s/%s.ktav" % (self.base, name)
        root("tee", path, stdin=CONFIG.format(data=data, base=self.base))
        root("chmod", "0644", path)
        return path

    def require_owned(self):
        """The data and everything written beside it belongs to the owner."""
        written = root(
            "find", self.base, "-mindepth", "1", "-maxdepth", "1",
            "(", "-name", "data*", "-o", "-name", "out", ")",
        ).stdout.split()
        foreign = root(
            "find", *written, "(", "!", "-uid", str(self.uid), "-o",
            "!", "-gid", str(self.gid), ")",
        ).stdout.strip()
        if foreign:
            raise Failed("not the data owner's:\n" + foreign)

    def command(self, config, *args, stdin=None, notice=True):
        """One offline command as root; it says whom it works for."""
        done = root(self.server, "--config", config, *args, stdin=stdin, cwd=self.base)
        if notice and "uid %d, gid %d" % (self.uid, self.gid) not in done.stderr:
            raise Failed("no notice of the account switch: %s" % args[0])
        self.require_owned()
        return done

    def serve(self, config, password=None, while_ready=None):
        """Start the server as the owner, wait until it serves, stop it.

        `while_ready` gets the port of the TCP listener before the stop."""
        pid_file = self.run_dir + "/server.pid"
        argv = [
            "sudo", "-n", "--", "setpriv", "--reuid", str(self.uid), "--regid", str(self.gid),
            "--init-groups", "--", "sh", "-c", 'echo $$ > "$1"; shift; exec "$@"', "sh",
            pid_file, self.server, "--config", config,
        ]
        if password:
            argv += ["--bootstrap-user", "admin", "--bootstrap-password-stdin"]
        root("rm", "-f", pid_file)
        log_path = os.path.join(os.environ.get("RUNNER_TEMP", "/tmp"), "offline-switch.log")
        with open(log_path, "w", encoding="utf-8") as log:
            child = subprocess.Popen(
                argv, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT,
                text=True, cwd=self.base,
            )
        child.stdin.write((password or "") + "\n")
        child.stdin.close()
        deadline = time.monotonic() + DEADLINE
        try:
            while True:
                with open(log_path, encoding="utf-8", errors="replace") as log:
                    said = log.read()
                if READY in said:
                    break
                if child.poll() is not None or time.monotonic() > deadline:
                    raise Failed("the server run by the data owner did not start")
                time.sleep(0.2)
            if while_ready:
                listening = LISTENING.search(ANSI.sub("", said))
                if not listening:
                    raise Failed("the server did not report its listener")
                while_ready(int(listening.group(1)))
            root("kill", "-TERM", root("cat", pid_file).stdout.strip())
            code = child.wait(timeout=DEADLINE)
        finally:
            with open(log_path, encoding="utf-8", errors="replace") as log:
                print(log.read(), flush=True)
            if child.poll() is None:
                left = root("cat", pid_file, check=False).stdout.strip()
                if left:
                    root("kill", "-KILL", left, check=False)
        if code != 0:
            raise Failed("the server stopped with code %d" % code)
        self.require_owned()

    def shell(self, home, *command, stdin="", expect=0):
        """One batch command of the administrative shell, run by the runner.

        Every command logs in. The server limits logins of one address and
        answers a limited one like a failed one, so that one is tried again."""
        for _ in range(5):
            done = self.shell_once(home, command, stdin)
            if '"code":"authentication_failed"' not in done.stdout:
                break
            time.sleep(3)
        if done.returncode != expect:
            raise Failed("shell command failed: %s" % " ".join(command))
        return done

    def shell_once(self, home, command, stdin):
        done = subprocess.run(
            [self.server, "shell", "--profile", "switch", "--secret-stdin", "--", *command],
            input=PASSWORD + "\n" + stdin,
            capture_output=True,
            text=True,
            timeout=DEADLINE,
            cwd=self.base,
            env=dict(os.environ, XDG_CONFIG_HOME=home),
        )
        print(
            "$ shell %s -> %d\n%s%s" % (" ".join(command), done.returncode, done.stdout, done.stderr),
            flush=True,
        )
        return done

    def seed_rows(self, port):
        """Commit a row to `default.main`, so that it can be seeded."""
        with tempfile.TemporaryDirectory(dir=os.environ.get("RUNNER_TEMP")) as home:
            # The shell takes a profile from private directories only.
            profiles = home
            for name in ("shamir-shell", "profiles"):
                profiles = os.path.join(profiles, name)
                os.mkdir(profiles, 0o700)
            profile = os.path.join(profiles, "switch.ktav")
            descriptor = os.open(profile, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(descriptor, "w", encoding="utf-8") as out:
                out.write(PROFILE.format(port=port))
            os.chmod(profile, 0o600)
            # Without a pin the shell refuses and shows the one presented.
            refusal = self.shell(home, "ping", expect=6)
            pin = re.search(r"server presented pin: ([0-9a-f]{64})", refusal.stderr)
            if not pin:
                raise Failed("the shell showed no pin")
            with open(profile, "a", encoding="utf-8") as out:
                out.write("pin: %s\n" % pin.group(1))
            self.shell(home, "table", "create", "main", TABLE, "--yes")
            document = json.dumps({"table": TABLE, "rows": [{"name": "seeded"}]})
            self.shell(home, "data", "insert", "default", "--yes", stdin=document)

    def refused(self, name, data, why):
        """`data` is refused, and nothing in it changes."""
        def listing():
            found = root("find", data, "-printf", "%P %U %G %m %s %T@\\n").stdout
            return sorted(found.splitlines())

        before = listing()
        config = self.config(name, data)
        done = root(self.server, "--config", config, "doctor", check=False, cwd=self.base)
        if done.returncode == 0 or REFUSAL not in done.stderr or why not in done.stderr:
            raise Failed("not refused as expected: %s" % name)
        if listing() != before:
            raise Failed("a refused command changed the data: %s" % name)


def offline_commands(fixture, config):
    out = fixture.out
    fixture.command(config, "doctor")
    fixture.command(config, "access-tree")
    fixture.command(config, "backup", "--to", out + "/backups")
    fixture.command(config, "logical-export", "--db", "default", "--output", out + "/default.dump")
    fixture.command(
        config, "logical-import", "--input", out + "/default.dump", "--target", out + "/imported"
    )
    # An export refuses a repository nobody has committed to.
    fixture.serve(config, while_ready=fixture.seed_rows)
    repo = ("--db", "default", "--repo", "main")
    exported = fixture.command(config, "replication-seed-export", *repo, "--out", out + "/seed")
    digest = next(
        line.split(": ", 1)[1].strip()
        for line in exported.stdout.splitlines()
        if line.startswith("manifest sha256: ")
    )
    holds = fixture.command(config, "replication-seed-holds", *repo)
    hold = next(line for line in holds.stdout.splitlines() if line.startswith("hold "))
    fixture.command(
        config, "replication-seed-holds", *repo, "--release", hold.split()[1].rstrip(":")
    )
    fixture.command(
        fixture.config("follower", out + "/follower"),
        "replication-seed-install", *repo, "--artifact", out + "/seed",
        "--manifest-digest", digest, "--subscription", "sub", "--upstream", "127.0.0.1:1",
        "--publication", "pub", "--profile", "profile",
    )
    fixture.command(config, "format-migrate")
    snapshot = root(
        "find", out + "/backups", "-mindepth", "1", "-maxdepth", "1", "-type", "d"
    ).stdout.strip()
    # The parent is root's: root restores and hands the result to the owner.
    fixture.command(config, "restore", "--from", snapshot)
    fixture.command(
        config, "release-quarantine", "--user", "admin", stdin=NEW_PASSWORD + "\n"
    )
    fixture.command(config, "recover-superuser", "--user", "admin", notice=False)


def refusals(fixture):
    copies = (
        # `users/` of another account.
        ("foreign-users", OWNER, "0700", None, "have different owners"),
        # The directory above the data is another account's.
        ("foreign-parent", STRANGER, "0755", None, "belongs to another account"),
        # The data owner's group can rename what lies above the data.
        ("group-parent", "root", "0775", fixture.gid, "others can create or rename"),
    )
    for name, user, mode, group, why in copies:
        parent = fixture.directory(name, user, mode, group)
        data = parent + "/data"
        root("cp", "-a", fixture.data, data)
        if name == "foreign-users":
            root("chown", "-R", STRANGER, data + "/users")
        fixture.refused(name, data, why)


def check(binary):
    fixture = Fixture(binary)
    try:
        config = fixture.config("server", fixture.data)
        fixture.serve(config, password=PASSWORD)
        offline_commands(fixture, config)
        fixture.serve(config)
        refusals(fixture)
    finally:
        root("rm", "-rf", "--", fixture.base, check=False)
        for name in (OWNER, STRANGER):
            root("userdel", name, check=False)


def main(argv):
    if len(argv) != 1 or not sys.platform.startswith("linux"):
        print("usage (Linux only): switch_check.py SERVER_BINARY", file=sys.stderr)
        return 2
    try:
        check(os.path.abspath(argv[0]))
    except (Failed, StopIteration, subprocess.TimeoutExpired) as error:
        print("::error::offline account switch: %r" % error, flush=True)
        return 1
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write("result=passed\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
