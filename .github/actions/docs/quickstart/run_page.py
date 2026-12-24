"""Run the quick start page as written against a built shamir-server.

usage: run_page.py SERVER_BIN PAGE.md

What a reader does by hand is replaced in three places only: the build step is
skipped (the job has the binary), the password comes from standard input
instead of the prompt, and a command typed in the interactive shell is run as
one batch command. Everything else is taken from the page.

Results are checked against comments that follow a block or a command block:
`<!-- expect: A, B; not: C -->`. A page without them, or with a block this
script does not understand, fails.
"""
import json
import os
import pathlib
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

DATA_DIR = pathlib.Path("/tmp/shamir-quickstart")
BOOT_SECONDS = 90
COMMAND_SECONDS = 60
BLOCK = re.compile(
    r"(?:Save as `(?P<name>[\w.-]+)`[^\n]*\n(?:[^\n`]+\n)*\n)?"
    r"```(?P<lang>\w+)\n(?P<body>.*?)^```\n"
    r"(?:\n?<!-- expect: (?P<expect>[^>]*?) -->\n)?",
    re.S | re.M,
)
# Each batch command logs in anew, and a server that has just started admits only
# a few logins a second from one network. A reader types more slowly than that.
PACE_SECONDS = 1
PIN_PLACEHOLDER = "<the 64 characters>"


def fail(message):
    sys.exit(f"::error::quick start: {message}")


def expectations(text):
    wanted, _, unwanted = (text or "").partition("; not:")
    split = lambda part: [item.strip() for item in part.split(",") if item.strip()]
    return split(wanted), split(unwanted)


