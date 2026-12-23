# 247 - WIRE-DICT programme status audit against the integration line (read-only audit, one report; tasks #2027 to #2031, #2061 to #2063, #2072, #2073)

Strategy: a NEW rush executor session on branch `wire-dict-ledger-audit` (base: `wire-dict-2-integ`). DOCUMENTATION ONLY: this round writes ONE new document and touches no Rust, TypeScript, JSON, workflow or manifest file, so it needs no cargo and no TypeScript tool. Siblings in other worktrees edit TypeScript and Rust client files: touch nothing except the one new file.

## Why this round exists

The wire dictionary programme (numeric keys on the wire) has been worked in many small branches and rounds, and the task ledger kept by the orchestrator no longer reflects the code reliably: some tasks are still marked pending although parts of their acceptance were delivered on the way (for example the numeric limits preprocessor lives in `crates/query/shamir-query-types/src/wire/preflight/`), others depend on owner decisions that are scattered over several design documents. The owner needs one precise, evidence-backed picture of what is done, what is partial, what is not started and what is blocked by whom. This round produces it.

The tasks to audit, with the acceptance as the ledger states it:

- #2027 WIRE-DICT-1: snapshot of the protocol dictionary and a type audit, no wire change (umbrella of the programme).
- #2028 WIRE-DICT-2 (before release): numeric encoding on the wire: the IndexedKeys adapter, hand-written forms for non-indexable types, `BatchOp` and the bridge; the server still accepts both forms.
- #2029 WIRE-DICT-3 (before release): Rust clients, shell and napi/Node send the numeric form, the server answers numeric, protocol version, specification. (Standing decision: napi and the shell stay named.)
- #2030 WIRE-DICT-4 (before release): the TypeScript client codec by dictionary and type graph, byte-for-byte parity with Rust (rounds C1 to C4a are on the integration line; the remaining plan is being written in `docs/dev-artifacts/design/wire-dict-4-ts-codec-c4b-plan.md` on another branch: do not read or touch it).
- #2031 WIRE-DICT-5 (before release, last step): strictness: server and clients reject string keys and the acceptance of the old form is removed; specification, guide, re-measure.
- #2061 WIRE-DICT-2.2 closure of the types: the effective snapshot of numbers and a completeness check over the graph, explicit forms for every category (internally tagged, untagged, flatten, hand-written, `BatchOp`), typed DTOs instead of named `QueryValue` payloads.
- #2062 WIRE-DICT-2.3 operands and preflight: the operand slot registry, the numeric limits preprocessor (an avalanche-of-duplicate-keys test), classification before the id-keyed insert.
- #2063 WIRE-DICT-2.4 server codec and replies: root grammar, the HTTP selector for requests without a body, one `encode_reply` with the request's codec, the split of the delivery cache, mirroring of replies, pushes and replication.
- #2072 WIRE-DICT-2.2g typed reply DTOs (step 7): ten `QueryValue` replies, six preserved migration forms and `SchemaMigrationWarning`/`PlanResult`; one type per commit with a producer and a reader trace.
- #2073 WIRE-DICT-2.2h close (step 8): the ratchet at zero, named-compatibility fixtures for the consumers of section A.

Read first, completely: the design documents `docs/dev-artifacts/design/wire-keyword-dictionary.md`, `wire-dict-2-*.md` (all of them), `wire-dict-4-ts-codec.md`, `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md`, the ledger code and shards under `crates/query/shamir-query-types/src/wire/` (search for `ledger`, `status.rs`, `shards`), the snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, and then the code each task names.

## What must be true afterwards (acceptance)

ONE new file `docs/dev-artifacts/design/wire-dict-program-status-audit.md`, English, tables over prose, every statement marked OBSERVED (with a repository path and line, or a test name that proves it) or INFERRED, with these sections:

1. SUMMARY TABLE: one row per task above: status (DONE / PARTIAL / NOT STARTED / BLOCKED), a one-line reason, and the evidence.
2. PER TASK: the acceptance split into its parts, each part DONE or NOT DONE with evidence (file and line, test name, or the CI-verified branch name from the git history: `git log` and `git show` are allowed and read-only). For every NOT DONE part: what exactly is missing, the files it would touch, whether it can start now, and what blocks it. Say explicitly which tasks the ledger should close, split or re-describe.
3. LEDGER STATE: the real counts of the wire dictionary ledger (types classified, pending, by category) read from the ledger code and its shards on this branch, and what the ledger tests enforce.
4. OWNER QUESTIONS: every open decision of the programme found in the design documents (the typed reply envelope, `in_doubt_reason`, the exceptions list, the named-path raw depth guard, the home of the TypeScript id artifact, the header selector for bodyless requests, and any other): for each, the document and line where it is stated, the options, the recommendation if the document gives one, and which tasks it blocks.
5. CRITICAL PATH: the shortest ordered list of work that remains until the programme can be closed, separating what an executor can do now from what waits for the owner, with a rough size for each item (rounds of one executor session).

## What this round does NOT do

No code, test, vector, snapshot, workflow, manifest or version change; no other document is edited; no statement you cannot prove from a file or a git object (mark it INFERRED); no dates or promises. Aim for about 500 lines at most.

## Rules for this round

- Run NO build, NO test, NO project code, NO cargo, NO npm, node or tsc; no worker or sub-agent may run any either. Reading files and the read-only git commands `status`, `diff`, `log`, `show` are all you need.
- Edit only the one new file named above, with the edit tools; do not rewrite files through a shell heredoc.
- Never write an absolute path of this machine into the document: write paths relative to the repository root.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Final report: the first line says whether any worker ran a build or a test; then the summary table, the count of tasks per status, the list of owner questions, the critical path, and `wc -l` of the document.
