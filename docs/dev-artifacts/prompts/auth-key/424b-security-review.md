# Brief: AUTH-SECURITY-REVIEW (task #2424) - independent review before the authorization branch lands

You review the change `git diff origin/master...HEAD` of this worktree (branch `numeric-fk-auth-2210`). It replaces tickets and bearer tokens by a new login: password (SCRAM) and key login (Ed25519), activation, a signature on every request, reconnect with a holder key, a REST listener, key administration, quarantine after restore. The design is `docs/dev-artifacts/design/auth-key-session.md`; the implemented protocol is described in `docs/guide-docs/client-server-protocol-spec/` (`SESSION_RESUMPTION.md`, `AUTH_PROTOCOL.md`). You are a reader who has not seen the author's reasoning: trust neither the comments, nor the tests, nor the documents; follow the code.

This is a defensive review of our own code. READ ONLY: edit nothing, write no file in the tree, run no cargo, npm or test command, no mutating git command, no sub-agents.

## Your half: the clients, persistence and operations

`crates/client/shamir-client`, `crates/client/shamir-client-ts/src` (`session-wire`, `core/protocol`, `platform`), `crates/client/shamir-client-node`, `crates/server/shamir-server/shell`, backup and restore with the credential quarantine (`shamir-sync` durability, `shamir-server` boot and the user directory), bootstrap of the first administrator, configuration of the REST listener and of allowed Origins, and the guide pages. The server protocol core belongs to the other reviewer.

Questions to answer, each from code:
1. Do the clients verify the server before they trust it (server identity pin, signature over `auth_ok`, session id, channel binding), and do they refuse a downgrade, a changed identity and a missing field? Are the three clients (Rust, TypeScript, Node) equally strict?
2. Do the Rust and TypeScript sides build exactly the same transcripts? Compare field by field and look for optional fields and text encodings.
3. Key custody: non-extractable WebCrypto keys, IndexedDB contents, key files and their permissions, holder keys in memory, zeroing, what is logged or shown in an error, what the Node binding hands to JavaScript.
4. Reconnect: can a client silently run a non-idempotent request twice; what happens to requests in flight; can a stale session be reused after logout?
5. Restore and quarantine: can a revoked key, an old password or an old session work after a restore, an import, a crash in the middle of a restore, or a restore of an older format? Can the operator lock themselves out, and is the way back safe?
6. Bootstrap: can the first-administrator path run again on an existing data directory or be used by someone else?
7. Defaults: which insecure configuration is possible without a warning (plain HTTP on a public address, wildcard Origin, no TLS)?
8. Do the guide pages promise anything the code does not do?

## Report

One standalone message in English. For each finding: severity (blocker, high, medium, low), file and line, the concrete attack or failure as a sequence of steps, why existing checks do not stop it, the smallest fix, and how sure you are (proved by reading, or suspected with what is missing). Try to refute each finding before you report it. Then answer the numbered questions one by one, also when the answer is "sound", naming the code that makes it so. Then list what you did not read. End with a verdict: may this land, and after which fixes?
