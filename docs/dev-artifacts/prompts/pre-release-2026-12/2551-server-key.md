# #2551 A command that replaces a stolen server identity key

Read `00-common.md` first.

**Problem.** `KNOWN_LIMITATIONS.md` §12: no command changes the server identity key; only a new data directory gets a new one. The library has `ServerIdentityState::rotate` (`crates/net/shamir-connect/src/server/ops/rotation.rs`), used by tests only. It keeps the old key for 7 days and signs the new one with it: right for a planned change, wrong for a stolen key.

**Wanted.** An offline command of `shamir-server` for the stolen-key case. Name and shape follow the existing offline commands: data directory lock, refusal while the server runs, account and file rights, confirmation, exit codes, `--help`.

1. It generates a new Ed25519 key and stores it durably and atomically with the version raised by one. No previous key, no overlap, no rotation proof: nothing signed by the old key is accepted for the new one. An overlap that was active is ended. A crash leaves either the old state or the new one, never a mix.
2. Everything that rests on the old key stops being accepted after the start: list what that is (resumption, sessions, anything derived from the seed) from the code and prove each with a test. Find out which other secrets lie in the same file as the key (`server_meta.rs`: server secret, ticket keys, lockout keys). A thief of the file has them too: decide from the code which can be replaced without locking users out, replace those in the same step, and name the rest to the operator with what to do.
3. It prints the new pin in the exact form the clients, the shell profile and `[replication].upstream_pins` take, and what the operator must do next: pins of clients, followers and profiles; old backups still hold the old key. It never prints a secret. An audit record if offline commands write one.
4. A client with the old pin gets the existing clear refusal in Rust, TypeScript and Node; no client accepts the new key silently. Check, do not redesign.
5. The planned change with a 7-day overlap is NOT part of this task. Do not add it.

**Tests.** Unit: atomic replacement, version, no previous key, damaged and missing meta, lock held. End to end in `shamir-e2e`: change the key, start, old pin refused, new pin logs in with the same password, data intact.

**Documents.** `KNOWN_LIMITATIONS.md` §12, `client-server-protocol-spec/IMPLEMENTATION_GUIDE.md` §5, `AUTH_PROTOCOL.md` §6.4 and §12.2 (what exists, what does not), a section in `guide/07-operations.md`, `CHANGELOG.md`.

Your files: `crates/net/shamir-connect`, `crates/server`, `crates/devtools/shamir-e2e`, the documents above. Not yours: the slow-query log (`db_handler/repo_admin/execute.rs`, `db_handler/handler/attach.rs`), `.github`.