class Page:
    def __init__(self, server, work):
        self.work = work
        self.env = {
            "HOME": str(work),
            "PATH": f"{pathlib.Path(server).parent}:{os.environ['PATH']}",
        }
        self.password = None
        self.daemon = None
        self.exit_code = None
        self.watch = None
        self.commands = 0
        self.checked = 0

    def bash(self, script, stdin=""):
        return subprocess.run(
            ["bash", "-c", script], cwd=self.work, env=self.env, input=stdin,
            capture_output=True, text=True, timeout=COMMAND_SECONDS,
        )

    def shell(self, line):
        return [
            "shamir-server", "shell", "--profile", "local", "--secret-stdin", "--",
            *shlex.split(line),
        ]

    def start(self, script):
        found = re.search(r"printf '%s\\n' '([^']+)'", script)
        if not found:
            fail("the start command no longer names a password")
        self.password = found.group(1) + "\n"
        self.log = open(self.work / "server.log", "w+")
        # The stop signals the whole group: bash ignores it and ends with the
        # server's status; the server installs its own handler.
        self.daemon = subprocess.Popen(
            ["bash", "-c", "trap '' TERM\n" + script], cwd=self.work, env=self.env,
            stdout=self.log, stderr=subprocess.STDOUT, start_new_session=True,
        )

    def first_call(self, script):
        """The page's first call: it must be refused and show the pin."""
        script = script.replace("--secret-prompt", "--secret-stdin")
        deadline = time.monotonic() + BOOT_SECONDS
        while True:
            done = self.bash("set -e\n" + script, self.password)
            pin = re.search(r"server presented pin: ([0-9a-f]{64})\b", done.stderr)
            if pin:
                if done.returncode == 0:
                    fail("a server without a pin was accepted")
                self.pin = pin.group(1)
                return
            if self.daemon.poll() is not None:
                fail("the server stopped before the first call")
            if time.monotonic() > deadline:
                fail(f"no pin within {BOOT_SECONDS} s: {done.stderr}")
            time.sleep(1)

    def add_pin(self, script):
        lines = [line for line in script.splitlines() if PIN_PLACEHOLDER in line]
        done = self.bash("\n".join(lines).replace(PIN_PLACEHOLDER, self.pin))
        if done.returncode:
            fail(f"adding the pin failed: {done.stderr}")
        self.command("ping", [], [])

    def command(self, line, wanted, unwanted):
        time.sleep(PACE_SECONDS)
        if line.startswith("data watch"):
            self.watch = subprocess.Popen(
                self.shell(line), cwd=self.work, env=self.env, text=True,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            )
            self.watch.stdin.write(self.password)
            self.watch.stdin.close()
            self.watch.stdin = None
            self.watch_expect = (line, wanted, unwanted)
            # Time to log in and subscribe; the watch itself lasts longer.
            time.sleep(5)
            return
        done = subprocess.run(
            self.shell(line), cwd=self.work, env=self.env, input=self.password,
            capture_output=True, text=True, timeout=COMMAND_SECONDS,
        )
        self.check(line, done.returncode, done.stdout, done.stderr, wanted, unwanted)

    def check(self, line, code, out, err, wanted, unwanted):
        self.commands += 1
        print(f"$ {line}\n{out}{err}", flush=True)
        if code:
            fail(f"`{line}` ended with {code}")
        for item in wanted:
            self.checked += 1
            if item not in out:
                fail(f"`{line}` did not show {item!r}")
        for item in unwanted:
            self.checked += 1
            if item in out:
                fail(f"`{line}` showed {item!r}")

    def finish_watch(self):
        if self.watch is None:
            fail("the page has no watch")
        out, err = self.watch.communicate(timeout=COMMAND_SECONDS)
        line, wanted, unwanted = self.watch_expect
        self.check(line, self.watch.returncode, out, err, wanted, unwanted)

    def block(self, found):
        lang, body, name = found["lang"], found["body"], found["name"]
        wanted, unwanted = expectations(found["expect"])
        if lang in ("ktav", "json"):
            if not name:
                fail(f"a {lang} block without a file name:\n{body}")
            if lang == "json":
                json.loads(body)
            (self.work / name).write_text(body, encoding="utf-8")
        elif lang == "bash":
            if "cargo build" in body:
                return
            if "--bootstrap-password-stdin" in body:
                self.start(body)
            elif PIN_PLACEHOLDER in body:
                self.add_pin(body)
            elif "profiles/local.ktav" in body:
                self.first_call(body)
            else:
                fail(f"unknown bash block:\n{body}")
        elif lang == "text":
            if body.startswith("server presented pin:"):
                return
            for line in filter(None, map(str.strip, body.splitlines())):
                self.command(line, wanted, unwanted)
        else:
            fail(f"unknown block language {lang!r}")

    def stop(self):
        if self.watch is not None and self.watch.poll() is None:
            self.watch.kill()
        if self.daemon is None:
            return
        if self.daemon.poll() is None:
            os.killpg(self.daemon.pid, signal.SIGTERM)
            try:
                self.daemon.wait(timeout=COMMAND_SECONDS)
            except subprocess.TimeoutExpired:
                os.killpg(self.daemon.pid, signal.SIGKILL)
        self.exit_code = self.daemon.wait()
        self.log.seek(0)
        print("--- server log\n" + self.log.read(), flush=True)


def main():
    server, page_path = sys.argv[1:]
    text = pathlib.Path(page_path).read_text(encoding="utf-8")
    if DATA_DIR.exists():
        fail(f"{DATA_DIR} exists already")
    blocks = list(BLOCK.finditer(text))
    if len(blocks) != len(re.findall(r"^```\w+$", text, re.M)):
        fail("some blocks of the page were not recognised")
    work = pathlib.Path(tempfile.mkdtemp(prefix="quickstart-"))
    page = Page(server, work)
    try:
        for found in blocks:
            page.block(found)
        page.finish_watch()
    finally:
        page.stop()
        shutil.rmtree(DATA_DIR, ignore_errors=True)
        shutil.rmtree(work, ignore_errors=True)
    if page.exit_code != 0:
        fail(f"the server stopped with {page.exit_code} instead of 0")
    if page.checked == 0:
        fail("the page names no expected result")
    print(f"quick start: {page.commands} commands, {page.checked} results checked")


if __name__ == "__main__":
    main()
