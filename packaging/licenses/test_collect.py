"""Fixture coverage for resolved Cargo and npm license collection."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import pathlib
import tarfile
import tempfile
import unittest
import zipfile
from unittest import mock

SOURCE = pathlib.Path(__file__).with_name("collect.py")
SPEC = importlib.util.spec_from_file_location("license_collector", SOURCE)
collector = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(collector)
ARCHIVE_SPEC = importlib.util.spec_from_file_location("server_archive", pathlib.Path(__file__).with_name("server_archive.py"))
server_archive = importlib.util.module_from_spec(ARCHIVE_SPEC)
assert ARCHIVE_SPEC.loader is not None
ARCHIVE_SPEC.loader.exec_module(server_archive)
VERIFY_SPEC = importlib.util.spec_from_file_location("license_verifier", pathlib.Path(__file__).with_name("verify_package.py"))
verifier = importlib.util.module_from_spec(VERIFY_SPEC)
assert VERIFY_SPEC.loader is not None
VERIFY_SPEC.loader.exec_module(verifier)

MIT_ONE = b"Copyright 2024 Author One\n\nPermission is hereby granted, free of charge, to any person obtaining a copy.\n\nThe above copyright notice and this permission notice shall be included in all copies.\n\nTHE SOFTWARE IS PROVIDED AS IS, WITHOUT WARRANTY OF ANY KIND.\n"
MIT_TWO = MIT_ONE.replace(b"Author One", b"Author Two")
SHORT_APACHE = b"Copyright vendor\nLicensed under the Apache License, Version 2.0.\n"
NOTICE = b"Copyright 2025 bundled component\n"
EXCEPTION = b"Classpath exception 2.0: permission to link this library with independent modules.\n"
ISC = b"ISC License\nCopyright 2025 npm author\n\nPermission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted.\n\nTHE SOFTWARE IS PROVIDED AS IS AND THE AUTHOR DISCLAIMS ALL WARRANTIES.\n"
CC0 = (b"CC0 1.0 Universal\n\nLegal Code\n\n2. Waiver.\n\nThe person who associated a work with this deed has dedicated the\n"
       b"work to the public domain and waives all of his or her rights to the work worldwide\n"
       b"under copyright law.\n")
ZLIB = (b"Copyright (C) 2022 fixture author\n\nThis software is provided 'as-is', without any express or implied\n"
        b"warranty. In no event will the authors be held liable for any damages.\n\n"
        b"Permission is granted to anyone to use this software for any purpose, including commercial\n"
        b"applications, and to alter it and redistribute it freely.\n\n"
        b"1. The origin of this software must not be misrepresented.\n"
        b"2. Altered source versions must be plainly marked as such.\n"
        b"3. This notice may not be removed from any source distribution.\n")
ZERO_BSD = (b"Copyright 2025 fixture author\n\nPermission to use, copy, modify, and/or distribute this software\n"
            b"for any purpose with or without fee is hereby granted.\n\n"
            b"THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED\n"
            b"WARRANTIES OF MERCHANTABILITY AND FITNESS.\n")
LLVM_EXCEPTION = (b"LLVM Exception to the Apache License:\n\nAs an exception, the code inside this file may be\n"
                  b"combined with other files under the compiler project's license.\n")
APACHE_HEAD = (b"Apache License Version 2.0\n\nRedistribution of the terms is permitted under these conditions.\n\n"
               b"9. Limitation of Liability.\n\nEND OF TERMS AND CONDITIONS\n")
COMPOSITE = APACHE_HEAD + b"\n\nISC license:\n\n" + ISC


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

    def test_or_expression_is_satisfied_by_one_complete_alternative(self) -> None:
        bodies = collector.checked_bodies("server", "choice", "1.0.0", "registry", "checksum",
                                          "MIT OR CC0-1.0", [("LICENSE-CC0", CC0)])
        self.assertEqual(bodies, [CC0])

    def test_or_refusal_names_the_expression_missing_terms_and_files(self) -> None:
        with self.assertRaises(collector.CollectionError) as raised:
            collector.checked_bodies("server", "choice", "1.0.0", "registry", "checksum",
                                     "MIT OR ISC", [("NOTICE", NOTICE)])
        message = str(raised.exception)
        self.assertIn("MIT OR ISC", message)
        self.assertIn("MIT", message)
        self.assertIn("ISC", message)
        self.assertIn("NOTICE", message)

    def test_nested_parentheses_require_every_and_branch(self) -> None:
        files = [("LICENSE-MIT", MIT_ONE), ("LICENSE-0BSD", ZERO_BSD)]
        bodies = collector.checked_bodies("server", "nested", "1.0.0", "registry", "checksum",
                                          "(MIT OR ISC) AND 0BSD", files)
        self.assertIn(MIT_ONE, bodies)
        self.assertIn(ZERO_BSD, bodies)
        with self.assertRaises(collector.CollectionError) as raised:
            collector.checked_bodies("server", "nested", "1.0.0", "registry", "checksum",
                                     "(MIT OR ISC) AND 0BSD", [("LICENSE-MIT", MIT_ONE)])
        self.assertIn("0BSD", str(raised.exception))

    def test_with_exception_needs_both_term_and_exception_texts(self) -> None:
        bodies = collector.checked_bodies("server", "with-exc", "1.0.0", "registry", "checksum",
                                          "Apache-2.0 WITH LLVM-exception",
                                          [("LICENSE-APACHE", APACHE_HEAD), ("LICENSE-EXCEPTION", LLVM_EXCEPTION)])
        self.assertIn(APACHE_HEAD, bodies)
        self.assertIn(LLVM_EXCEPTION, bodies)
        with self.assertRaises(collector.CollectionError) as raised:
            collector.checked_bodies("server", "with-exc", "1.0.0", "registry", "checksum",
                                     "Apache-2.0 WITH LLVM-exception", [("LICENSE-APACHE", APACHE_HEAD)])
        self.assertIn("LLVM-exception", str(raised.exception))

    def test_apache_without_any_license_file_falls_back_to_canonical_terms_with_header(self) -> None:
        manifest = {"authors": ["Jane Doe <jane@example.invalid>"],
                    "repository": "https://example.invalid/acme/crate-a"}
        bodies = collector.checked_bodies("server", "crate-a", "1.0.0", "registry", "checksum",
                                          "Apache-2.0", [("NOTICE", NOTICE)], manifest=manifest)
        self.assertTrue(any(body.startswith(b"Crate crate-a 1.0.0: Jane Doe <jane@example.invalid>"
                                       b" / https://example.invalid/acme/crate-a\n")
                            and collector.apache_terms() in body for body in bodies))

    def test_apache_with_an_incomplete_apache_file_still_refuses(self) -> None:
        with self.assertRaises(collector.CollectionError):
            collector.checked_bodies("server", "pointer", "1.0.0", "registry", "checksum",
                                     "Apache-2.0", [("LICENSE-APACHE", SHORT_APACHE)])

    def test_mit_without_a_file_is_never_synthesized(self) -> None:
        with self.assertRaises(collector.CollectionError) as raised:
            collector.checked_bodies("server", "no-mit", "1.0.0", "registry", "checksum", "MIT", [])
        self.assertNotIn("permission is hereby granted", str(raised.exception).casefold())

    def test_plain_zlib_text_without_the_title_is_complete(self) -> None:
        self.assertTrue(collector.term_match("Zlib", "LICENSE-ZLIB", ZLIB))
        self.assertTrue(collector.complete_text("Zlib", ZLIB))
        bodies = collector.checked_bodies("server", "plain-zlib", "1.0.0", "registry", "checksum",
                                          "Zlib", [("LICENSE-ZLIB", ZLIB)])
        self.assertEqual(bodies, [ZLIB])

    def test_composite_file_satisfies_both_apache_and_isc_terms(self) -> None:
        self.assertTrue(collector.term_match("ISC", "LICENSE", COMPOSITE))
        self.assertTrue(collector.complete_text("ISC", COMPOSITE))
        self.assertTrue(collector.complete_text("Apache-2.0", COMPOSITE))
        bodies = collector.checked_bodies("server", "composite", "1.0.0", "registry", "checksum",
                                          "Apache-2.0 OR ISC", [("LICENSE", COMPOSITE)])
        self.assertEqual(bodies, [COMPOSITE])

    def test_term_match_scans_beyond_the_first_bytes(self) -> None:
        far_text = b"leading unrelated bytes.\n" * 700 + ISC
        self.assertGreater(len(far_text), 8192)
        self.assertTrue(collector.term_match("ISC", "LICENSE", far_text))
        self.assertTrue(collector.complete_text("ISC", far_text))

    def test_leak_canary_names_the_package_and_pattern(self) -> None:
        identity = {"name": "path-canary-crate", "version": "1.0.0", "source": "registry", "expression": "MIT"}
        with self.assertRaises(collector.CollectionError) as raised:
            collector.render([(identity, [MIT_ONE + b"\nsee the build cache in /tmp/build-area\n"])])
        message = str(raised.exception)
        self.assertIn("path-canary-crate", message)
        self.assertIn("runner path", message)

    def test_prose_path_like_text_does_not_trip_the_leak_check(self) -> None:
        identity = {"name": "prose", "version": "1.0.0", "source": "registry", "expression": "MIT"}
        prose = MIT_ONE + b"\nDocumentation lives at https://example.invalid/licenses/mit\n"
        self.assertEqual(collector.render([(identity, [prose])]).count(b"BODY SHA256 "), 1)

    def test_expression_tree_rejects_malformed_input(self) -> None:
        for expression in ("", "MIT AND", "(MIT OR ISC", "MIT WITH", "AND MIT", "MIT MIT"):
            with self.subTest(expression=expression):
                with self.assertRaises(collector.CollectionError):
                    collector.expression_tree(expression)

    def test_tree_operator_precedence_is_with_then_and_then_or(self) -> None:
        self.assertEqual(collector.expression_tree("MIT AND ISC OR CC0-1.0"),
                         ("or", [("and", [("term", "MIT"), ("term", "ISC")]), ("term", "CC0-1.0")]))
        self.assertEqual(collector.expression_tree("MIT WITH LLVM-exception AND ISC"),
                         ("and", [("with", ("term", "MIT"), "LLVM-exception"), ("term", "ISC")]))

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

    def test_nested_npm_package_license_is_not_evidence_for_its_parent(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            parent = root / "node_modules" / "parent"
            nested = parent / "node_modules" / "inner"
            nested.mkdir(parents=True)
            (parent / "package.json").write_text(json.dumps({"name": "parent", "version": "1.0.0", "license": "MIT"}), encoding="utf-8")
            (nested / "LICENSE").write_bytes(MIT_ONE)
            self.assertEqual(collector.collect_directory(parent), [])
            self.assertEqual(collector.collect_directory(nested), [("LICENSE", MIT_ONE)])
            (root / "package.json").write_text(json.dumps({"dependencies": {"parent": "1.0.0"}}), encoding="utf-8")
            lock = {"": {"dependencies": {"parent": "1.0.0"}},
                    "node_modules/parent": {"name": "parent", "version": "1.0.0", "integrity": "sha512-locked"}}
            (root / "package-lock.json").write_text(json.dumps({"lockfileVersion": 3, "packages": lock}), encoding="utf-8")
            with self.assertRaises(collector.CollectionError):
                collector.npm_rows(root, "ts")

    def test_short_apache_header_of_an_unselected_alternative_is_kept_as_attribution(self) -> None:
        bodies = collector.checked_bodies("server", "dual", "1.0.0", "registry", "checksum", "MIT OR Apache-2.0",
                                          [("LICENSE-MIT", MIT_ONE), ("LICENSE-APACHE", SHORT_APACHE)])
        self.assertIn(MIT_ONE, bodies)
        self.assertIn(SHORT_APACHE, bodies)

    def test_reviewed_evidence_digests_match_their_text(self) -> None:
        reviewed = [item for item in collector.evidence_rows() if not str(item.get("checksum", "")).startswith("EXACT")]
        self.assertTrue(any(item["name"] == "napi" for item in reviewed))
        for item in reviewed:
            text = collector.normalize(item["text"].encode("utf-8"), item["name"])
            self.assertEqual(item["sha256"], sha256(text), item["name"])
            self.assertTrue(collector.complete_text(item["term"], text), item["name"])
            self.assertTrue(item["provenance"], item["name"])


    def test_user_name_inside_a_licensed_source_path_is_not_a_leak(self) -> None:
        text = b"Code in ssl/test/runner/ is derived from the Go standard library.\n"
        with mock.patch.dict(os.environ, {"USER": "runner", "USERNAME": "runner"}):
            collector.reject_leaks(text, "aws-lc-sys 0.45.0")

    def test_user_home_directory_forms_are_still_leaks_naming_the_package(self) -> None:
        samples = (b"see /home/runner/work/x\n", b"see /Users/runner/x\n", rb"see C:\Users\runner\x" + b"\n")
        for sample in samples:
            with self.subTest(sample=sample):
                with mock.patch.dict(os.environ, {"USER": "runner"}):
                    with self.assertRaises(collector.CollectionError) as raised:
                        collector.reject_leaks(sample, "pkg 1.0.0")
                self.assertIn("pkg 1.0.0", str(raised.exception))

    def test_verifier_accepts_the_dot_slash_member_names_of_tar_dot(self) -> None:
        notice = b"PACKAGE sample 1.0.0 and its terms"
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            stage = root / "stage"
            stage.mkdir()
            for name, data in (("THIRD-PARTY-LICENSES", notice), ("LICENSE-MIT", b"mit"), ("LICENSE-APACHE", b"apache")):
                (stage / name).write_bytes(data)
            archive = root / "release.tar.gz"
            with tarfile.open(archive, "w:gz") as handle:
                handle.add(stage, arcname=".")
            names = [name for name, _ in verifier.archive_members(archive, "tar")]
            self.assertIn("THIRD-PARTY-LICENSES", names)
            verifier.verify_archive(archive, "tar", notice)
            with self.assertRaises(ValueError):
                verifier.verify_archive(archive, "tar", notice + b"x")

    def test_server_archives_require_platform_exact_names_and_bytes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            stage = root / "stage"
            stage.mkdir()
            for name in (*server_archive.COMMON, "shamir-server", "shamir-db.service"):
                (stage / name).write_bytes((name + " fixture").encode())
            linux = root / "linux.tar.gz"
            with tarfile.open(linux, "w:gz") as handle:
                for name in (*server_archive.COMMON, "shamir-server", "shamir-db.service"):
                    handle.add(stage / name, arcname=name)
            server_archive.verify(linux, "tar", stage, windows=False, linux=True)
            windows = root / "windows.zip"
            with zipfile.ZipFile(windows, "w") as handle:
                for name in (*server_archive.COMMON, "shamir-server.exe"):
                    handle.writestr(name, (name + " fixture").encode())
            (stage / "shamir-server.exe").write_bytes(b"shamir-server.exe fixture")
            server_archive.verify(windows, "zip", stage, windows=True, linux=False)
            with zipfile.ZipFile(windows, "a") as handle:
                handle.writestr("shamir-db.service", b"not for Windows")
            with self.assertRaises(ValueError):
                server_archive.verify(windows, "zip", stage, windows=True)

    def test_a_server_archive_has_no_entry_for_the_current_directory(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            stage = pathlib.Path(directory) / "stage"
            stage.mkdir()
            (stage / "README.md").write_bytes(b"text")
            archive = pathlib.Path(directory) / "server.tar.gz"
            with tarfile.open(archive, "w:gz") as handle:
                handle.add(stage, arcname=".")
            with self.assertRaisesRegex(ValueError, "owner of the directory"):
                server_archive.contents(archive, "tar")

    def test_the_server_needs_only_what_its_readme_names(self) -> None:
        readme = (pathlib.Path(__file__).parents[2] / "deploy/archive-README.md").read_text(encoding="utf-8")
        self.assertIn(f"glibc 2.{server_archive.GLIBC_MINOR} ", readme)
        server_archive.verify_needs(b"\0GLIBC_2.4\0GLIBC_2.39\0", windows=False, linux=True)
        with self.assertRaisesRegex(ValueError, "glibc 2.41"):
            server_archive.verify_needs(b"\0GLIBC_2.41\0GLIBC_2.5\0", windows=False, linux=True)
        server_archive.verify_needs(b"\0KERNEL32.dll\0", windows=True, linux=False)
        with self.assertRaisesRegex(ValueError, "runtime"):
            server_archive.verify_needs(b"\0VCRUNTIME140.dll\0", windows=True, linux=False)

    def test_server_archive_checksum_has_the_documented_form(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            archive = pathlib.Path(directory) / "server.zip"
            archive.write_bytes(b"archive")
            digest = server_archive.hashlib.sha256(b"archive").hexdigest()
            sidecar = archive.with_name("server.zip.sha256")
            sidecar.write_bytes(f"{digest}  server.zip\n".encode())
            server_archive.verify_checksum(archive)
            for wrong in (f"{digest} *server.zip\n", f"{digest}  other.zip\n", f"{'0' * 64}  server.zip\n"):
                sidecar.write_bytes(wrong.encode())
                with self.assertRaises(ValueError):
                    server_archive.verify_checksum(archive)

    def test_mit_disclaimer_alone_is_not_a_complete_text(self) -> None:
        disclaimer = b'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED.'
        self.assertTrue(collector.complete_text("MIT", MIT_ONE))
        self.assertFalse(collector.complete_text("MIT", disclaimer))
        with self.assertRaises(collector.CollectionError):
            collector.checked_bodies("server", "cut-mit", "1.0.0", "registry", "checksum", "MIT",
                                     [("LICENSE-MIT", disclaimer)])
        self.assertFalse(collector.complete_text("MIT-0", disclaimer))

    def test_mit_kept_as_a_source_comment_is_complete_but_still_needs_its_grant(self) -> None:
        commented = b"".join(b"// " + line + b"\n" for line in MIT_ONE.splitlines())
        self.assertTrue(collector.complete_text("MIT", commented))
        disclaimer = b'// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND.\n'
        self.assertFalse(collector.complete_text("MIT", disclaimer))

    def test_crate_archive_uses_the_root_manifest_beside_nested_fixture_manifests(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            crate = root / "pkg-1.0.0"
            (crate / "tests" / "fixtures" / "sample").mkdir(parents=True)
            (crate / "Cargo.toml").write_text('[package]\nname = "pkg"\nversion = "1.0.0"\nlicense = "MIT"\n', encoding="utf-8")
            (crate / "tests" / "fixtures" / "sample" / "Cargo.toml").write_text('[package]\nname = "sample"\nversion = "0.0.1"\n', encoding="utf-8")
            (crate / "LICENSE-MIT").write_bytes(MIT_ONE)
            archive = root / "pkg-1.0.0.crate"
            with tarfile.open(archive, "w:gz") as handle:
                handle.add(crate, arcname="pkg-1.0.0")
            package, files = collector.collect_archive(archive)
            self.assertEqual((package["name"], package["version"]), ("pkg", "1.0.0"))
            self.assertIn(("pkg-1.0.0/LICENSE-MIT", MIT_ONE), files)


if __name__ == "__main__":
    unittest.main()
