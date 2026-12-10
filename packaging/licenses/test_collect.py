"""Fixture coverage for resolved Cargo and npm license collection."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import pathlib
import tempfile
import unittest

SOURCE = pathlib.Path(__file__).with_name("collect.py")
SPEC = importlib.util.spec_from_file_location("license_collector", SOURCE)
collector = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(collector)

MIT_ONE = b"Copyright 2024 Author One\n\nPermission is hereby granted, free of charge, to any person obtaining a copy.\n\nThe above copyright notice and this permission notice shall be included in all copies.\n\nTHE SOFTWARE IS PROVIDED AS IS, WITHOUT WARRANTY OF ANY KIND.\n"
MIT_TWO = MIT_ONE.replace(b"Author One", b"Author Two")
SHORT_APACHE = b"Copyright vendor\nLicensed under the Apache License, Version 2.0.\n"
NOTICE = b"Copyright 2025 bundled component\n"
EXCEPTION = b"Classpath exception 2.0: permission to link this library with independent modules.\n"
ISC = b"ISC License\nCopyright 2025 npm author\n\nPermission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted.\n\nTHE SOFTWARE IS PROVIDED AS IS AND THE AUTHOR DISCLAIMS ALL WARRANTIES.\n"


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def pkg(identity: str, name: str, version: str, source: str | None) -> dict:
    return {"id": identity, "name": name, "version": version, "source": source, "manifest_path": ""}


def fixture_graph() -> dict:
    packages = [
        pkg("root", "shamir-server", "1.0.0", None),
        pkg("normal", "normal-transitive", "1.0.0", "registry+locked"),
        pkg("dev", "dev-sibling", "1.0.0", "registry+locked"),
        pkg("same-a", "same-name", "1.0.0", "registry+locked"),
        pkg("same-b", "same-name", "2.0.0", "registry+locked"),
        pkg("vendor", "hnsw_rs", "0.3.5", None),
        pkg("and-with", "and-with", "1.0.0", "registry+locked"),
    ]
    dependencies = [
        {"pkg": identity, "dep_kinds": [{"kind": kind}]}
        for identity, kind in (("normal", None), ("same-a", None), ("same-b", None),
                               ("vendor", None), ("and-with", "build"), ("dev", "dev"))
    ]
    nodes = [{"id": "root", "deps": dependencies}]
    nodes.extend({"id": identity, "deps": []} for identity in ("normal", "dev", "same-a", "same-b", "vendor", "and-with"))
    return {"packages": packages, "resolve": {"nodes": nodes}}


class CollectorFixtures(unittest.TestCase):
    def test_wrapped_and_quoted_mit_text_is_complete(self) -> None:
        wrapped = (
            b"Copyright (c) 2020 author\n\nPermission is hereby granted, free of charge, to any\n"
            b"person obtaining a copy of this software.\n\nThe above copyright notice and this permission notice\n"
            b"shall be included in all copies or substantial portions\nof the Software.\n\n"
            b'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF\nANY KIND, EXPRESS OR IMPLIED.\n'
        )
        self.assertTrue(collector.complete_text("MIT", wrapped))
        self.assertTrue(collector.term_match("MIT", "LICENSE-MIT", wrapped))
        self.assertFalse(collector.complete_text("MIT", b"Copyright 2024 author\nsee the website\n"))

    def test_cargo_graph_selects_normal_build_and_excludes_dev(self) -> None:
        selected = collector.graph_closure(fixture_graph(), "root")
        names = {(item["name"], item["version"]) for item in selected}
        self.assertIn(("normal-transitive", "1.0.0"), names)
        self.assertIn(("same-name", "1.0.0"), names)
        self.assertIn(("same-name", "2.0.0"), names)
        self.assertIn(("and-with", "1.0.0"), names)
        self.assertNotIn(("dev-sibling", "1.0.0"), names)

    def test_dual_vendor_uses_complete_apache_terms_and_keeps_vendor_notice(self) -> None:
        bodies = collector.checked_bodies(
            "server", "hnsw_rs", "0.3.5", "path-vendor", "release-revision", "MIT OR Apache-2.0",
            [("LICENSE-MIT", MIT_ONE), ("LICENSE-APACHE", SHORT_APACHE), ("native/nested/NOTICE", NOTICE)],
        )
        self.assertIn(MIT_ONE, bodies)
        self.assertIn(collector.apache_terms(), bodies)
        self.assertIn(SHORT_APACHE, bodies)
        self.assertIn(NOTICE, bodies)

    def test_missing_license_exception_and_nested_notice_fail_closed(self) -> None:
        cases = (
            ("transitive", "MIT", []),
            ("and-with", "MIT WITH Classpath-exception-2.0", [("LICENSE-MIT", MIT_ONE)]),
            ("package", "MIT", [("LICENSE-MIT", MIT_ONE), ("native/NOTICE", b"")]),
        )
        for name, expression, files in cases:
            with self.subTest(name=name):
                with self.assertRaises(collector.CollectionError):
                    collector.checked_bodies("server", name, "1.0.0", "registry", "checksum", expression, files)

    def test_same_named_versions_keep_distinct_attributions(self) -> None:
        rows = [
            ({"name": "same-name", "version": "1.0.0", "source": "registry", "expression": "MIT"}, [MIT_ONE]),
            ({"name": "same-name", "version": "2.0.0", "source": "registry", "expression": "MIT"}, [MIT_TWO]),
        ]
        output = collector.render(rows)
        self.assertIn(b"PACKAGE same-name 1.0.0", output)
        self.assertIn(b"PACKAGE same-name 2.0.0", output)
        self.assertEqual(output.count(b"BODY SHA256 "), 2)
        self.assertIn(sha256(MIT_ONE).encode(), output)
        self.assertIn(sha256(MIT_TWO).encode(), output)

    def test_npm_runtime_isc_closure_excludes_dev_only_neighbor(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            runtime = root / "node_modules" / "@msgpack" / "msgpack"
            runtime.mkdir(parents=True)
            (runtime / "package.json").write_text(json.dumps({"name": "@msgpack/msgpack", "version": "3.1.3", "license": "ISC"}), encoding="utf-8")
            (runtime / "LICENSE").write_bytes(ISC)
            (root / "package.json").write_text(json.dumps({"dependencies": {"@msgpack/msgpack": "3.1.3"}}), encoding="utf-8")
            packages = {
                "": {"dependencies": {"@msgpack/msgpack": "3.1.3"}},
                "node_modules/@msgpack/msgpack": {"name": "@msgpack/msgpack", "version": "3.1.3", "integrity": "sha512-fixture", "license": "ISC"},
                "node_modules/dev-only": {"name": "dev-only", "version": "1.0.0", "integrity": "sha512-dev", "dev": True},
            }
            (root / "package-lock.json").write_text(json.dumps({"lockfileVersion": 3, "packages": packages}), encoding="utf-8")
            rows = collector.npm_rows(root, "ts")
            self.assertEqual([identity["name"] for identity, _ in rows], ["@msgpack/msgpack"])
            self.assertEqual(rows[0][1], [ISC])

    def test_npm_missing_transitive_mit_body_blocks_notice(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            dependency = root / "node_modules" / "transitive"
            dependency.mkdir(parents=True)
            (dependency / "package.json").write_text(json.dumps({"name": "transitive", "version": "1.0.0", "license": "MIT"}), encoding="utf-8")
            (root / "package.json").write_text(json.dumps({"dependencies": {"transitive": "1.0.0"}}), encoding="utf-8")
            lock = {"": {"dependencies": {"transitive": "1.0.0"}},
                    "node_modules/transitive": {"name": "transitive", "version": "1.0.0", "integrity": "sha512-locked"}}
            (root / "package-lock.json").write_text(json.dumps({"lockfileVersion": 3, "packages": lock}), encoding="utf-8")
            with self.assertRaises(collector.CollectionError):
                collector.npm_rows(root, "ts")

    def test_output_is_order_independent_deduplicated_and_leak_checked(self) -> None:
        left = {"name": "z", "version": "1", "source": "registry", "expression": "MIT"}
        right = {"name": "a", "version": "1", "source": "registry", "expression": "MIT"}
        first = collector.render([(left, [MIT_ONE]), (right, [MIT_ONE, MIT_TWO])])
        second = collector.render([(right, [MIT_TWO, MIT_ONE]), (left, [MIT_ONE])])
        self.assertEqual(first, second)
        self.assertEqual(first.count(b"BODY SHA256 "), 2)
        self.assertEqual(collector.normalize(MIT_ONE.replace(b"\n", b"\r\n"), "fixture"), MIT_ONE)
        with self.assertRaises(collector.CollectionError):
            collector.reject_leaks(first + b"\n/tmp/path-canary")


if __name__ == "__main__":
    unittest.main()
