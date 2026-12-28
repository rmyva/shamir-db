#!/usr/bin/env python3
"""Repeat a diagnostic test command: keep every full log, report a total status.

The series goes on after a failed run; the exit status is 1 when any run failed
or printed none of the required measurement lines.
"""
import argparse
import re
import subprocess
import sys


def run_once(command, log_path, echo):
    lines = []
    with open(log_path, "w", encoding="utf-8", newline="\n") as log:
        try:
            process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        except OSError as error:
            message = f"cannot start {command[0]}: {error}"
            log.write(message + "\n")
            print(message, flush=True)
            return 127, lines
        for raw in process.stdout:
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            lines.append(line)
            log.write(line + "\n")
            log.flush()
            if echo:
                print(line, flush=True)
        return process.wait(), lines


def selected(lines, show, context, after):
    """Lines matching `show`, plus `after` lines behind each `context` match, in log order."""
    keep = set()
    for index, line in enumerate(lines):
        if show and show.search(line):
            keep.add(index)
        if context and context.search(line):
            keep.update(range(index, min(index + after + 1, len(lines))))
    return [lines[index] for index in sorted(keep)]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, required=True)
    parser.add_argument("--log-prefix", required=True)
    parser.add_argument("--echo", action="store_true", help="stream the whole output")
    parser.add_argument("--require", help="regex a run must print to count as measured")
    parser.add_argument("--always", help="regex of lines shown for every run")
    parser.add_argument("--on-failure", help="regex of lines shown for a failed run")
    parser.add_argument("--context", help="regex whose following lines are shown for a failed run")
    parser.add_argument("--after", type=int, default=0)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command or args.runs < 1:
        parser.error("a command and at least one run are required")
    require, always, on_failure, context = (
        re.compile(pattern) if pattern else None
        for pattern in (args.require, args.always, args.on_failure, args.context)
    )
    failed, unmeasured = [], []
    for run in range(1, args.runs + 1):
        print(f"--- run {run}/{args.runs} ---", flush=True)
        log_path = f"{args.log_prefix}-{run}.log"
        code, lines = run_once(command, log_path, args.echo)
        if always and not args.echo:
            for line in selected(lines, always, None, 0):
                print(line, flush=True)
        print(f"exit={code}", flush=True)
        if code != 0:
            failed.append(run)
            if not args.echo:
                for line in selected(lines, on_failure, context, args.after):
                    print(line[:300], flush=True)
                print(f"full output: {log_path}", flush=True)
        if require and not any(require.search(line) for line in lines):
            unmeasured.append(run)
            print(f"no measurement in {log_path}", flush=True)
    print(f"runs={args.runs} failed={failed} without_measurement={unmeasured}", flush=True)
    return 1 if failed or unmeasured else 0


if __name__ == "__main__":
    sys.exit(main())
