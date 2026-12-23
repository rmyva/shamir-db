# Zero pending conversion shards

This directory holds the pending-conversion shard files (`step_*.txt`).
`SeedRepositoryStatus` — the last row, in `step_7.txt` — graduated when the
S8 producer lane landed: the real `replication_status` producer and every
reader (the typed reply-record ID 8 carrier, the Rust client expected-slot
reader, the shell projection, the vectors and the negative reachability
proof) are covered, so the legacy `SeedRepositoryStatus` DTO is classified
named-only in `wire_dictionary_ledger/core/status.rs`
(`PLAIN_STRUCT_DRIFT_PROOFS`, evidence in
`wire/tests/seed_subscription/wire_tests.rs`) instead of pending.

There are no pending conversion rows left. An empty `.txt` shard is
rejected by `core/shard_checks.rs`, and a missing directory must still
fail — so the zero state is this tracked README, never an empty shard
file and never "missing = complete".
