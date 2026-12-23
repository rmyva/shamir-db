# Brief: TS-LIVE round 2 (task #2434, part 1) - the TypeScript client understands every reply of the real server

Round 1 (`434-ts-live-fix.md`) made the server accept the requests. The live run of its result still has 199 failures in 30 files, now almost all in the REPLIES. First errors, grouped:

- 132: `QueryRecord: numeric row member N (id) is not a canonical baseN RecordId` (`core/support/wire-dict/adapters/impl/c4k/query-record.ts`, `readRowRecordId`)
- 31: `QueryRecord: unknown schema operation tag N` (`readSchemaReceipt`)
- 5: `QueryRecord: nested slice depth budget exceeded` (access tree)
- 1: member `retention` has no TypeScript payload reader; 1: `invalid activity continuation`
- history reads return too few or wrongly ordered rows (3), `$query` from parent to child (1), `stddev` refused (1), five `access_denied` where access was opened (perhaps follow-ups)
- tests that expect labels the wire folds or renames: `multi_repo_subscriptions_not_supported`, `distinct_not_supported_for_fast_path...`, `fk_requires_index`, `unique_requires_index`, `nested_tx_not_supported`
- six uploads of functions, refused on purpose at that commit; task #2447 restores them: not yours
- `hmac_required`, `hmac_mismatch`, `permission_denied`, `schema_migration_in_progress`: this branch already has separate codes for them (task #2438), check that they now arrive and are read

## The real cause to remove

The decoders were tested against fixtures written by hand in TypeScript, so both sides of a test shared the same mistake. For EVERY kind of reply (each `DbResponse` variant, each `QueryRecord` tag, each typed reply and receipt, statuses, pages, grants, pushes, faults), compare the TypeScript reader with the Rust `Serialize` of the same type, member by member: id, type, optional or not, nesting, enum ids, encoding of record ids, 64-bit integers, times, byte strings. List every difference. Then replace the hand-made fixtures by bytes that Rust produces: the shared vectors (`numeric_vectors.json`, written and checked by the Rust tests) get a row for each reply kind that has none, and the TypeScript tests decode those. You cannot run Rust here, so derive new vector bytes exactly from the Rust code with a small script outside the repository, check the script by reproducing existing vectors, and say in the report which rows CI has to confirm.

Fix the client where the client is wrong. The numeric wire is the contract: do not change it; if Rust itself is inconsistent, report it with evidence. If a label that a live test expects was folded on the server: decide by whether an application needs to tell the cases apart. If yes, name the code that should be added and list it (do not add it here); if no, change the assertion to the code that arrives, keeping its meaning.

Before you finish, go through every live test file (`src/__tests__/**/e2e-*.test.ts`) once more and predict for each test: passes, or fails because of which other task. The next live run is compared with your prediction.

Not yours: sessions and login (`core/protocol`, `session-wire`, `platform`), the Node package (task #2443 uses `createNumericExecutor`, keep its interface), `.github/**`, `scripts/ci/**`, Rust code except vectors and the tests that check them.

## What may run here

`npm ci` once, `npm run typecheck`, single vitest files or folders, one full vitest run at the end, always under the CPU cap of the launch message, output to a log file outside the repository. NOT allowed: cargo except `cargo fmt`, building the server, the live suites.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. No push, no sub-agents. At most 7 entries per folder and 1000 lines per source file, one primary export per file, terse comments, no private machine path in any file. No test is skipped or deleted to get green.

## Report

One standalone message in English: the table of differences between Rust and TypeScript (type, member, was, is); fixes with file and line; new vectors; changed live assertions with the reason; the prediction per live file; codes that should be separated; what is open.
