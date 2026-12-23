# Brief: AUTH-SECURITY-REVIEW (task #2424) - independent review before the authorization branch lands

You review the change `git diff origin/master...HEAD` of this worktree (branch `numeric-fk-auth-2210`). It replaces tickets and bearer tokens by a new login: password (SCRAM) and key login (Ed25519), activation, a signature on every request, reconnect with a holder key, a REST listener, key administration, quarantine after restore. The design is `docs/dev-artifacts/design/auth-key-session.md`; the implemented protocol is described in `docs/guide-docs/client-server-protocol-spec/` (`SESSION_RESUMPTION.md`, `AUTH_PROTOCOL.md`). You are a reader who has not seen the author's reasoning: trust neither the comments, nor the tests, nor the documents; follow the code.

This is a defensive review of our own code. READ ONLY: edit nothing, write no file in the tree, run no cargo, npm or test command, no mutating git command, no sub-agents.

## Your half: the server and the protocol core

`crates/net/shamir-connect`, `crates/net/shamir-transport-http`, `crates/net/shamir-transport-ws`, `crates/server/shamir-sync/src/sync/connection`, `crates/server/shamir-server-security`, `crates/server/shamir-server/src` (key administration handlers, REST dispatcher and session verifier). The clients, backup/restore and the shell belong to the other reviewer.

Questions to answer, each from code:
1. What exactly is signed and MAC-ed in each step (login, activation, request, reconnect, REST), is every security-relevant value bound (server identity, channel binding, session id, Origin, binding mode, sequence number, method, path, body), are the domains separated, is every length-prefixed or fixed-size, can a message of one kind be accepted as another?
2. Replay, reordering, gaps and concurrent use of request sequence numbers; REST nonces: store limits, expiry, clock changes, eviction that reopens a replay window.
3. Session families: rotation (`SessionFamilyStore::rotate` is never called in production although the design asks for a rotation every five minutes: how much does that weaken?), eviction, revocation racing with login, reconnect and running requests, epochs, limits per user.
4. Key administration: `add_auth_key` signs the bare nonce without a domain tag; the rollback in `revoke_auth_key` after an epoch race ignores an error and may refuse on the last key; `last_recovery` is recognised by an error text; the "fresh primary login" requirement; who may manage whose keys.
5. Attacks before authentication: user enumeration by answer or timing, memory and CPU limits, rate limits per address and per user, Argon2 cost control, HTTP parsing (request smuggling, header limits, slow clients), blocking storage calls on async threads.
6. Constant-time comparison, zeroing of secrets, secrets or key ids in logs, errors and audit records, randomness sources.
7. Failure paths: what happens when storage, audit or the clock fails: open or closed?

## Report

One standalone message in English. For each finding: severity (blocker, high, medium, low), file and line, the concrete attack or failure as a sequence of steps, why existing checks do not stop it, the smallest fix, and how sure you are (proved by reading, or suspected with what is missing). Try to refute each finding before you report it. Then answer the numbered questions one by one, also when the answer is "sound", naming the code that makes it so. Then list what you did not read. End with a verdict: may this land, and after which fixes?
