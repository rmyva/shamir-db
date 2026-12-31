"""Selection semantics, merge rules, graph closure and global inputs."""
import fnmatch
import json
import os
import random
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.abspath(os.path.join(os.path.dirname(__file__), "../../matrix")))

from selection import load_edges, lockfile_changes, root_manifest_changes, select_matrix

ROOT = "/repo"


def pkg(name, deps=(), directory=None, version="1.0.0", root=ROOT):
    directory = directory or f"crates/group/{name}"
    return {"id": name, "name": name, "version": version,
            "manifest_path": f"{root}/{directory}/Cargo.toml",
            "dependencies": [dict({"name": dep}, **(opts or {})) for dep, opts in deps],
            "targets": [{"name": name.replace("-", "_"), "kind": ["lib"], "test": True,
                         "src_path": f"{root}/{directory}/src/lib.rs"},
                        {"name": "it", "kind": ["test"], "test": True,
                         "src_path": f"{root}/{directory}/tests/it.rs"}]}


def select(paths, packages=None, edges=None, root=ROOT, **kwargs):
    metadata = {"packages": packages or [pkg("demo", root=root)]}
    return select_matrix(paths, metadata, root, edge_config=edges or {"edge": [], "canary": []}, **kwargs)


def addon_package(root=ROOT):
    """shamir-client-node declares no lib tests: two [[test]] targets instead."""
    return {"id": "shamir-client-node", "name": "shamir-client-node", "version": "1.0.0",
            "manifest_path": f"{root}/crates/client/shamir-client-node/Cargo.toml",
            "dependencies": [{"name": "shamir-client"}, {"name": "shamir-query-types"}],
            "targets": [{"name": "shamir_client_node", "kind": ["lib"], "test": False,
                         "src_path": f"{root}/crates/client/shamir-client-node/src/lib.rs"},
                        {"name": "error_wire", "kind": ["test"], "test": True,
                         "src_path": f"{root}/crates/client/shamir-client-node/src/tests/error_wire.rs"},
                        {"name": "secrets_lifecycle", "kind": ["test"], "test": True,
                         "src_path": f"{root}/crates/client/shamir-client-node/src/tests/secrets_lifecycle.rs"}]}


def real_edges():
    return load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"),
                           encoding="utf-8").read())


def without_edges(config, needle):
    return {"edge": [edge for edge in config["edge"]
                     if not any(needle in pattern for pattern in edge["paths"])],
            "canary": config["canary"]}


def numeric_packages(root=ROOT):
    """The Cargo graph around the numeric wire, edges only where reality has them."""
    return [
        pkg("shamir-wire-derive", directory="crates/query/shamir-wire-derive", root=root),
        pkg("shamir-query-types", directory="crates/query/shamir-query-types",
            deps=[("shamir-wire-derive", {})], root=root),
        # Without its Cargo edge to the types: here only the declared edge counts.
        pkg("shamir-query-named", directory="crates/query/shamir-query-named", root=root),
        pkg("shamir-connect", directory="crates/net/shamir-connect", root=root),
        pkg("shamir-client", directory="crates/client/shamir-client",
            deps=[("shamir-query-types", {}), ("shamir-connect", {})], root=root),
        addon_package(root),
        pkg("shamir-engine", directory="crates/engine/shamir-engine", root=root),
        pkg("shamir-db", directory="crates/engine/shamir-db",
            deps=[("shamir-engine", {}), ("shamir-query-types", {})], root=root),
        pkg("shamir-server-security", directory="crates/server/shamir-server-security", root=root),
        pkg("shamir-server", directory="crates/server/shamir-server",
            deps=[("shamir-db", {}), ("shamir-client", {}), ("shamir-connect", {}),
                  ("shamir-server-security", {}), ("shamir-engine", {})], root=root),
        pkg("shamir-e2e", directory="crates/devtools/shamir-e2e",
            deps=[("shamir-client", {"kind": "dev"}), ("shamir-db", {"kind": "dev"}),
                  ("shamir-server", {"kind": "dev"})], root=root),
    ]


def crate(result, name):
    return next(item for item in result["crates"] if item["name"] == name)


