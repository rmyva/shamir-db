#!/usr/bin/env python3
"""Every Rust test of the repository runs somewhere in CI.

Two questions, answered from the sources and the CI files alone:
1. Is each test compiled and run by some lane of the whole-repository run
   (features, operating system, loom, target kind)? A lane counts only while
   the command that makes it is still in its workflow.
2. Does a change of only the file that holds a test select a run that
   executes it (the matrix selection of pull requests)?
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "../../../.."))
sys.path.insert(0, os.path.join(ROOT, "scripts/ci/matrix"))

from checks import _code_mask  # noqa: E402
from selection import load_edges, norm, select_matrix  # noqa: E402

CI = ".github/workflows/ci.yml"

# (name, operating systems, target kinds, packages or None for all, extra features, loom,
#  text that must be present in ci.yml)
LANES = (
    ("lib", ("linux", "windows"), ("lib", "proc-macro"), None, (), False,
     "./scripts/test.sh --from-archive"),
    ("integration", ("linux", "windows"), ("test",), None, (), False,
     "./scripts/test.sh --integration --locked"),
    ("server-bins", ("linux",), ("bin",), ("shamir-server",), (), False,
     "./scripts/test.sh --full --locked -p shamir-server --bins"),
    ("sdk-query-builder", ("linux",), ("lib", "test"), ("shamir-sdk",), ("query-builder",), False,
     "./scripts/test.sh -p shamir-sdk --features query-builder"),
    ("loom-engine-table", ("linux",), ("lib",), ("shamir-engine-table",), ("loom",), True,
     "cargo nextest run -p shamir-engine-table --features loom"),
    ("loom-metrics", ("linux",), ("lib",), ("shamir-metrics",), ("loom",), True,
     "cargo nextest run -p shamir-metrics --features loom"),
    ("loom-index-core", ("linux",), ("lib",), ("shamir-index-core",), ("loom",), True,
     "cargo nextest run -p shamir-index-core --features loom"),
    ("loom-tx", ("linux",), ("lib",), ("shamir-tx",), ("loom",), True,
     "cargo nextest run -p shamir-tx --features loom"),
    ("loom-server-security", ("linux",), ("lib",), ("shamir-server-security",), ("loom",), True,
     "cargo nextest run -p shamir-server-security --features loom"),
)

# The loom job runs when the engine or one of these is selected (its `if:`).
LOOM_SELECTORS = ("shamir-index-core", "shamir-metrics", "shamir-server-security", "shamir-tx")

# Tests that no lane runs on purpose: "path::function" -> why.
NOT_RUN_OK = {
    "crates/engine/shamir-db/src/shamir_db/tests/repo/boot_cost2_tests.rs":
        "measurement: prints timings, asserts nothing",
    "crates/engine/shamir-db/src/shamir_db/tests/system/system_metadata_tests.rs"
    "::unavailable_fjall_system_store_returns_error":
        "refusal of a build without fjall; no job builds shamir-db without it",
}

TEST_ATTR = re.compile(r"^(?:tokio::)?test\b")
TOKEN = re.compile(r"#!?\[|\bmod\s+(?:r#)?([A-Za-z_]\w*)\s*([;{])|\bfn\s+(?:r#)?([A-Za-z_$]\w*)|[{};]")


class CfgError(ValueError):
    pass


def parse_cfg(text):
    """`all(unix, feature = "x")` -> nested tuples."""
    tokens = re.findall(r'"[^"]*"|[A-Za-z_]\w*|[(),=]', text)
    position = 0

    def node():
        nonlocal position
        name = tokens[position]
        position += 1
        if position < len(tokens) and tokens[position] == "=":
            value = tokens[position + 1].strip('"')
            position += 2
            return ("eq", name, value)
        if position < len(tokens) and tokens[position] == "(":
            position += 1
            children = []
            while tokens[position] != ")":
                children.append(node())
                if tokens[position] == ",":
                    position += 1
            position += 1
            return (name, children)
        return ("flag", name)

    return node()


def evaluate(cfg, env):
    kind = cfg[0]
    if kind == "all":
        return all(evaluate(child, env) for child in cfg[1])
    if kind == "any":
        return any(evaluate(child, env) for child in cfg[1])
    if kind == "not":
        return not evaluate(cfg[1][0], env)
    if kind == "flag":
        name = cfg[1]
        if name in ("test", "debug_assertions"):
            return True
        if name in ("unix", "windows"):
            return (env["os"] == "windows") == (name == "windows")
        if name == "loom":
            return env["loom"]
        if name == "miri":
            return False
        raise CfgError(f"unknown cfg {name}")
    name, value = cfg[1], cfg[2]
    if name == "feature":
        return value in env["features"]
    if name == "target_os":
        return value == env["os"]
    if name == "target_family":
        return (value == "windows") == (env["os"] == "windows")
    if name == "target_arch":
        return value == "x86_64"
    if name == "target_pointer_width":
        return value == "64"
    raise CfgError(f"unknown cfg key {name}")


def _attribute(text, masked, start):
    """Return (inner, body, end) of the attribute that starts at `start`."""
    opening = masked.index("[", start)
    depth, end = 0, opening
    while end < len(masked):
        if masked[end] == "[":
            depth += 1
        elif masked[end] == "]":
            depth -= 1
            if depth == 0:
                break
        end += 1
    return masked[start + 1] == "!", text[opening + 1:end].strip(), end + 1


def _cfg_of(body):
    match = re.match(r"^cfg\s*\((.*)\)$", body, re.S)
    return parse_cfg(match.group(1)) if match else None


def scan(text):
    """Tests and child modules of one file.

    Returns (file cfgs, tests, modules); a test is (name, line, cfgs, ignored),
    a module is (name, inline directories, cfgs, path attribute).
    """
    masked = _code_mask(text)
    file_cfgs, tests, modules = [], [], []
    scopes, pending = [], []
    position = 0
    while True:
        match = TOKEN.search(masked, position)
        if not match:
            return file_cfgs, tests, modules
        token = match.group(0)
        position = match.end()
        if token.startswith("#"):
            inner, body, position = _attribute(text, masked, match.start())
            if inner:
                cfg = _cfg_of(body)
                if cfg:
                    (scopes[-1][1] if scopes else file_cfgs).append(cfg)
            else:
                pending.append(body)
            continue
        cfgs = [cfg for cfg in map(_cfg_of, pending) if cfg]
        if match.group(1):
            name = match.group(1)
            outer = file_cfgs + [cfg for scope in scopes for cfg in scope[1]] + cfgs
            inline = [scope[0] for scope in scopes if scope[0]]
            if match.group(2) == ";":
                path = next((m.group(1) for body in pending
                             if (m := re.match(r'^path\s*=\s*"([^"]+)"', body))), None)
                modules.append((name, inline, outer, path))
            else:
                scopes.append((name, cfgs))
            pending = []
        elif match.group(3):
            if any(TEST_ATTR.match(body) for body in pending):
                everything = file_cfgs + [cfg for scope in scopes for cfg in scope[1]] + cfgs
                ignored = any(re.match(r"^ignore\b", body) for body in pending)
                line = text.count("\n", 0, match.start()) + 1
                tests.append((match.group(3), line, everything, ignored))
            pending = []
        else:
            if token == "{":
                scopes.append((None, cfgs))
            elif token == "}" and scopes:
                scopes.pop()
            pending = []


def walk_target(root, source, read, cache):
    """Yield (file, module path, tests, cfgs of the module chain) of a target."""
    stack = [(source, True, [], [])]
    seen = set()
    while stack:
        path, mod_rs, modpath, chain = stack.pop()
        if (path, tuple(modpath)) in seen:
            continue
        seen.add((path, tuple(modpath)))
        if path not in cache:
            text = read(path)
            cache[path] = None if text is None else scan(text)
        if cache[path] is None:
            continue
        file_cfgs, tests, modules = cache[path]
        yield path, modpath, tests, chain
        directory = os.path.dirname(path)
        stem = os.path.splitext(os.path.basename(path))[0]
        own = directory if mod_rs or stem == "mod" else f"{directory}/{stem}"
        for name, inline, cfgs, attribute in modules:
            child_chain = chain + cfgs
            if attribute:
                base = "/".join([own] + inline) if inline else directory
                child = norm(os.path.normpath(os.path.join(base, attribute)))
                stack.append((child, True, modpath + inline + [name], child_chain))
                continue
            base = "/".join([own] + inline)
            flat = norm(os.path.normpath(f"{base}/{name}.rs"))
            nested = norm(os.path.normpath(f"{base}/{name}/mod.rs"))
            child = flat if os.path.isfile(os.path.join(root, flat)) else nested
            stack.append((child, child == nested, modpath + inline + [name], child_chain))


def compiled_tests(root, metadata, read):
    """(package, target kind, target name, file, module path, function, line, cfgs, ignored)."""
    cache, rows = {}, []
    for package in metadata["packages"]:
        for target in package.get("targets", ()):
            kinds = target.get("kind", ())
            kind = next((k for k in ("lib", "proc-macro", "bin", "test", "bench", "example")
                         if k in kinds), "lib" if set(kinds) & {"rlib", "cdylib"} else None)
            if kind is None or not target.get("test", True):
                continue
            source = norm(os.path.relpath(target["src_path"], root))
            required = [("eq", "feature", name) for name in target.get("required-features", ())]
            for path, modpath, tests, chain in walk_target(root, source, read, cache):
                for name, line, cfgs, ignored in tests:
                    rows.append((package["name"], kind, target["name"], path, "::".join(modpath),
                                 name, line, tuple(required + chain + cfgs), ignored))
    return rows, cache


def unified_features(metadata, selected):
    """Features each package gets when cargo tests exactly the `selected` packages."""
    packages = {p["name"]: p for p in metadata["packages"]}
    enabled = {name: set() for name in packages}
    visited, queue = set(), []

    def enable(name, feature):
        if feature not in enabled[name]:
            enabled[name].add(feature)
            queue.append((name, feature))

    def depend(owner, with_dev):
        for dep in packages[owner].get("dependencies", ()):
            target = dep["name"]
            if target not in packages or dep.get("optional"):
                continue
            if dep.get("kind") == "dev" and not with_dev:
                continue
            if dep.get("uses_default_features", True) and "default" in packages[target].get("features", {}):
                enable(target, "default")
            for feature in dep.get("features", ()):
                enable(target, feature)
            if target not in visited:
                visited.add(target)
                depend(target, False)

    for name in selected:
        if "default" in packages[name].get("features", {}):
            enable(name, "default")
        visited.add(name)
        depend(name, True)
    drain(packages, enabled, queue)
    return enabled


def drain(packages, enabled, queue):
    while queue:
        name, feature = queue.pop()
        for item in packages[name].get("features", {}).get(feature, ()):
            if item.startswith("dep:"):
                continue
            owner, _, inner = item.partition("/")
            owner, inner = (owner.rstrip("?"), inner) if inner else (name, item)
            if owner in packages and inner not in enabled[owner]:
                enabled[owner].add(inner)
                queue.append((owner, inner))


def lane_features(metadata, lane, cache):
    name, _, _, only, extra, _, _ = lane
    if name not in cache:
        packages = {p["name"]: p for p in metadata["packages"]}
        selected = only if only else tuple(packages)
        enabled = unified_features(metadata, [s for s in selected if s in packages])
        queue = []
        for package in only or ():
            for feature in extra:
                if package in enabled:
                    enabled[package].add(feature)
                    queue.append((package, feature))
        drain(packages, enabled, queue)
        cache[name] = enabled
    return cache[name]


def runs_in(cfgs, package, features, os_name, loom):
    env = {"os": os_name, "features": features.get(package, set()), "loom": loom}
    return all(evaluate(cfg, env) for cfg in cfgs)


def lane_findings(metadata, rows, workflow_text):
    findings, cache = [], {}
    for lane in LANES:
        if lane[6] not in workflow_text:
            findings.append(f"{CI}: lane {lane[0]} is gone: no `{lane[6]}`")
    live = [lane for lane in LANES if lane[6] in workflow_text]
    for package, kind, _, path, _, name, line, cfgs, ignored in rows:
        if path in NOT_RUN_OK or f"{path}::{name}" in NOT_RUN_OK:
            continue
        if ignored:
            findings.append(f"{path}:{line}: {name} is #[ignore]: no job runs it")
            continue
        covered = any(
            kind in kinds and (only is None or package in only)
            and any(runs_in(cfgs, package, lane_features(metadata, lane, cache), os_name, loom)
                    for os_name in systems)
            for lane in live
            for _, systems, kinds, only, _, loom, _ in [lane])
        if not covered:
            findings.append(f"{path}:{line}: {package} {kind} test {name} runs in no CI job")
    return findings


def selection_findings(metadata, rows, root, edges, read, sources):
    """A change of the file that holds a test must select a run that executes it."""
    packages = {p["name"] for p in metadata["packages"]}
    by_file = {}
    for row in rows:
        if not row[8] and f"{row[3]}::{row[5]}" not in NOT_RUN_OK:
            by_file.setdefault(row[3], []).append(row)
    feature_cache, findings = {}, []
    for path, tests in sorted(by_file.items()):
        matrix = select_matrix([path], metadata, root, content_provider=read,
                               edge_config=edges, source_paths=sources)
        crates = {c["name"]: c for c in matrix["crates"]}
        selected = tuple(sorted(name for name, c in crates.items()
                                if name in packages and (c["lib"] or c["integration"])))
        if selected not in feature_cache:
            feature_cache[selected] = unified_features(metadata, selected)
        features = feature_cache[selected]
        engine = matrix["flags"]["engine"]
        server_integration = bool(crates.get("shamir-server", {}).get("integration"))
        for package, kind, target, _, _, name, line, cfgs, _ in tests:
            item = crates.get(package)
            loom = not any(runs_in(cfgs, package, features, os_name, False)
                           for os_name in ("linux", "windows"))
            if loom:
                runs = engine or (package in LOOM_SELECTORS and package in crates)
            elif package == "shamir-sdk" and matrix["flags"]["wasm32"]:
                runs = True
            elif item is None:
                runs = False
            else:
                if kind in ("lib", "proc-macro"):
                    selected_target = item["lib"]
                elif kind == "test":
                    wanted = item["integration"]
                    selected_target = wanted == "all" or target in wanted
                else:
                    selected_target = package == "shamir-server" and server_integration
                runs = selected_target and any(runs_in(cfgs, package, features, os_name, False)
                                               for os_name in ("linux", "windows"))
            if not runs:
                findings.append(f"{path}:{line}: a pull request that changes only this file "
                                f"does not run {package} {kind} test {name}")
                break
    return findings


def unreached_findings(root, sources, scanned):
    findings = []
    for path in sources:
        if not path.endswith(".rs") or not path.startswith(("crates/", "vendor/")) or path in scanned:
            continue
        with open(os.path.join(root, path), encoding="utf-8") as stream:
            text = stream.read()
        if "test]" not in text and "test(" not in text:
            continue
        if scan(text)[1]:
            findings.append(f"{path}:1: holds tests but no target compiles it")
    return findings


# Lib tests of shamir-db that fsync a real disk run one at a time
# (.config/nextest.toml, group fsync-heavy). A file is such when it names the
# on-disk store; the families below open it through a shared helper.
FSYNC_STORE = re.compile(r"SystemStoreConfig::Fjall|BoxRepoFactory::fjall")
FSYNC_HELPER_FAMILIES = ("/reclaim/tests/", "/schema_migrations/function_family/")
FSYNC_FILTER = re.compile(r'^filter = "package\(shamir-db\) and test\(/(.*)/\)"$', re.M)


def fsync_findings(rows, read, nextest_text):
    filters = FSYNC_FILTER.findall(nextest_text)
    if not filters or len(set(filters)) != 1:
        return [".config/nextest.toml: the fsync-heavy filters of shamir-db differ or are gone"]
    listed = re.compile(filters[0])
    findings, uses = [], {}
    for package, kind, _, path, modpath, name, _, _, ignored in rows:
        if package != "shamir-db" or kind != "lib" or ignored:
            continue
        if path not in uses:
            uses[path] = (any(part in path for part in FSYNC_HELPER_FAMILIES)
                          or bool(FSYNC_STORE.search(read(path) or "")))
        if uses[path] and not listed.search(f"{modpath}::{name}"):
            findings.append(f"{path}: {modpath} fsyncs a real disk but is not in the "
                            "fsync-heavy group of .config/nextest.toml")
    return list(dict.fromkeys(findings))


def check(root, metadata, edge_text, workflow_text):
    def read(path):
        try:
            with open(os.path.join(root, path), encoding="utf-8") as stream:
                return stream.read()
        except OSError:
            return None

    listing = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True)
    sources = sorted(item.decode("utf-8") for item in listing.stdout.split(b"\0") if item)
    rows, scanned = compiled_tests(root, metadata, read)
    findings = unreached_findings(root, sources, scanned)
    findings += lane_findings(metadata, rows, workflow_text)
    findings += fsync_findings(rows, read, read(".config/nextest.toml") or "")
    findings += selection_findings(metadata, rows, root, load_edges(edge_text), read, sources)
    return rows, findings


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metadata", help="output of `cargo metadata --no-deps`")
    args = parser.parse_args(argv)
    if args.metadata:
        with open(args.metadata, encoding="utf-8") as stream:
            metadata = json.load(stream)
    else:
        metadata = json.loads(subprocess.run(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            cwd=ROOT, capture_output=True, check=True, text=True).stdout)
    with open(os.path.join(ROOT, "scripts/ci/matrix/edges.toml"), encoding="utf-8") as stream:
        edge_text = stream.read()
    with open(os.path.join(ROOT, CI), encoding="utf-8") as stream:
        workflow_text = stream.read()
    rows, findings = check(ROOT, metadata, edge_text, workflow_text)
    for finding in findings:
        print(finding)
    print(f"test coverage: {len(rows)} compiled tests, {len(findings)} finding(s)")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
