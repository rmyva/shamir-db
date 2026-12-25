# #2560 Repairs after the review of QUIC

Read `00-common.md` first, then the contract in `2560-quic.md`. Worktree: the one named in your prompt (branch `quic-2560`). Confirm each point before you repair it.

1. **Spoofed addresses take the slots of a victim** (`server_launcher/accept_loops.rs`, `endpoint/server.rs`). Decision: every address that is not validated gets a Retry, always, before a slot of any limit is reserved. The threshold goes away; the cost is one round trip per connection. The contract's point 5 changes accordingly in `TRANSPORT_QUIC.md`. Test: the server accepts only a connection whose address was validated, and an attempt without the answer to the Retry takes no slot (TCP of the same address still connects at a limit of 1).
2. **An oversized frame is reported as a truncated one** (`shamir-client-ts/src/platform/connect/webtransport/frame-reader.ts`, `socket.ts`).
3. **Server stop loses replies already written.** Contract: drain, then close with a code. On stop each connection stops reading new requests as over TCP, finishes its stream, waits with a bound for the acknowledgement, then closes. The whole stop stays within the existing shutdown budget. Test: a reply larger than one packet flight that is written before the stop arrives whole.
4. **Connections outlive their limit slots** (`channel/stream.rs`, `Drop`; `webtransport/watch.rs`). The drain is awaited inside the connection task while its guards are held; a detached task remains only as a fallback for a client. Test through the limiter.
5. **False statements in documents**: `KNOWN_LIMITATIONS.md` (two places on the Node binding), `CHANGELOG.md` (one coherent QUIC section, no leftovers of merges), `ROADMAP.md`, `TRANSPORT_QUIC.md` (users of `tls_exporter`). Search for others.
6. **Tests that cannot fail**: Retry (assert it happened), the limit before login (long `auth_init_timeout`, short wait), session tickets (none issued), as named in the code: `transport_tests.rs`, `session/quic/wire.rs`, `browser/webtransport/refusals.rs`.
7. **An invalid `server_name`** gives the same error as over TCP.
8. Unconfirmed by the review, look and decide: can a browser drop the last reply when the session is closed right after it? If the specification allows it, close only after the stream was acknowledged.

Your files: everything `git diff pre-release-2548...quic-2560` touches.