class PropagationAndMergeTest(unittest.TestCase):
    def test_prod_closure_and_terminal_direct_dev_dependents(self):
        packages = [pkg("leaf"), pkg("normal", [("leaf", {})]),
                    pkg("build", [("normal", {"kind": "build"})]),
                    pkg("dev", [("build", {"kind": "dev"})]),
                    pkg("dev-of-dev", [("dev", {"kind": "dev"})]), pkg("sibling")]
        result = select(["crates/group/leaf/src/lib.rs"], packages)
        names = {item["name"] for item in result["crates"]}
        self.assertEqual(names, {"leaf", "normal", "build", "dev"})
        self.assertNotIn("dev-of-dev", names)
        self.assertNotIn("sibling", names)
        self.assertIn("depends on leaf (normal)", crate(result, "normal")["reasons"])
        self.assertIn("depends on normal (build)", crate(result, "build")["reasons"])
        self.assertTrue(all(crate(result, name)["lib"] for name in names))

    def test_random_graph_never_underselects_brief_production_minimum(self):
        rng = random.Random(1865)
        for case in range(30):
            names, packages = [f"c{i}" for i in range(8)], []
            edges = {kind: set() for kind in ("normal", "build", "dev")}
            for dependent in names:
                deps = []
                for target in names:
                    if target != dependent and rng.random() < 0.12:
                        kind = rng.choice(tuple(edges))
                        deps.append((target, {"kind": kind}))
                        edges[kind].add((target, dependent))
                packages.append(pkg(dependent, deps))
            seed = rng.choice(names)
            closure, frontier = {seed}, [seed]
            while frontier:
                current = frontier.pop()
                for kind in ("normal", "build"):
                    for source, target in edges[kind]:
                        if source == current and target not in closure:
                            closure.add(target)
                            frontier.append(target)
            required = closure | {target for source, target in edges["dev"] if source in closure}
            result = select([f"crates/group/{seed}/src/lib.rs"], packages)
            actual = {item["name"] for item in result["crates"]}
            self.assertTrue(required <= actual, (case, seed, required - actual))
            self.assertTrue(all(crate(result, name)["lib"] for name in required))

    def test_check_only_merges_with_tests_in_both_input_orders(self):
        paths = ["crates/group/demo/benches/bench.rs", "crates/group/demo/tests/it.rs"]
        results = [select(order) for order in (paths, list(reversed(paths)))]
        self.assertEqual(results[0], results[1])
        item = crate(results[0], "demo")
        self.assertFalse(item["check_only"])
        self.assertEqual(item["integration"], ["it"])
        self.assertFalse(item["lib"])

    def test_unit_and_integration_changes_do_not_propagate(self):
        packages = [pkg("core"), pkg("dependent", [("core", {})])]
        unit = select(["crates/group/core/src/tests/helpers.rs"], packages)
        self.assertEqual({item["name"] for item in unit["crates"]}, {"core"})
        self.assertTrue(crate(unit, "core")["lib"])
        integration = select(["crates/group/core/tests/it.rs"], packages)
        self.assertEqual({item["name"] for item in integration["crates"]}, {"core"})
        self.assertEqual(crate(integration, "core")["integration"], ["it"])

    def test_every_selected_crate_has_reasons(self):
        result = select(["crates/group/demo/src/lib.rs"])
        self.assertTrue(all(item["reasons"] for item in result["crates"]))


