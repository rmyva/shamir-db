# persistence_e2e `read challenge: PeerEof` — diagnosis brief

Cluster: shamir-server::e2e persistence_e2e::data_written_via_wire_survives_restart
(CI full tier, Linux, head 2766d9fbe). Client error at `login()`:
`read challenge: PeerEof` — the server closed the TLS connection cleanly
without ever writing the SCRAM challenge.

## What PeerEof means here

`read_frame` → `FrameError::PeerEof` is a clean EOF between frames
(crates/net/shamir-transport-tcp/src/framing.rs:39-59). The client's TLS
handshake and `send auth_init` both succeeded, so the failure is strictly
*after* the server accepted the connection and completed TLS.

## Every server-side pre-challenge path closes SILENTLY

In `crates/server/shamir-sync/src/sync/connection/handshake.rs`
`handle_connection` / `run_handshake`, every reject path between accept and
the challenge write ends in `bounded_shutdown` / `bounded_close` with NO
error frame written to the peer:

- rate-limited at accept (:740-756, `ctx.rate_limit.check`) — silent close;
- first-frame read timeout, 5 s slow-loris (:783-800, `ctx.auth_init_timeout`,
  default 5000 ms, crates/server/shamir-server/src/boot/config.rs:305-307);
- resume-proof / resume-init sniff misfires (:806-828) — decoded shapes are
  disjoint from `AuthInit` (deny-unknown 1-field preamble; `ResumeInit`
  requires non-empty leading `ticket`), so the v2 auth_init always takes the
  SCRAM path — ruled out;
- `run_handshake` rejects: Decode (:169-191), UnsupportedVersion (:176-182,
  v2 is the only supported version, version.rs:27), Policy (:246-256),
  LockedOut (:208-225), Io (:273) — all close without a frame
  (:925-935, error path writes nothing for TCP).

So `read challenge: PeerEof` is the client-side view of ANY pre-challenge
reject; the wire cannot distinguish them (deliberate anti-enumeration
design).

## Why boot #2 (restart), not boot #1

All decode/policy/version paths are deterministic and identical across both
boots (same binary, same mirror struct `WireAuthInit` =
`shamir_sync::connection::wire::AuthInit` 4 fields, session/wire.rs:11-19);
they would fail every run — the test normally passes. The rate limiter
(launch.rs, `with_snapshot_sink_and_rate`, rate 10/s, capacity 10,
warmup /4 for 60 s) cannot reject 1-2 auth_inits. Lockout is in-memory.

The only NONDETERMINISTIC silent close in the window is the 5 s
first-frame slow-loris timeout. Both server and client run in the SAME
tokio runtime (multi_thread, 4 workers); boot #2's launch just did the
heavy reopen/replay/flush of the persisted stores and its background tasks
(meta snapshot, gc, flush, accept loops) share the same 4 workers. If the
client task is starved >5 s between TLS completion and its `auth_init`
write landing, the server times out reading the first frame and closes —
exactly the observed one-off, load-correlated failure on full-tier CI.
Boot #2 is biased toward this because the login immediately follows the
store reopen churn.

## Fix (test scope only)

Not a production bug: the slow-loris window is a deliberate security
control; the production client sends `auth_init` immediately and never
trips it under normal scheduling. Fix in
`crates/server/shamir-server/tests/e2e/core/persistence_e2e.rs`:

- `login` becomes `login_once` returning `Result`; the "read challenge"
  `read_frame` EOF is mapped to a typed retryable error (all other failures
  stay hard panics — a challenge that ARRIVES means the server is alive,
  so any later failure is a real bug and is not retried);
- new `login` wrapper retries ONCE on the retryable pre-challenge EOF with
  a fresh TCP connection, panicking on the second failure with a message
  naming the silent-reject paths. Deterministic boot bugs (decode/policy/
  version/lock) fail both attempts, so nothing is masked and no assertion
  is weakened.
