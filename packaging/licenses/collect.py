#!/usr/bin/env python3
"""Collect locked dependency license texts into a stable plain-text notice."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
import zipfile
from collections import deque

ROOT = pathlib.Path(__file__).resolve().parents[2]
EVIDENCE = ROOT / "packaging" / "licenses" / "evidence.toml"
LICENSE_PREFIXES = ("license", "licence", "copying", "unlicense", "copyright", "notice", "exception")
USED_EVIDENCE: set[tuple[str, str, str, str, str, str]] = set()


class CollectionError(Exception):
    pass


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def normalize(data: bytes, identity: str) -> bytes:
    try:
        return data.decode("utf-8").replace("\r\n", "\n").replace("\r", "\n").encode("utf-8")
    except UnicodeDecodeError as exc:
        raise CollectionError(f"{identity}: legal text is not UTF-8") from exc


def is_legal_name(path: str) -> bool:
    name = pathlib.PurePosixPath(path).name.casefold()
    return name.startswith(LICENSE_PREFIXES)


def collect_directory(root: pathlib.Path, declared: str = "") -> list[tuple[str, bytes]]:
    declared_path = pathlib.PurePosixPath(declared.replace("\\", "/")) if declared else None
    if declared_path and (declared_path.is_absolute() or ".." in declared_path.parts):
        raise CollectionError("license-file escapes its source package")
    files = []
    for path in sorted(root.rglob("*"), key=lambda item: item.as_posix().casefold()):
        if not path.is_file() or path.is_symlink():
            continue
        # A nested package is its own evidence owner: its legal files never count for this one.
        if "node_modules" in path.relative_to(root).parts:
            continue
        relative = path.relative_to(root).as_posix()
        if is_legal_name(relative) or declared_path and relative == declared_path.as_posix():
            try:
                files.append((relative, path.read_bytes()))
            except OSError as exc:
                raise CollectionError("cannot read a package legal file") from exc
    return files


def collect_archive(path: pathlib.Path, declared: str = "") -> tuple[dict, list[tuple[str, bytes]]]:
    try:
        with tarfile.open(path, "r:gz") as archive:
            members = [item for item in archive.getmembers() if item.isfile() and ".." not in pathlib.PurePosixPath(item.name).parts]
            if declared:
                declared_path = pathlib.PurePosixPath(declared.replace("\\", "/"))
                if declared_path.is_absolute() or ".." in declared_path.parts:
                    raise CollectionError("declared registry license-file escapes package")
            # The package manifest is <name>-<version>/Cargo.toml; nested fixture manifests do not count.
            manifests = [item for item in members
                         if len(pathlib.PurePosixPath(item.name).parts) == 2 and pathlib.PurePosixPath(item.name).name == "Cargo.toml"]
            if len(manifests) != 1:
                raise CollectionError("locked archive has an ambiguous manifest")
            manifest_stream = archive.extractfile(manifests[0])
            if manifest_stream is None:
                raise CollectionError("locked archive manifest is unreadable")
            manifest = tomllib.loads(manifest_stream.read().decode("utf-8"))
            package = manifest.get("package", {})
            license_file = package.get("license-file", "")
            if license_file:
                declared = license_file
            chosen = []
            for item in members:
                name = item.name.replace("\\", "/")
                relative = pathlib.PurePosixPath(name)
                if not is_legal_name(name) and not (declared and relative.as_posix().endswith("/" + declared.replace("\\", "/"))):
                    continue
                stream = archive.extractfile(item)
                if stream is not None:
                    chosen.append((name, stream.read()))
            return package, chosen
    except (OSError, tarfile.TarError, tomllib.TOMLDecodeError, UnicodeDecodeError) as exc:
        raise CollectionError("cannot inspect the checksum-verified registry archive") from exc


def expression_tree(expression: str) -> tuple:
    """Parse an SPDX expression into a tree: WITH > AND > OR, parentheses honored."""
    source = expression.replace("/", " OR ")
    tokens = re.findall(r"\(|\)|\bAND\b|\bOR\b|\bWITH\b|[A-Za-z0-9.+-]+", source, re.IGNORECASE)
    if not tokens or "".join(tokens).casefold() != re.sub(r"\s+", "", source).casefold():
        raise CollectionError(f"unclassified license expression: {expression}")
    position = 0

    def parse_atom() -> tuple:
        nonlocal position
        token = tokens[position]
        if token.upper() in ("AND", "OR", "WITH") or token == ")":
            raise CollectionError(f"invalid license expression: {expression}")
        if token == "(":
            position += 1
            node = parse_or()
            if position >= len(tokens) or tokens[position] != ")":
                raise CollectionError(f"invalid license expression: {expression}")
            position += 1
            return node
        position += 1
        return ("term", token)

    def parse_with() -> tuple:
        nonlocal position
        node = parse_atom()
        while position < len(tokens) and tokens[position].upper() == "WITH":
            position += 1
            if position >= len(tokens) or tokens[position] in ("(", ")"):
                raise CollectionError(f"invalid license expression: {expression}")
            node = ("with", node, tokens[position])
            position += 1
        return node

    def parse_and() -> tuple:
        nonlocal position
        children = [parse_with()]
        while position < len(tokens) and tokens[position].upper() == "AND":
            position += 1
            if position >= len(tokens):
                raise CollectionError(f"invalid license expression: {expression}")
            children.append(parse_with())
        return children[0] if len(children) == 1 else ("and", children)

    def parse_or() -> tuple:
        nonlocal position
        children = [parse_and()]
        while position < len(tokens) and tokens[position].upper() == "OR":
            position += 1
            children.append(parse_and())
        return children[0] if len(children) == 1 else ("or", children)

    root = parse_or()
    if position != len(tokens):
        raise CollectionError(f"invalid license expression: {expression}")
    return root


def evaluate_tree(node: tuple, find_term, find_exception) -> tuple[dict[str, list[bytes]], list[str]]:
    """Return satisfied term texts and the ids whose text is missing."""
    kind = node[0]
    if kind == "term":
        bodies = find_term(node[1])
        return ({node[1]: bodies}, []) if bodies else ({}, [node[1]])
    if kind == "with":
        satisfied: dict[str, list[bytes]] = {}
        missing: list[str] = []
        if node[1][0] != "term":
            raise CollectionError("invalid license expression: WITH needs a plain license id")
        base = node[1][1]
        bodies = find_term(base)
        exception = find_exception(node[2])
        if bodies:
            satisfied[base] = bodies
        else:
            missing.append(base)
        if exception:
            satisfied[node[2]] = exception
        else:
            missing.append(node[2])
        return satisfied, missing
    if kind == "and":
        satisfied, missing = {}, []
        for child in node[1]:
            child_satisfied, child_missing = evaluate_tree(child, find_term, find_exception)
            for term, bodies in child_satisfied.items():
                satisfied.setdefault(term, []).extend(bodies)
            missing.extend(item for item in child_missing if item not in missing)
        return satisfied, missing
    if kind == "or":
        satisfied, collected_missing = {}, []
        for child in node[1]:
            child_satisfied, child_missing = evaluate_tree(child, find_term, find_exception)
            if child_missing:
                collected_missing.extend(item for item in child_missing if item not in collected_missing)
                continue
            for term, bodies in child_satisfied.items():
                satisfied.setdefault(term, []).extend(bodies)
        if satisfied:
            return satisfied, []
        return {}, collected_missing
    raise CollectionError(f"unknown license tree node: {kind}")


def legal_text(body: bytes) -> str:
    """Casefolded text with quotes removed and whitespace collapsed, so hard-wrapped
    or quoted ("AS IS") texts match the completeness markers. A leading line-comment
    marker (`//`, `#`, `;`, ` *`) is dropped, so a license kept as a source comment still matches."""
    lines = body.decode("utf-8", errors="ignore").casefold().splitlines()
    text = "\n".join(re.sub(r"^\s*(?:/{2,}|#+|;+|\*+(?!/))\s?", "", line) for line in lines)
    for quote in ('"', "“", "”", "'", "‘", "’"):
        text = text.replace(quote, "")
    return " ".join(text.split())


def term_match(term: str, name: str, body: bytes) -> bool:
    filename = pathlib.PurePosixPath(name).name.casefold().replace("_", "-")
    token = term.casefold().replace("-", "")
    text = legal_text(body)
    hints = {
        "mit": ("mit" in filename, "permission is hereby granted, free of charge" in text),
        "apache": ("apache" in filename, "apache license" in text or "licensed under the apache license" in text),
        "bsd": ("bsd" in filename, "redistribution and use in source and binary forms" in text),
        "isc": ("isc" in filename, "permission to use, copy, modify, and/or distribute" in text),
        "mpl": ("mpl" in filename, "mozilla public license" in text),
        "gpl": ("gpl" in filename, "gnu general public license" in text),
        "unlicense": ("unlicense" in filename, "unlicense" in text),
        "cc": ("cc" in filename, "creative commons" in text),
        "zlib": ("zlib" in filename, "permission is granted to anyone to use this software" in text),
        "bsl": ("bsl" in filename, "boost software license" in text),
        "cc0": ("cc0" in filename, "cc0 1.0 universal" in text),
        "unicode": ("unicode" in filename, "unicode license" in text),
        "cdla": ("cdla" in filename, "community data license agreement" in text),
        "openssl": ("openssl" in filename, "openssl license" in text),
    }
    for prefix, (by_name, by_text) in hints.items():
        if token.startswith(prefix):
            return by_name or by_text
    return token in filename.replace("-", "") or term.casefold() in text[:512]


def exception_present(exception: str, body: bytes) -> bool:
    text = legal_text(body)
    key = exception.casefold()
    if key.startswith("llvm-exception"):
        return "llvm exception" in text
    return key in text or key.replace("-", " ") in text


def complete_text(term: str, body: bytes) -> bool:
    text = legal_text(body)
    token = term.casefold().replace("-", "")
    requirements = {
        "mit": ("permission is hereby granted", "included in all copies", "provided as is"),
        "apache": ("end of terms and conditions", "redistribution", "limitation of liability"),
        "isc": ("permission to use, copy, modify, and/or distribute", "disclaim"),
        "0bsd": ("permission to use, copy, modify, and/or distribute", "disclaims all warranties"),
        "unlicense": ("this is free and unencumbered software released into the public domain", "for more information"),
        "bsd3": ("redistribution and use in source and binary forms", "neither the name", "disclaimer"),
        "bsd2": ("redistribution and use in source and binary forms", "disclaimer"),
        "bsd1": ("redistribution and use in source and binary forms", "disclaimer"),
        "mpl": ("mozilla public license", "definitions", "limitation of liability"),
        "gpl": ("gnu general public license", "terms and conditions"),
        "lgpl": ("gnu lesser general public license", "terms and conditions"),
        "zlib": ("this software is provided", "permission is granted to anyone to use this software for any purpose",
                 "altered source versions must be plainly marked"),
        "bsl": ("boost software license", "permission is hereby granted"),
        "cc0": ("cc0 1.0 universal", "waiver"),
        "unicode": ("unicode license", "permission is hereby granted"),
        "cdlapermissive": ("community data license agreement", "permissive"),
        "openssl": ("openssl license", "permission to use"),
    }
    if token.startswith("mit0"):
        # MIT-0 drops the notice-retention condition; the grant and the disclaimer are both required.
        return "permission is hereby granted" in text and "provided as is" in text
    if token.startswith("llvmexception"):
        return "llvm exception" in text and len(body) > 64
    if token.startswith("classpathexception"):
        return "classpath exception" in text and len(body) > 64
    if token.startswith("bsd-3"):
        expected = requirements["bsd3"]
    elif token.startswith("bsd-2"):
        expected = requirements["bsd2"]
    elif token.startswith("bsd-1"):
        expected = requirements["bsd1"]
    else:
        expected = next((values for prefix, values in requirements.items() if token.startswith(prefix)), None)
    return all(item in text for item in expected) if expected else False


def evidence_rows() -> list[dict]:
    try:
        return tomllib.loads(EVIDENCE.read_text(encoding="utf-8")).get("evidence", [])
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise CollectionError("cannot parse reviewed evidence") from exc


def evidence_text(profile: str, name: str, version: str, source: str, checksum: str, term: str) -> bytes | None:
    matches = []
    for item in evidence_rows():
        identity = (item.get("profile"), item.get("name"), item.get("version"), item.get("source"), item.get("checksum"))
        if identity != (profile, name, version, source, checksum) or item.get("term") != term:
            continue
        text = normalize(item.get("text", "").encode("utf-8"), name)
        if item.get("sha256") != sha256(text) or not item.get("provenance") or not complete_text(term, text):
            raise CollectionError(f"{name} {version}: stale or incomplete evidence for {term}")
        USED_EVIDENCE.add((profile, name, version, source, checksum, term))
        matches.append(text)
    if len(matches) > 1:
        raise CollectionError(f"{name} {version}: duplicate evidence for {term}")
    return matches[0] if matches else None


def apache_terms() -> bytes:
    try:
        body = normalize((ROOT / "LICENSE-APACHE").read_bytes(), "Apache License")
    except OSError as exc:
        raise CollectionError("Apache-2.0 terms are unavailable") from exc
    boundary = body.find(b"   APPENDIX: How to apply the Apache License to your work.")
    if boundary < 0 or b"END OF TERMS AND CONDITIONS" not in body[:boundary]:
        raise CollectionError("Apache-2.0 terms source is incomplete")
    return body[:boundary].rstrip() + b"\n"


def attribution(manifest: dict | None) -> str:
    """Authors and repository URL as declared by the package manifest; never invented."""
    if not manifest:
        return ""
    authors = manifest.get("authors", "")
    if isinstance(authors, dict):
        authors = authors.get("name", "")
    if isinstance(authors, list):
        authors = ", ".join(str(item) for item in authors if item)
    repository = manifest.get("repository", "")
    if isinstance(repository, dict):
        repository = repository.get("url", "")
    parts = [str(item).strip() for item in (authors, repository) if item]
    return " / ".join(parts)


def canonical_apache_terms(name: str, version: str, manifest: dict | None) -> bytes:
    header = f"Crate {name} {version}"
    declared = attribution(manifest)
    if declared:
        header = f"{header}: {declared}"
    return header.encode("utf-8") + b"\n\n" + apache_terms()


def find_term_bodies(term: str, profile: str, name: str, version: str, source: str, checksum: str,
                     normalized_files: list[tuple[str, bytes]], manifest: dict | None) -> list[bytes]:
    matches = [body for path, body in normalized_files if term_match(term, path, body) and complete_text(term, body)]
    if name == "hnsw_rs" and source == "path-vendor" and term.casefold().startswith("apache"):
        matches.append(apache_terms())
    if matches:
        return matches
    fallback = evidence_text(profile, name, version, source, checksum, term)
    if fallback is not None:
        return [fallback]
    has_apache_file = any("apache" in pathlib.PurePosixPath(path).name.casefold() for path, _ in normalized_files)
    if term.casefold() == "apache-2.0" and not has_apache_file:
        return [canonical_apache_terms(name, version, manifest)]
    return []


def find_exception_bodies(exception: str, profile: str, name: str, version: str, source: str,
                          checksum: str, normalized_files: list[tuple[str, bytes]]) -> list[bytes]:
    matches = [body for path, body in normalized_files
               if exception_present(exception, body) and complete_text(exception, body)]
    if matches:
        return matches
    fallback = evidence_text(profile, name, version, source, checksum, exception)
    return [fallback] if fallback is not None else []


def checked_bodies(profile: str, name: str, version: str, source: str, checksum: str,
                   expression: str, files: list[tuple[str, bytes]], declared: str = "",
                   manifest: dict | None = None) -> list[bytes]:
    label = f"{name} {version}"
    normalized_files = [(path, normalize(data, label)) for path, data in files]
    if declared and not any(path == declared or path.endswith("/" + declared) for path, _ in files):
        raise CollectionError(f"{label}: declared license-file is missing")
    if name == "hnsw_rs" and source == "path-vendor":
        names = {pathlib.PurePosixPath(path).name for path, _ in normalized_files}
        if not {"LICENSE-MIT", "LICENSE-APACHE"}.issubset(names):
            raise CollectionError(f"{label}: vendored dual-license files are missing")
    tree = expression_tree(expression)

    def find_term(term: str) -> list[bytes]:
        return find_term_bodies(term, profile, name, version, source, checksum, normalized_files, manifest)

    def find_exception(exception: str) -> list[bytes]:
        return find_exception_bodies(exception, profile, name, version, source, checksum, normalized_files)

    satisfied, missing = evaluate_tree(tree, find_term, find_exception)
    bodies = [body for texts in satisfied.values() for body in texts]
    if missing:
        present = sorted({pathlib.PurePosixPath(path).name for path, _ in normalized_files}, key=str.casefold)
        raise CollectionError(f"{label}: license {expression} is not satisfied; "
                              f"missing complete text for {', '.join(missing)}; "
                              f"legal files present: {', '.join(present) if present else 'none'}")
    for path, body in normalized_files:
        filename = pathlib.PurePosixPath(path).name.casefold()
        if any(item in filename for item in ("notice", "copyright", "copying")):
            if not body.strip():
                raise CollectionError(f"{label}: empty notice")
            bodies.append(body)
        elif filename.startswith(("license", "licence")) and "apache" in filename and not complete_text("Apache-2.0", body):
            # A short Apache header (copyright line plus pointer) is attribution only: a needed
            # Apache text was already required by the expression tree above.
            if not body.strip():
                raise CollectionError(f"{label}: empty Apache notice")
            bodies.append(body)
    if not bodies:
        raise CollectionError(f"{label}: no legal bodies")
    return list(dict.fromkeys(bodies))


def lock_packages() -> dict[tuple[str, str, str], dict]:
    try:
        lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise CollectionError("cannot read Cargo.lock") from exc
    return {(item["name"], item["version"], item.get("source", "") or ""): item for item in lock.get("package", [])}


def graph_closure(metadata: dict, root_id: str) -> list[dict]:
    packages = {item["id"]: item for item in metadata.get("packages", [])}
    nodes = {item["id"]: item for item in metadata.get("resolve", {}).get("nodes", [])}
    if root_id not in packages or root_id not in nodes:
        raise CollectionError("requested Cargo root is unresolved")
    reached = set()
    pending = [root_id]
    while pending:
        current = pending.pop()
        if current in reached:
            continue
        reached.add(current)
        node = nodes.get(current)
        if node is None:
            raise CollectionError("Cargo resolve node is missing")
        for dependency in node.get("deps", []):
            if any(item.get("kind") in (None, "build") for item in dependency.get("dep_kinds", [])):
                pending.append(dependency["pkg"])
    return [packages[item] for item in sorted(reached)]


def cargo_metadata(profile: str, target: str, features: list[str]) -> tuple[dict, list[dict]]:
    root_name = {"server": "shamir-server", "binding": "shamir-client-node"}.get(profile)
    if root_name is None:
        raise CollectionError("invalid Rust profile")
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]
    if features:
        command.extend(("--features", ",".join(features)))
    try:
        result = subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True, encoding="utf-8")
        metadata = json.loads(result.stdout)
    except (OSError, subprocess.CalledProcessError, json.JSONDecodeError) as exc:
        raise CollectionError("locked Cargo metadata failed") from exc
    roots = [item["id"] for item in metadata.get("packages", []) if item.get("name") == root_name]
    if len(roots) != 1:
        raise CollectionError(f"expected one {root_name} package")
    return metadata, graph_closure(metadata, roots[0])


def package_source(package: dict) -> str:
    source = package.get("source") or ""
    if source.startswith("registry+"):
        return "registry"
    manifest = pathlib.Path(package["manifest_path"]).resolve()
    try:
        relative = manifest.relative_to(ROOT.resolve()).as_posix()
    except ValueError as exc:
        raise CollectionError(f"{package['name']} {package['version']}: unclassified source") from exc
    if relative.startswith("crates/"):
        return "first-party"
    if relative == "vendor/hnsw_rs/Cargo.toml":
        return "path-vendor"
    raise CollectionError(f"{package['name']} {package['version']}: unclassified source")


def vendor_revision() -> str:
    try:
        return subprocess.run(["git", "rev-parse", "HEAD:vendor/hnsw_rs"], cwd=ROOT, check=True, capture_output=True,
                              text=True, encoding="utf-8").stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        digest = hashlib.sha256()
        root = ROOT / "vendor" / "hnsw_rs"
        for path in sorted(root.rglob("*"), key=lambda item: item.relative_to(root).as_posix()):
            if path.is_file() and not path.is_symlink():
                digest.update(path.relative_to(root).as_posix().encode("utf-8") + b"\0" + path.read_bytes() + b"\0")
        return digest.hexdigest()


def cached_archive(name: str, version: str, checksum: str) -> pathlib.Path:
    cargo_home = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo"))
    paths = sorted((cargo_home / "registry" / "cache").glob(f"*/{name}-{version}.crate"))
    if not paths:
        raise CollectionError("registry cache path is unavailable")
    for path in paths:
        try:
            if sha256(path.read_bytes()) == checksum:
                return path
        except OSError:
            continue
    raise CollectionError(f"{name} {version}: locked registry archive missing or checksum mismatch")


def rust_rows(profile: str, target: str, features: list[str]) -> list[tuple[dict, list[bytes]]]:
    metadata, selected = cargo_metadata(profile, target, features)
    lock = lock_packages()
    rows = []
    refusals: list[str] = []
    for package in selected:
        source = package_source(package)
        if source == "first-party":
            continue
        identity = (package["name"], package["version"], package.get("source", "") or "")
        locked = lock.get(identity)
        if locked is None:
            raise CollectionError(f"{package['name']} {package['version']}: absent from Cargo.lock")
        checksum = locked.get("checksum", "")
        manifest_path = pathlib.Path(package["manifest_path"]).resolve()
        if source == "registry":
            if not checksum:
                raise CollectionError(f"{package['name']} {package['version']}: registry checksum absent")
            archive = cached_archive(package["name"], package["version"], checksum)
            manifest, files = collect_archive(archive)
        else:
            if manifest_path != ROOT.resolve() / "vendor" / "hnsw_rs" / "Cargo.toml":
                raise CollectionError(f"{package['name']} {package['version']}: unclassified path source")
            manifest_data = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
            manifest = manifest_data.get("package", {})
            files = collect_directory(manifest_path.parent, manifest.get("license-file", ""))
            checksum = vendor_revision()
        if manifest.get("name") != package["name"] or manifest.get("version") != package["version"]:
            raise CollectionError(f"{package['name']} {package['version']}: archive identity mismatch")
        expression = manifest.get("license", "")
        if not expression:
            raise CollectionError(f"{package['name']} {package['version']}: missing license expression")
        declared = manifest.get("license-file", "")
        try:
            bodies = checked_bodies(profile, package["name"], package["version"], source, checksum, expression, files, declared, manifest)
        except CollectionError as exc:
            refusals.append(str(exc))
            continue
        rows.append(({"name": package["name"], "version": package["version"], "source": source,
                      "expression": expression}, bodies))
    if refusals:
        raise CollectionError("; ".join(refusals))
    if not rows:
        raise CollectionError("empty native dependency closure")
    rows.extend(rust_stdlib())
    return rows


def rust_stdlib() -> list[tuple[dict, list[bytes]]]:
    rustc = shutil.which("rustc")
    if rustc is None:
        raise CollectionError("rustc is unavailable")
    try:
        version_text = subprocess.run([rustc, "--version"], check=True, capture_output=True, text=True, encoding="utf-8").stdout.strip()
        match = re.search(r"rustc ([0-9]+\.[0-9]+\.[0-9]+)", version_text)
        if match is None:
            raise CollectionError("cannot identify rustc version")
        sysroot = subprocess.run([rustc, "--print", "sysroot"], check=True, capture_output=True, text=True, encoding="utf-8").stdout.strip()
    except (OSError, subprocess.CalledProcessError) as exc:
        raise CollectionError("cannot locate Rust toolchain") from exc
    root = pathlib.Path(sysroot) / "share" / "doc" / "rust"
    files = collect_directory(root) if root.is_dir() else []
    bodies = list(dict.fromkeys(normalize(data, "Rust standard library") for _, data in files))
    if not bodies:
        raise CollectionError("Rust standard-library notices are unavailable")
    return [({"name": "rust-stdlib", "version": match.group(1), "source": "rust-stdlib",
              "expression": "MIT OR Apache-2.0"}, bodies)]


def npm_metadata(root: pathlib.Path) -> tuple[dict, dict]:
    try:
        lock = json.loads((root / "package-lock.json").read_text(encoding="utf-8"))
        manifest = json.loads((root / "package.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise CollectionError("cannot read npm package metadata") from exc
    if lock.get("lockfileVersion") != 3 or not isinstance(lock.get("packages"), dict):
        raise CollectionError("unsupported npm lock structure")
    return lock["packages"], manifest


def npm_resolve(packages: dict, parent: str, name: str) -> str:
    directory = pathlib.PurePosixPath(parent)
    while True:
        candidate = (directory / "node_modules" / name).as_posix()
        if candidate in packages:
            return candidate
        if not directory.parts:
            break
        directory = directory.parent
    raise CollectionError(f"npm locked dependency is missing: {name}")


def npm_rows(root: pathlib.Path, profile: str) -> list[tuple[dict, list[bytes]]]:
    packages, manifest = npm_metadata(root)
    if "" not in packages:
        raise CollectionError("npm lock has no root entry")
    queue = deque(("", name) for name in sorted(manifest.get("dependencies", {})))
    selected = set()
    while queue:
        parent, name = queue.popleft()
        path = npm_resolve(packages, parent, name)
        entry = packages[path]
        if entry.get("dev"):
            raise CollectionError(f"npm production closure enters dev-only entry: {name}")
        if path in selected:
            continue
        selected.add(path)
        for child in sorted(set(entry.get("dependencies", {})) | set(entry.get("optionalDependencies", {}))):
            try:
                npm_resolve(packages, path, child)
            except CollectionError:
                if child in entry.get("optionalDependencies", {}):
                    continue
                raise
            queue.append((path, child))
        for peer in sorted(entry.get("peerDependencies", {})):
            if entry.get("peerDependenciesMeta", {}).get(peer, {}).get("optional", False):
                continue
            queue.append((path, peer))
    rows = []
    for key in sorted(selected):
        entry = packages[key]
        name = entry.get("name") or key.rsplit("node_modules/", 1)[-1]
        version = entry.get("version", "")
        integrity = entry.get("integrity", "")
        if not version or not integrity:
            raise CollectionError(f"npm {name}: lock identity or integrity is missing")
        package_root = root / key
        try:
            actual = json.loads((package_root / "package.json").read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            raise CollectionError(f"npm {name} {version}: package is not installed") from exc
        if (actual.get("name"), actual.get("version")) != (name, version):
            raise CollectionError(f"npm {name} {version}: installed identity mismatch")
        expression = actual.get("license", "")
        if isinstance(expression, dict):
            expression = expression.get("type", "")
        if not isinstance(expression, str) or not expression:
            raise CollectionError(f"npm {name} {version}: missing license expression")
        files = collect_directory(package_root)
        bodies = checked_bodies(profile, name, version, "npm", integrity, expression, files, "", actual)
        rows.append(({"name": name, "version": version, "source": "npm", "expression": expression}, bodies))
    if not rows:
        raise CollectionError("empty npm production closure")
    return rows


def native_targets(root: pathlib.Path) -> list[str]:
    mapping = {
        "win32-x64-msvc": "x86_64-pc-windows-msvc",
        "linux-x64-gnu": "x86_64-unknown-linux-gnu",
        "linux-arm64-gnu": "aarch64-unknown-linux-gnu",
        "darwin-x64": "x86_64-apple-darwin",
        "darwin-arm64": "aarch64-apple-darwin",
    }
    files = sorted((root / "native").glob("*.node"), key=lambda item: item.name.casefold())
    if not files:
        raise CollectionError("binding package has no native binaries")
    targets = set()
    for path in files:
        matches = [target for suffix, target in mapping.items() if suffix in path.name]
        if len(matches) != 1:
            raise CollectionError("binding has an unrecognized native target")
        targets.update(matches)
    return sorted(targets)


def render(rows: list[tuple[dict, list[bytes]]]) -> bytes:
    if not rows:
        raise CollectionError("empty selection")
    bodies = {}
    packages = []
    for identity, texts in rows:
        hashes = sorted({sha256(body) for body in texts})
        if not hashes:
            raise CollectionError(f"{identity['name']} {identity['version']}: no bodies")
        packages.append((identity, hashes))
        for body in texts:
            bodies[sha256(body)] = body
    packages.sort(key=lambda row: (row[0]["name"].casefold(), row[0]["version"], row[0]["source"], row[0]["expression"]))
    output = [b"THIRD-PARTY-LICENSES\n====================\n\nCoverage follows the resolved build-input graph and may include conservative build inputs.\n\n"]
    for identity, hashes in packages:
        label = f"{identity['name']} {identity['version']}"
        for digest in hashes:
            reject_leaks(bodies[digest], label)
        output.append((f"PACKAGE {identity['name']} {identity['version']} [{identity['source']}]\n"
                       f"LICENSE {identity['expression']}\nBODIES {', '.join(hashes)}\n\n").encode("utf-8"))
    output.append(b"LEGAL TEXTS\n===========\n\n")
    for digest in sorted(bodies):
        body = bodies[digest]
        output.append(f"BODY SHA256 {digest}\n".encode("ascii"))
        output.append(body)
        if not body.endswith(b"\n"):
            output.append(b"\n")
        output.append(b"\n")
    result = b"".join(output)
    reject_leaks(result)
    return result


def leak_findings(text: str) -> list[str]:
    """Name the pattern class only; the contents themselves are never echoed."""
    normalized = text.replace(chr(92), "/").casefold()
    findings: list[str] = []
    host_values = [str(ROOT), os.getcwd()]
    for key in ("HOME", "USERPROFILE", "GITHUB_WORKSPACE", "RUNNER_TEMP", "TMP", "TEMP"):
        value = os.environ.get(key, "")
        if value and len(value) > 4:
            host_values.append(value)
    for value in host_values:
        candidate = value.replace(chr(92), "/").casefold()
        if not candidate.endswith("/"):
            candidate += "/"
        if candidate in normalized:
            findings.append("a current-host directory path")
    for prefix in ("/tmp/", "/runner/temp/", "/builds/", "/private/var/folders/"):
        if prefix in normalized:
            findings.append(f"a runner path ({prefix})")
    return list(dict.fromkeys(findings))


def reject_leaks(data: bytes, label: str = "generated legal text") -> None:
    text = data.decode("utf-8")
    findings = leak_findings(text)
    if findings:
        raise CollectionError(f"{label}: generated legal text contains {findings[0]}")
    for key in ("HOME", "USERPROFILE", "RUNNER_TEMP", "GITHUB_WORKSPACE", "TMP", "TEMP"):
        value = os.environ.get(key, "")
        if value and len(value) > 2 and value.casefold() in text.casefold():
            raise CollectionError(f"{label}: generated legal text contains the value of {key}")
    # A bare user or host name is ordinary prose or a source path of the licensed project
    # (for example `ssl/test/runner/`); only a home-directory form or a whole-word host name leaks.
    for key in ("USERNAME", "USER"):
        value = os.environ.get(key, "")
        if value and len(value) > 2 and re.search(
            r"(?:/home/|/users/|\\users\\)" + re.escape(value) + r"(?![\w-])", text, re.IGNORECASE
        ):
            raise CollectionError(f"{label}: generated legal text contains a home directory of {key}")
    for key in ("HOSTNAME", "COMPUTERNAME"):
        value = os.environ.get(key, "")
        if value and len(value) > 3 and re.search(
            r"(?<![\w.-])" + re.escape(value) + r"(?![\w.-])", text, re.IGNORECASE
        ):
            raise CollectionError(f"{label}: generated legal text contains the value of {key}")


def collect(profile: str, target: str, features: list[str], npm_root: pathlib.Path | None = None) -> bytes:
    if profile not in {"server", "binding", "ts"}:
        raise CollectionError("unknown profile")
    USED_EVIDENCE.clear()
    rows = []
    package_root = npm_root or ROOT / "crates" / "client" / ("shamir-client-node" if profile == "binding" else "shamir-client-ts")
    if profile == "server":
        rows.extend(rust_rows(profile, target, features))
    if profile == "binding":
        targets = native_targets(package_root)
        if not targets:
            raise CollectionError("binding package contains no native binaries")
        for native_target in targets:
            rows.extend(rust_rows(profile, native_target, features))
    if profile in {"binding", "ts"}:
        rows.extend(npm_rows(package_root, profile))
    if profile == "binding":
        loader = (package_root / "native" / "index.js").read_text(encoding="utf-8")
        if "auto-generated by NAPI-RS" not in loader:
            raise CollectionError("binding loader is not the expected generated loader")
        packages, _ = npm_metadata(package_root)
        key = "node_modules/@napi-rs/cli"
        entry = packages.get(key)
        if entry is None or not entry.get("integrity"):
            raise CollectionError("locked NAPI-RS generator is absent")
        root = package_root / key
        package = json.loads((root / "package.json").read_text(encoding="utf-8"))
        expression = package.get("license", "")
        if isinstance(expression, dict):
            expression = expression.get("type", "")
        if not isinstance(expression, str) or not expression:
            raise CollectionError("NAPI-RS generator is missing its license expression")
        bodies = checked_bodies("binding", "@napi-rs/cli", entry.get("version", ""), "npm", entry["integrity"], expression, collect_directory(root), "", package)
        rows.append(({"name": "@napi-rs/cli", "version": entry["version"], "source": "npm", "expression": expression}, bodies))
    for item in evidence_rows():
        identity = (item.get("profile"), item.get("name"), item.get("version"), item.get("source"), item.get("checksum"), item.get("term"))
        if (item.get("profile") == profile and identity not in USED_EVIDENCE):
            raise CollectionError("unused reviewed evidence")
    return render(rows)


def write_project_licenses(destination: pathlib.Path) -> None:
    for name in ("LICENSE-MIT", "LICENSE-APACHE"):
        source = ROOT / name
        if not source.is_file():
            raise CollectionError(f"missing project license {name}")
        shutil.copyfile(source, destination.parent / name)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("server", "binding", "ts"), required=True)
    parser.add_argument("--target", default="")
    parser.add_argument("--features", default="")
    parser.add_argument("--output", type=pathlib.Path, required=True)
    parser.add_argument("--npm-root", type=pathlib.Path)
    parser.add_argument("--project-licenses", action="store_true")
    args = parser.parse_args()
    try:
        target = args.target or "x86_64-unknown-linux-gnu"
        result = collect(args.profile, target, [part for part in args.features.split(",") if part], args.npm_root)
        args.output.write_bytes(result)
        if args.project_licenses:
            write_project_licenses(args.output)
        print(f"packages={result.count(b'PACKAGE ')} bodies={result.count(b'BODY SHA256 ')} bytes={len(result)} sha256={sha256(result)}")
        return 0
    except (CollectionError, OSError, ValueError, KeyError, TypeError) as exc:
        print(f"license collection failed: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