class DeclaredEdgeAndPathRuleTest(unittest.TestCase):
    def test_seeded_hidden_edges_and_canary(self):
        edges = load_edges('''canary=["demo"]\n\n[[edge]]\npaths=["private/**"]\ncrates=["demo"]\npropagate="prod"\nreason="test edge"\n''')
        hidden = select(["private/input.dat"], [pkg("demo")], edges)
        self.assertEqual(hidden["scope"], "bounded")
        self.assertTrue(crate(hidden, "demo")["lib"])
        self.assertIn("declared edge: test edge", crate(hidden, "demo")["reasons"])
        canary = select([".github/workflows/ci.yml"], [pkg("demo")], edges)
        self.assertTrue(canary["flags"]["pipeline"])
        self.assertEqual([item["name"] for item in canary["crates"]], ["demo"])
        self.assertIn("CI pipeline canary", crate(canary, "demo")["reasons"])

    def test_pipeline_canary_has_reasons_for_every_configured_crate(self):
        config = load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"), encoding="utf-8").read())
        result = select([".github/workflows/ci.yml"], [pkg(name) for name in config["canary"]], config)
        self.assertTrue(result["flags"]["pipeline"])
        self.assertEqual({item["name"] for item in result["crates"]}, set(config["canary"]))
        self.assertTrue(all("CI pipeline canary" in item["reasons"] for item in result["crates"]))

    def test_seeded_hidden_paths_match_brief_roles(self):
        config = load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"), encoding="utf-8").read())
        cases = [("crates/wasm/shamir-sdk/src/lib.rs", "shamir-wasm-host", "prod"),
                 ("crates/query/shamir-query-builder/tests/fixtures/wire_ops_matrix.json", None, "tests"),
                 ("crates/query/shamir-query-types/test-vectors/vector.json", None, "tests"),
                 ("deploy/server.example.ktav", "shamir-server", "tests")]
        for path, expected, mode in cases:
            matching = [edge for edge in config["edge"] if any(fnmatch.fnmatchcase(path, glob) for glob in edge["paths"])]
            self.assertTrue(matching, path)
            self.assertTrue(any(edge.get("propagate", "tests") == mode and
                                (expected is None or expected in edge.get("crates", [])) for edge in matching), path)

        query_types = select(["crates/query/shamir-query-types/src/lib.rs"],
                             [pkg("shamir-query-types")], config)
        self.assertEqual([item["name"] for item in query_types["crates"]], ["shamir-query-types"])
        self.assertTrue(query_types["flags"]["ts"])

    def test_export_production_paths_widen_to_db_only_via_declared_edge(self):
        # Brief 56 item 8: a change in the logical export production paths must
        # select shamir-db (the e2e round-trips verify/import the artifact
        # through it) even though Cargo never selects db there: db is a normal
        # dependency of shamir-server, not a dependent, and shamir-client does
        # not depend on db at all — only shamir-e2e dev-depends on all three.
        config = load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"), encoding="utf-8").read())
        packages = [
            pkg("shamir-client", directory="crates/client/shamir-client"),
            pkg("shamir-engine", directory="crates/engine/shamir-engine"),
            pkg("shamir-db", directory="crates/engine/shamir-db", deps=[("shamir-engine", {})]),
            pkg("shamir-sync", directory="crates/server/shamir-sync"),
            # The real server manifest (crates/server/shamir-server/Cargo.toml)
            # has shamir-client as a normal dependency too, so an isolated
            # client export.rs change selects server and e2e through Cargo.
            pkg("shamir-server", directory="crates/server/shamir-server",
                deps=[("shamir-db", {}), ("shamir-client", {}), ("shamir-sync", {})]),
            pkg("shamir-e2e", directory="crates/devtools/shamir-e2e",
                deps=[("shamir-client", {"kind": "dev"}),
                      ("shamir-db", {"kind": "dev"}),
                      ("shamir-server", {"kind": "dev"})]),
        ]
        export_paths = [
            "crates/client/shamir-client/src/client/session/mux/export.rs",
            "crates/server/shamir-server/src/boot/config/diagnostics/logical/export_online/service.rs",
            "crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_dump/driver.rs",
            "crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_dump/projection.rs",
            "crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_dump/staging.rs",
            "crates/server/shamir-server/src/engine/db_handler/repo_admin/support/export_gate.rs",
            "crates/server/shamir-server/src/engine/server/server_launcher/support/boot/export_boot.rs",
        ]
        for path in export_paths:
            owner = "shamir-client" if path.startswith("crates/client/") else "shamir-server"
            # Cargo-only selection: a server path selects server+e2e, a client
            # path additionally pulls the server (its normal dependent) and
            # e2e; db is never selected by Cargo on either path.
            before = {"shamir-server", "shamir-e2e"} | {owner}
            without = select([path], packages)
            self.assertEqual({item["name"] for item in without["crates"]}, before, path)
            self.assertNotIn("shamir-db", before, path)
            with_edge = select([path], packages, config)
            self.assertEqual({item["name"] for item in with_edge["crates"]},
                             before | {"shamir-db"}, path)
            db_item = crate(with_edge, "shamir-db")
            self.assertTrue(db_item["lib"], path)
            self.assertTrue(any("declared edge" in reason for reason in db_item["reasons"]), path)

        # The widening is path-narrow: unrelated production sources of the same
        # crates keep the Cargo-only selection and must not pull in db (the
        # client reader does select the server through the real normal
        # dependency, but still no db).
        for path in ("crates/client/shamir-client/src/client/session/mux/reader.rs",
                     "crates/server/shamir-server/src/boot/config/mod.rs"):
            result = select([path], packages, config)
            self.assertNotIn("shamir-db", {item["name"] for item in result["crates"]}, path)

        # Shared slot, sync and engine paths keep their ordinary graph coverage.
        server_e2e = {"shamir-server", "shamir-e2e"}
        for path, expected in (
            ("crates/server/shamir-server/src/engine/db_handler/repo_admin/execute.rs", server_e2e),
            ("crates/server/shamir-server/src/engine/db_handler/repo_admin/tx_handlers.rs", server_e2e),
            ("crates/server/shamir-sync/src/sync/replication/follower_loop/loop_body/run.rs",
             server_e2e | {"shamir-sync"}),
            ("crates/server/shamir-sync/src/sync/replication/supervisor/start.rs",
             server_e2e | {"shamir-sync"}),
            ("crates/server/shamir-sync/src/sync/replication/transport/seed/terminal.rs",
             server_e2e | {"shamir-sync"}),
            ("crates/engine/shamir-engine/src/db_instance/logical_export/reader.rs",
             server_e2e | {"shamir-engine", "shamir-db"}),
            ("crates/engine/shamir-engine/src/repo/instance/repo_instance/catalog/repo_membership_impl.rs",
             server_e2e | {"shamir-engine", "shamir-db"}),
            ("crates/engine/shamir-engine/src/tx/commit/core/catalog_access.rs",
             server_e2e | {"shamir-engine", "shamir-db"}),
        ):
            with self.subTest(path=path):
                without = select([path], packages)
                self.assertEqual({item["name"] for item in without["crates"]}, expected)
                self.assertEqual(select([path], packages, config), without)

        # Runtime-path widening for the R3-2b online export job (brief 56):
        # a production file of export_online behaves like any server path
        # (server + e2e via the dev-dependency closure, never db without the
        # edge), but a unit-test file inside the job's own tests/ tree only
        # selects the server's lib tests through Cargo — the edge is what
        # widens that to db as well (e2e stays out: a unit change does not
        # propagate dev-dependents).
        unit = select(["crates/server/shamir-server/src/boot/config/diagnostics/logical/export_online/tests/registry_tests.rs"], packages)
        self.assertEqual({item["name"] for item in unit["crates"]}, {"shamir-server"}, path)
        unit_widened = select(["crates/server/shamir-server/src/boot/config/diagnostics/logical/export_online/tests/registry_tests.rs"], packages, config)
        self.assertEqual({item["name"] for item in unit_widened["crates"]}, {"shamir-server", "shamir-db"})

    def test_wire_dictionary_selects_rust_and_ts_but_neighboring_protocol_docs_do_not(self):
        config = load_edges(open(os.path.join(os.path.dirname(__file__),
                                              "../../matrix/edges.toml"),
                                  encoding="utf-8").read())
        packages = [pkg("shamir-query-types", directory="crates/query/shamir-query-types"),
                    pkg("shamir-query-named", directory="crates/query/shamir-query-named"),
                    addon_package()]
        dictionary = select(["docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"],
                           packages, config)
        self.assertEqual(dictionary["scope"], "bounded")
        self.assertEqual({item["name"] for item in dictionary["crates"]},
                         {"shamir-query-types", "shamir-query-named", "shamir-client-node"})
        self.assertTrue(crate(dictionary, "shamir-query-named")["lib"])
        self.assertTrue(crate(dictionary, "shamir-query-types")["lib"])
        self.assertTrue(crate(dictionary, "shamir-client-node")["integration"] == "all")
        self.assertTrue(dictionary["flags"]["ts"])
        self.assertTrue(dictionary["flags"]["node"])

        prose = select(["docs/guide-docs/client-server-protocol-spec/README.md"],
                       packages, config)
        self.assertEqual(prose["scope"], "none")
        self.assertEqual(prose["crates"], [])
        self.assertFalse(prose["flags"]["ts"])

    def test_a_golden_file_of_a_package_without_lib_tests_selects_its_test_targets(self):
        addon = addon_package()
        directory = "crates/client/shamir-client-node/src/tests"
        addon["targets"].append({"name": "golden_wire", "kind": ["test"], "test": True,
                                 "src_path": f"{ROOT}/{directory}/golden_wire.rs"})
        for golden in ("replies.txt", "requests.txt"):
            result = select([f"{directory}/golden/{golden}"], [addon])
            self.assertEqual(crate(result, "shamir-client-node")["integration"], "all")
        both = select([f"{directory}/golden/replies.txt", f"{directory}/error_wire.rs"], [addon])
        self.assertEqual(crate(both, "shamir-client-node")["integration"], "all")
        root = select([f"{directory}/error_wire.rs"], [addon])
        self.assertEqual(crate(root, "shamir-client-node")["integration"], ["error_wire"])

    def test_fuzz_tool_is_outside_the_workspace_and_its_seeds_run_the_seed_tests(self):
        packages = [pkg("shamir-fuzz-checks"), pkg("other")]
        tool = select(["tools/fuzz/Cargo.toml", "tools/fuzz/fuzz_targets/data/numbers.rs"],
                      packages, real_edges())
        self.assertEqual("none", tool["scope"])
        seeds = select(["tools/fuzz/seeds/numbers/edges"], packages, real_edges())
        self.assertEqual(["shamir-fuzz-checks"], [c["name"] for c in seeds["crates"]])

    def test_browser_guide_alone_runs_the_ts_suite_that_pins_its_example(self):
        guide = "docs/guide-docs/client-server-protocol-spec/CLIENT_BROWSER.md"
        packages = [pkg("shamir-query-types", directory="crates/query/shamir-query-types")]
        result = select([guide], packages, real_edges())
        self.assertTrue(result["flags"]["ts"])
        self.assertFalse(result["flags"]["live"])
        self.assertEqual(result["crates"], [])
        trimmed = without_edges(real_edges(), "CLIENT_BROWSER.md")
        self.assertFalse(select([guide], packages, trimmed)["flags"]["ts"])

    def test_a_client_guide_alone_selects_the_job_that_checks_its_examples(self):
        packages = [pkg("shamir-client", directory="crates/client/shamir-client"), addon_package()]
        node = "docs/guide-docs/guide/node-client.md"
        result = select([node], packages, real_edges())
        self.assertTrue(result["flags"]["node"])
        self.assertEqual(result["crates"], [])
        trimmed = without_edges(real_edges(), "node-client.md")
        self.assertFalse(select([node], packages, trimmed)["flags"]["node"])
        rust = "docs/guide-docs/guide/rust-client.md"
        result = select([rust], packages, real_edges())
        self.assertEqual([item["name"] for item in result["crates"]], ["shamir-client"])
        trimmed = without_edges(real_edges(), "rust-client.md")
        self.assertEqual(select([rust], packages, trimmed)["crates"], [])

    def test_numeric_vectors_alone_set_ts_flag_and_stay_bounded(self):
        # A vectors-only change must run ts-unit (the TS wire-dictionary
        # suites read the file) and the Node binding's error_wire target (it
        # pins the same legacy bodies), without widening to the whole workspace.
        config = load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"), encoding="utf-8").read())
        packages = [pkg("shamir-query-types", directory="crates/query/shamir-query-types"), addon_package()]
        vectors = select(["crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json"],
                         packages, config)
        self.assertTrue(vectors["flags"]["ts"])
        self.assertTrue(vectors["flags"]["node"])
        self.assertNotEqual(vectors["scope"], "all")
        self.assertEqual({item["name"] for item in vectors["crates"]},
                         {"shamir-query-types", "shamir-client-node"})
        self.assertTrue(crate(vectors, "shamir-query-types")["lib"])
        self.assertEqual(crate(vectors, "shamir-client-node")["integration"], "all")

    def test_migration_fixture_sets_ts_flag_but_builder_source_does_not(self):
        # A schema_migration_canonical_vectors.json change must set the ts flag
        # (so the TS parity suite cannot be skipped) while staying bounded, and
        # an ordinary src/lib.rs change in the same crate must not set it.
        config = load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"), encoding="utf-8").read())
        builder = pkg("shamir-query-builder", directory="crates/query/shamir-query-builder")
        fixture = select(["crates/query/shamir-query-builder/tests/fixtures/schema_migration_canonical_vectors.json"],
                         [builder], config)
        self.assertTrue(fixture["flags"]["ts"])
        self.assertNotEqual(fixture["scope"], "all")
        self.assertEqual([item["name"] for item in fixture["crates"]], ["shamir-query-builder"])
        source = select(["crates/query/shamir-query-builder/src/lib.rs"], [builder], config)
        self.assertFalse(source["flags"]["ts"])
        self.assertNotEqual(source["scope"], "all")

    def test_migration_ts_flag_depends_on_declared_edge(self):
        # With the fixture edge removed, the ts flag must disappear: the flag is
        # carried ONLY by the declared edge, not implied by the path or package.
        config = load_edges(open(os.path.join(os.path.dirname(__file__), "../../matrix/edges.toml"), encoding="utf-8").read())
        trimmed = {"edge": [edge for edge in config["edge"]
                            if not any("schema_migration_canonical_vectors.json" in glob for glob in edge["paths"])],
                   "canary": config["canary"]}
        builder = pkg("shamir-query-builder", directory="crates/query/shamir-query-builder")
        result = select(["crates/query/shamir-query-builder/tests/fixtures/schema_migration_canonical_vectors.json"],
                        [builder], trimmed)
        self.assertFalse(result["flags"]["ts"])

    def test_path_table_flags_and_fail_safe_fallback(self):
        cases = [(["Cargo.lock"], "all", {}), (["Cargo.toml"], "all", {}),
                 (["rust-toolchain.toml"], "all", {}), ([".cargo/config.toml"], "all", {}),
                 (["scripts/test.sh"], "all", {}), ([".config/nextest.toml"], "all", {}),
                 ([".github/workflows/ci.yml"], "none", {"pipeline": True}),
                 (["scripts/other.py", "docs/guide.md"], "none", {"docs_only": True}),
                 (["scripts/ci/gates/any.py"], "none", {"pipeline": True, "docs_only": False}),
                 (["scripts/ci/tests/any.py"], "none", {"pipeline": False}),
                 ([".git-blame-ignore-revs", ".claude/x.md"], "none", {"docs_only": True}),
                 (["Cargo.lock"], "all", {"deny": True}),
                 (["crates/client/shamir-client-ts/package-lock.json"], "none", {"deny": True, "ts": True, "docs_only": False}),
                 (["scripts/ci/gates/npm_licenses_check.py"], "none", {"deny": True}),
                 (["website/scripts/sync.mjs", "website/astro.config.mjs"], "none", {"ts": False, "node": False, "live": False}),
                 (["website/package-lock.json"], "none", {"deny": True, "ts": False}),
                 (["deny.toml"], "none", {"deny": True}), (["clippy.toml"], "bounded", {}),
                 (["crates/client/shamir-client-ts/src/a.ts"], "none", {"ts": True, "docs_only": False}),
                 (["mystery/file.bin"], "all", {})]
        for paths, scope, flags in cases:
            result = select(paths)
            self.assertEqual(result["scope"], scope, paths)
            for key, value in flags.items():
                self.assertEqual(result["flags"][key], value, paths)
            if paths == ["clippy.toml"]:
                self.assertTrue(crate(result, "demo")["check_only"])
            if paths == ["deny.toml"]:
                self.assertEqual(result["crates"], [])

    def test_member_manifest_change_runs_the_dependency_gate(self):
        result = select(["crates/group/demo/Cargo.toml"])
        self.assertTrue(result["flags"]["deny"])
        self.assertFalse(select(["crates/group/demo/src/lib.rs"])["flags"]["deny"])

    def test_ci_change_canary_coexists_with_normal_changed_crate(self):
        result = select([".github/workflows/ci.yml", "crates/group/demo/src/lib.rs"])
        self.assertTrue(result["flags"]["pipeline"])
        self.assertTrue(crate(result, "demo")["lib"])
        self.assertIn("changed: crates/group/demo/src/lib.rs (+1)", crate(result, "demo")["reasons"])

    def test_old_and_new_rename_paths_are_both_classified(self):
        result = select(["crates/group/demo/src/old.rs", "crates/group/other/src/lib.rs"],
                        [pkg("demo"), pkg("other")])
        self.assertEqual({item["name"] for item in result["crates"]}, {"demo", "other"})
        self.assertTrue(all(item["reasons"] for item in result["crates"]))


