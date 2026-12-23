# 188 — WIRE-DICT-2 package 2: independent review of the plan (task #2065, review step)

Strategy: one rush session on branch `wire-dict-2-plan`, READ-ONLY on everything. You are an independent reviewer: find the holes in the plan, do not confirm it. No other session touches this tree.

## What to review

`docs/dev-artifacts/design/wire-keyword-dictionary.md`, the section "Package 2 plan (2026-11-29)": sections A to F are the planning session's inventory and first answers, section G is an orchestrator ruling, section H records the evidence of a spike and rewrites the split into eight steps and four owner decisions. Judge section H against the CODE, not against the other sections.

The spike code is in the read-only worktree `worktrees/wire-dict-2-mode` (branch `wire-dict-2-mode`, head `4653c62d8`): it is throwaway; its CI run (46272259990) compiled on three systems with 706 of 714 lib tests passing; the eight failures are three request oracles with wrong hand-built constants and five scanner/layout consequences of moved files. Package 1 (the adapter `IndexedKeys`, the strict decoder `StrictIds`, the macro `external_enum!`) is in `crates/query/shamir-query-types/src/wire/codec/`. The real types are under `crates/query/shamir-query-types/src/{wire,read,ops,admin,durability}`.

## Questions to answer, each with `file:line` evidence (an unverified claim is not a finding)

1. THE FLAG. Section H claims a default-off thread-local flag set only by `wire_encode` / `wire_decode` is safe. Find every place the wire request and reply types are encoded or decoded today (server handlers, clients, replication, WS and REST paths, the napi binding) and say for each: synchronous or across an `.await`, on the calling thread or moved (`spawn_blocking`, a pool, `rayon`)? Is there any place where ONE logical encode or decode can run on two threads, or where a named encoder runs INSIDE a wire encode (inherits the flag)? Any `Serialize`/`Deserialize` impl of a reachable type that itself calls an encoder?
2. `remote = "Self"`. Section H claims the named path survives by construction. Check the 13 internally tagged, 2 adjacently tagged and the untagged types of the snapshot (`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`): which carry attributes that `remote` does not support or changes (`flatten`, `from`/`into`/`try_from`, `deny_unknown_fields` on the enum, `transparent`, `with`, generics, lifetimes)? List the ones that cannot use the pattern.
3. THE ONCE-ONLY RULE. Is it enforceable? What stops a future mode-aware impl from wrapping again, and what stops a wire entry point from being called without the adapter (compile-time or test)? What does it mean for `external_enum!` and for types that are serialized by `IndexedKeys`'s own capture (`capture_value` calls `rmp_serde::to_vec` inside the adapter)?
4. THE SPLIT. Are the step contents, the file overlaps and the claimed parallelism of steps 3, 4, 5 and 7 true? Check for shared files (a type used in two steps, a shared test fixture, the snapshot, the scanner registry, `mod.rs` manifests with the 7-entry limit) and say which steps in reality serialize. Is any type of the closure (35 named descendants, 55 named entries, 13 hand-written, the replication and push types) missing from every step?
5. THE SIZE. Using the spike's measured cost, is "700 to 1,000 lines" for step 2 and the other steps credible? What is the biggest risk to the schedule?
6. THE OWNER DECISIONS. Are the four decisions framed fairly (mode against mirrors, proc-macro against declarative macros, unit variant grammar, scanner registry change)? Is there a fifth the owner must make that the plan hides?

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. You need no cargo command at all in this step; the only allowed local commands are read-only inspection.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. You write NO file in the repository.

Use only ABSOLUTE paths (from the launch message) for anything outside your worktree.

## Report (fourteen lines at most)

Per question 1 to 6: the verdict (holds / does not hold / unverifiable) and the strongest evidence. Then: the three most serious defects of section H in order, and what you could not establish.
