#!/usr/bin/env python3
"""Raw table handles stay inside the engine family.

`TableManager::{info_store, data_store, interner}` are `#[doc(hidden)] pub` for
the engine crates only. Every `.rs` file of `crates/` is read, so the gate runs
on every pull request, whatever it changes.
"""
from __future__ import annotations

import os
import sys

FORBIDDEN = (".data_store(", ".info_store(", ".interner(")

ENGINE_FAMILY = {
    "shamir-engine-repo", "shamir-engine-table", "shamir-engine-tx",
    "shamir-engine", "shamir-engine-query", "shamir-engine-validator",
}

# Path under crates/ -> the receiver that makes the call something else.
ALLOWED = {
    "engine/shamir-db/src/shamir_db/system_store/store.rs":
        "SystemStore helpers call TableManager::interner() on the system table",
}


def violations(crates_root):
    """(number of files read, findings)."""
    found, scanned = [], 0
    for current, directories, files in os.walk(crates_root):
        directories[:] = sorted(d for d in directories if d not in ("target", "vendor", "node_modules"))
        for name in sorted(files):
            if not name.endswith(".rs"):
                continue
            path = os.path.join(current, name)
            relative = os.path.relpath(path, crates_root).replace("\\", "/")
            scanned += 1
            # crates/<group>/<crate>/...
            if relative.split("/")[1] in ENGINE_FAMILY or relative in ALLOWED:
                continue
            with open(path, encoding="utf-8") as stream:
                text = stream.read()
            found.extend(f"crates/{relative}: contains `{needle}`, reserved for the engine family"
                         for needle in FORBIDDEN if needle in text)
    return scanned, found


def main():
    root = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../../../crates"))
    scanned, found = violations(root)
    for finding in found:
        print(finding)
    if scanned < 100:
        print(f"only {scanned} files read: the walk is broken")
        return 1
    print(f"engine handles: {scanned} files, {len(found)} finding(s)")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