class LockAndManifestDiffTest(unittest.TestCase):
    @staticmethod
    def lock(leaf_version="1.0.0", middle_dependencies=("leaf",),
             leaf_dependencies=(), include_leaf=True, extra=False,
             unrelated_dependencies=()):
        rows = [
            {"name": "demo", "version": "1.0.0", "dependencies": ["middle"]},
            {"name": "middle", "version": "1.0.0", "dependencies": list(middle_dependencies)},
            {"name": "unrelated", "version": "1.0.0", "dependencies": list(unrelated_dependencies)},
        ]
        if include_leaf:
            rows.append({"name": "leaf", "version": leaf_version,
                         "dependencies": list(leaf_dependencies)})
        if extra:
            rows.append({"name": "extra", "version": "1.0.0", "dependencies": []})
        return "\n".join(
            "[[package]]\nname = %s\nversion = %s\n%s" % (
                json.dumps(row["name"]), json.dumps(row["version"]),
                ("dependencies = [%s]\n" % ", ".join(json.dumps(dep) for dep in row["dependencies"])
                 if row["dependencies"] else ""))
            for row in rows)

    def test_lock_bump_added_removed_and_member_dependency_changes(self):
        packages = {"demo": pkg("demo"), "unrelated": pkg("unrelated")}
        # middle's dependency record is unchanged by the leaf version bump;
        # traversal of the head graph must still find demo's transitive leaf.
        bump = lockfile_changes(self.lock("1.0.0"), self.lock("2.0.0"), packages)
        self.assertIn("demo", bump)
        self.assertNotIn("unrelated", bump)
        added = lockfile_changes(self.lock("1.0.0", middle_dependencies=()),
                                 self.lock("1.0.0", middle_dependencies=("extra",), extra=True), packages)
        self.assertIn("demo", added)
        self.assertNotIn("unrelated", added)
        removed = lockfile_changes(self.lock("1.0.0"),
                                   self.lock(include_leaf=False, middle_dependencies=()), packages)
        self.assertIn("demo", removed)
        self.assertNotIn("unrelated", removed)
        member_dep = lockfile_changes(self.lock("1.0.0", middle_dependencies=()),
                                      self.lock("1.0.0", middle_dependencies=("leaf", "extra"), extra=True), packages)
        self.assertIn("demo", member_dep)
        with self.assertRaises(ValueError):
            lockfile_changes("not toml", self.lock(), packages)

    def test_root_workspace_dependency_and_other_config_changes(self):
        with tempfile.TemporaryDirectory() as root:
            packages = {"demo": pkg("demo", root=root)}
            packages["demo"]["manifest_path"] = os.path.join(root, "crates/group/demo/Cargo.toml")
            member_manifest = '[dependencies]\nshared = { workspace = true }\n'
            before = '[workspace]\ndependencies.shared = "1"\n'
            after = '[workspace]\ndependencies.shared = "2"\n'
            result = root_manifest_changes(before, after, packages, root, lambda _: member_manifest)
            self.assertIn("demo", result)
            profile = root_manifest_changes(before, before + '\n[profile.dev]\nopt-level = 1\n',
                                            packages, root, lambda _: member_manifest)
            self.assertIn("--workspace", profile)

    def test_package_nextest_override_is_bounded_but_global_change_is_all(self):
        with tempfile.TemporaryDirectory() as root:
            packages = [pkg("demo", root=root)]
            base = '[[profile.default.overrides]]\nfilter = "package(demo)"\nslow-timeout = "30s"\n'
            scoped = select([".config/nextest.toml"], packages, nextest_base=base,
                            nextest_head=base.replace("30s", "31s"), root=root)
            self.assertEqual(scoped["scope"], "bounded")
            self.assertEqual([item["name"] for item in scoped["crates"]], ["demo"])
            global_change = select([".config/nextest.toml"], packages,
                                   nextest_base="[profile.default]\n",
                                   nextest_head="[profile.default]\nretries = 2\n", root=root)
            self.assertEqual(global_change["scope"], "all")


class MigrationCompatibilityFlagTest(unittest.TestCase):
    """Committed edges must carry node/ts compatibility flags for migration
    producer changes; adjacent non-migration paths must stay flag-free."""

    @classmethod
    def setUpClass(cls):
        cls.config = load_edges(open(os.path.join(os.path.dirname(__file__),
                                                  "../../matrix/edges.toml"),
                                      encoding="utf-8").read())

    def test_db_migration_producer_paths_set_node_and_ts(self):
        packages = [pkg("shamir-db", directory="crates/engine/shamir-db")]
        for path in ("crates/engine/shamir-db/src/shamir_db/system_store/catalogue/schema_migrations/journal.rs",
                     "crates/engine/shamir-db/src/shamir_db/execute/admin_db/schema_migration/schema_migration.rs"):
            result = select([path], packages, self.config)
            self.assertTrue(result["flags"]["node"], path)
            self.assertTrue(result["flags"]["ts"], path)
            self.assertNotEqual(result["scope"], "all", path)

    def test_adjacent_non_migration_db_path_leaves_node_off(self):
        packages = [pkg("shamir-db", directory="crates/engine/shamir-db")]
        # The reply-projection edge deliberately sets ts for every engine
        # execute path (the TS typed readers decode these projections), but it
        # must never widen a plain db path to the Node binding checks.
        projection = select(["crates/engine/shamir-db/src/shamir_db/execute/admin_db/other.rs"],
                            packages, self.config)
        self.assertFalse(projection["flags"]["node"])
        self.assertTrue(projection["flags"]["ts"])
        outside = select(["crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway.rs"],
                         packages, self.config)
        self.assertFalse(outside["flags"]["node"])
        self.assertFalse(outside["flags"]["ts"])
        self.assertNotEqual(outside["scope"], "all")

    def test_ts_migration_producer_sets_node_flag(self):
        packages = [pkg("shamir-client-ts", directory="crates/client/shamir-client-ts")]
        result = select(["crates/client/shamir-client-ts/src/core/builders/admin/schema-migration/plan.ts"],
                        packages, self.config)
        self.assertTrue(result["flags"]["node"])
        self.assertTrue(result["flags"]["ts"])
        self.assertNotEqual(result["scope"], "all")

    def test_every_ts_builder_path_sets_node_and_other_ts_sources_do_not(self):
        packages = [pkg("shamir-client-ts", directory="crates/client/shamir-client-ts")]
        for path in ("crates/client/shamir-client-ts/src/core/builders/admin/other/plan.ts",
                     "crates/client/shamir-client-ts/src/core/builders/write/batch.ts"):
            with self.subTest(path=path):
                result = select([path], packages, self.config)
                self.assertTrue(result["flags"]["node"], path)
                self.assertTrue(result["flags"]["ts"], path)
                self.assertNotEqual(result["scope"], "all", path)
        outside = select(["crates/client/shamir-client-ts/src/core/client/other.ts"],
                         packages, self.config)
        self.assertFalse(outside["flags"]["node"])
        self.assertTrue(outside["flags"]["ts"])
        self.assertNotEqual(outside["scope"], "all")


DICTIONARY = "docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"
GENERATED_IDS = "crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/ids.gen.ts"
REGISTER = "crates/query/shamir-query-types/src/wire/tests/wire_dictionary/register/refusal_register.json"
BUILDER = "crates/client/shamir-client-ts/src/core/builders/write/batch.ts"


class LiveClientGateSelectionTest(unittest.TestCase):
    """`live` follows what is compiled into the server or the binding."""

    def setUp(self):
        self.config = real_edges()
        self.packages = numeric_packages() + [
            pkg("shamir-test-diag", directory="crates/devtools/shamir-test-diag"),
        ]
        server = next(p for p in self.packages if p["name"] == "shamir-server")
        server["dependencies"].append({"name": "shamir-test-diag", "kind": "dev"})

    def live(self, *paths):
        return select(list(paths), self.packages, self.config)["flags"]["live"]

    def test_server_binding_and_client_changes_run_the_live_lanes(self):
        for path in (
            "crates/server/shamir-server/src/lib.rs",
            "crates/server/shamir-server-security/src/lib.rs",
            "crates/engine/shamir-engine/src/lib.rs",
            "crates/query/shamir-query-types/src/lib.rs",
            "crates/net/shamir-connect/src/lib.rs",
            "crates/client/shamir-client/src/lib.rs",
            "crates/client/shamir-client-node/js/wrapper.js",
            "crates/client/shamir-client-ts/src/core/client/client.ts",
            "docs/guide-docs/client-server-protocol-spec/wire-dictionary.json",
            "tests/e2e/e2e.test.js",
            "rust-toolchain.toml",
        ):
            with self.subTest(path=path):
                self.assertTrue(self.live(path))

    def test_changes_that_reach_neither_build_do_not_pay(self):
        for path in (
            "docs/guide-docs/KNOWN_LIMITATIONS.md",
            "crates/client/shamir-client-ts/README.md",
            "crates/server/shamir-server/tests/it.rs",
            "crates/engine/shamir-engine/src/table/tests/a_tests.rs",
            "crates/engine/shamir-engine/benches/b.rs",
            "crates/devtools/shamir-test-diag/src/lib.rs",
            "crates/devtools/shamir-e2e/src/lib.rs",
        ):
            with self.subTest(path=path):
                self.assertFalse(self.live(path))

    def test_the_mcp_jack_listener_runs_its_live_tests_in_both_languages(self):
        # The program is tested by shamir-server, the npm client by the live lane.
        self.packages.append(pkg("shamir-transport-jack", directory="crates/net/shamir-transport-jack"))
        server = next(p for p in self.packages if p["name"] == "shamir-server")
        for name in ("shamir-transport-jack", "shamir-query-named"):
            server["dependencies"].append({"name": name, "kind": None})
        for path in (
            "crates/server/shamir-server/src/engine/server/jack/request/flow.rs",
            "crates/net/shamir-transport-jack/src/server/serve.rs",
            "crates/query/shamir-query-named/src/request/named_request.rs",
        ):
            with self.subTest(path=path):
                result = select([path], self.packages, self.config)
                self.assertTrue(result["flags"]["live"])
                self.assertEqual(crate(result, "shamir-server")["integration"], "all")
        self.assertTrue(self.live("crates/client/shamir-client-ts/src/core/builders/named/request/to-named.ts"))

    def test_dictionary_edge_alone_carries_its_live_flag(self):
        trimmed = without_edges(self.config, "wire-dictionary.json")
        result = select(["docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"],
                        self.packages, trimmed)
        self.assertFalse(result["flags"]["live"])


class NumericWireLiveReaderTest(unittest.TestCase):
    """Brief 478 lane A4: a numeric producer change selects its live readers.

    Each case is a synthetic diff of one wire artefact plus the exact
    crates/jobs it must produce; the negative cases drop the declared edge and
    assert the reader disappears, which is what makes a missing edge fail a
    pull request instead of silently shrinking its coverage.
    """

    @classmethod
    def setUpClass(cls):
        cls.config = real_edges()
        cls.packages = numeric_packages()

    def names(self, paths, config=None):
        return {item["name"] for item in select(paths, self.packages, config or self.config)["crates"]}

    def test_dictionary_only_selects_rust_oracle_ts_and_addon_reader(self):
        result = select([DICTIONARY], self.packages, self.config)
        self.assertEqual({item["name"] for item in result["crates"]},
                         {"shamir-query-types", "shamir-query-named", "shamir-client-node"})
        self.assertTrue(crate(result, "shamir-query-types")["lib"])
        self.assertEqual(crate(result, "shamir-client-node")["integration"], "all")
        self.assertTrue(result["flags"]["ts"])
        self.assertTrue(result["flags"]["node"])
        self.assertEqual(result["scope"], "bounded")

    def test_generated_table_only_selects_the_rust_dictionary_oracle(self):
        result = select([GENERATED_IDS], self.packages, self.config)
        self.assertEqual({item["name"] for item in result["crates"]}, {"shamir-query-types"})
        self.assertTrue(crate(result, "shamir-query-types")["lib"])
        self.assertTrue(result["flags"]["ts"])
        self.assertFalse(result["flags"]["node"])
        self.assertEqual(result["scope"], "bounded")

    def test_fixture_and_refusal_register_only_selects_corpus_readers(self):
        for path in (REGISTER,
                     "crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/parts/corpus_checks.rs"):
            with self.subTest(path=path):
                result = select([path], self.packages, self.config)
                self.assertEqual({item["name"] for item in result["crates"]},
                                 {"shamir-query-types", "shamir-client-node"})
                self.assertTrue(crate(result, "shamir-query-types")["lib"])
                # The addon has no lib tests: an edge must select its [[test]]
                # targets, never an empty check-only row.
                addon = crate(result, "shamir-client-node")
                self.assertFalse(addon["lib"])
                self.assertFalse(addon["check_only"])
                self.assertEqual(addon["integration"], "all")
                self.assertTrue(result["flags"]["ts"])
                self.assertTrue(result["flags"]["node"])
                self.assertEqual(result["scope"], "bounded")

    def test_projection_only_change_selects_ts_readers_not_addon_checks(self):
        result = select(["crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs"],
                        self.packages, self.config)
        self.assertEqual(self.names(["crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs"]),
                         {"shamir-db", "shamir-server", "shamir-e2e"})
        self.assertTrue(result["flags"]["ts"])
        self.assertFalse(result["flags"]["node"])
        self.assertEqual(result["scope"], "bounded")

    def test_envelope_producer_selects_ts_session_readers(self):
        path = "crates/net/shamir-connect/src/common/messages/envelope.rs"
        result = select([path], self.packages, self.config)
        self.assertTrue(result["flags"]["ts"], path)
        self.assertEqual(result["scope"], "bounded", path)
        self.assertEqual(self.names([path]),
                         {"shamir-connect", "shamir-client", "shamir-client-node",
                          "shamir-server", "shamir-e2e"})

    def test_subscription_producer_selects_ts_grant_and_push_readers(self):
        result = select(["crates/server/shamir-server/src/engine/db_handler/handlers/subscribe_handler.rs"],
                        self.packages, self.config)
        self.assertEqual({item["name"] for item in result["crates"]}, {"shamir-server", "shamir-e2e"})
        self.assertTrue(result["flags"]["ts"])
        self.assertFalse(result["flags"]["node"])

    def test_shell_change_stays_rust_only(self):
        # Deliberate exclusion: the shell prints human/JSON output for operators
        # and has no TypeScript or addon reader, so its own Cargo closure is the
        # whole requirement and neither JS job may be pulled in.
        result = select(["crates/server/shamir-server/src/shell/connect/scram.rs"],
                        self.packages, self.config)
        self.assertEqual({item["name"] for item in result["crates"]}, {"shamir-server", "shamir-e2e"})
        self.assertFalse(result["flags"]["ts"])
        self.assertFalse(result["flags"]["node"])
        self.assertFalse(result["flags"]["docs_only"])

    def test_derive_crate_needs_no_edge_because_cargo_reaches_every_reader(self):
        path = "crates/query/shamir-wire-derive/src/lib.rs"
        declared = select([path], self.packages, self.config)
        cargo_only = select([path], self.packages, {"edge": [], "canary": []})
        self.assertEqual(declared, cargo_only)
        self.assertIn("shamir-query-types", self.names([path]))
        self.assertIn("shamir-client-node", self.names([path]))
        self.assertTrue(declared["flags"]["ts"])
        self.assertTrue(declared["flags"]["node"])

    def test_addon_only_change_runs_its_integration_targets_and_binding_checks(self):
        result = select(["crates/client/shamir-client-node/src/client.rs"], self.packages, self.config)
        self.assertEqual({item["name"] for item in result["crates"]}, {"shamir-client-node"})
        addon = crate(result, "shamir-client-node")
        self.assertFalse(addon["lib"])
        self.assertFalse(addon["check_only"])
        self.assertEqual(addon["integration"], "all")
        self.assertTrue(result["flags"]["node"])
        self.assertFalse(result["flags"]["ts"])

    def test_reference_fixture_helper_generator_and_committed_tree(self):
        generator = "scripts/runners/make_reference_datadir.py"
        built = select([generator], self.packages, self.config)
        self.assertEqual({item["name"] for item in built["crates"]}, {"shamir-server"})
        self.assertTrue(crate(built, "shamir-server")["lib"])
        self.assertEqual(built["scope"], "bounded")
        self.assertFalse(built["flags"]["docs_only"])
        trimmed = select([generator], self.packages, without_edges(self.config, "make_reference_datadir.py"))
        self.assertEqual(trimmed["scope"], "none")

        helper = select(["crates/devtools/shamir-e2e/examples/reference_fixture.rs"],
                        self.packages, self.config)
        self.assertEqual({item["name"] for item in helper["crates"]}, {"shamir-server", "shamir-e2e"})
        self.assertTrue(crate(helper, "shamir-server")["lib"])
        self.assertTrue(crate(helper, "shamir-e2e")["check_only"])

        fixture = select(["crates/server/shamir-server/tests/misc/fixtures/reference_epoch_1/meta.json"],
                         self.packages, self.config)
        self.assertEqual({item["name"] for item in fixture["crates"]}, {"shamir-server"})
        self.assertEqual(crate(fixture, "shamir-server")["integration"], "all")

    def test_ts_builder_change_selects_the_addon_checks(self):
        result = select([BUILDER], self.packages, self.config)
        self.assertEqual(result["crates"], [])
        self.assertEqual(result["scope"], "none")
        self.assertTrue(result["flags"]["node"])
        self.assertTrue(result["flags"]["ts"])
        self.assertFalse(result["flags"]["docs_only"])

    def test_added_deleted_and_moved_paths_keep_the_same_readers(self):
        # Git reports a deleted or added path exactly like a modified one, and a
        # rename as two paths; edge matching must not depend on the file
        # existing, so the planned lane-A1 register selects today already.
        deleted = "crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/parts/corpus_checks.rs"
        added = "crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/parts/new_scan.rs"
        self.assertEqual(self.names([deleted]), self.names([added]))
        moved = select([REGISTER, GENERATED_IDS], self.packages, self.config)
        self.assertEqual({item["name"] for item in moved["crates"]},
                         self.names([REGISTER]) | self.names([GENERATED_IDS]))
        self.assertTrue(moved["flags"]["ts"])
        self.assertTrue(moved["flags"]["node"])

    def test_missing_crate_edge_drops_the_reader(self):
        self.assertIn("shamir-client-node", self.names([DICTIONARY]))
        self.assertEqual(self.names([DICTIONARY], without_edges(self.config, "wire-dictionary.json")), set())
        self.assertIn("shamir-query-types", self.names([GENERATED_IDS]))
        self.assertEqual(self.names([GENERATED_IDS], without_edges(self.config, "wire-dict/ids")), set())
        self.assertIn("shamir-client-node", self.names([REGISTER]))
        self.assertNotIn("shamir-client-node", self.names([REGISTER], without_edges(self.config, "wire_dictionary/**")))
        self.assertNotIn("shamir-server",
                         self.names(["crates/devtools/shamir-e2e/examples/reference_fixture.rs"],
                                    without_edges(self.config, "reference_fixture.rs")))

    def test_missing_flag_edge_drops_the_job(self):
        self.assertTrue(select([BUILDER], self.packages, self.config)["flags"]["node"])
        self.assertFalse(select([BUILDER], self.packages,
                                without_edges(self.config, "core/builders/"))["flags"]["node"])
        projection = "crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs"
        self.assertTrue(select([projection], self.packages, self.config)["flags"]["ts"])
        self.assertFalse(select([projection], self.packages,
                                without_edges(self.config, "src/read/receipts/**"))["flags"]["ts"])


if __name__ == "__main__":
    unittest.main()
