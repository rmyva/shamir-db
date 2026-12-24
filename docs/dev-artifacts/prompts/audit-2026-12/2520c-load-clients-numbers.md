# #2533 Loading, subscriptions, clients and honest numbers

Read `00-common.md` first. Report: `20261224-072638-group-4-performance-audit.md`, items Q, R, U, Y, the login part of T, "Тема 29" (full text index on open, functional index note), "Тема 32" items 1, 2, 3, 6, and the P3 item about `on_conflict.rs`.

Order (one repair after the other; stop and report rather than leave one half done):

1. T, login only: the dictionary snapshot reads the whole table catalogue once per repository. One memo and one catalogue read per login. The set of names a user gets must not change: test it for a user with rights on single tables.
2. Q: an insert decodes each row fully two or three times. One decode, handed on. `on_conflict.rs`: the linear search over the held uniqueness locks becomes a set.
3. U: the TypeScript and the Rust client translate field names twice per request; a name the server does not know makes a read-only user fetch the whole dictionary on every request. Translate once, collect missing names on a miss, remember "no such name" until the dictionary moves. The same behaviour in the TypeScript, Rust and Node client. A name registered later by someone else must be found: say by what signal.
4. R: the snapshot threshold of a vector index becomes the greater of the present constant and 5 % of the live vectors. The environment variable still wins. Describe the price (a longer open after a crash).
5. Y: S subscriptions of one repository read and decode one journal event S times. Share the decoded page per repository, bounded in bytes. Rights stay checked per subscription and nothing may pass from one to the other.
6. Full text index on open: only if there is time, and only with a proof that the stored numbers belong to the state on disk; otherwise report.
7. Documents: `KNOWN_LIMITATIONS.md` §11 names the build its numbers come from; the functional index is not rebuilt on open; `CAPACITY_PLANNING.md` loses the numbers that contradict the measurements, `redb`, and claims without a measurement. Write only what the code or a recorded measurement shows; do not invent numbers.

Your files: `shamir-engine-table/src/write/insert`, `shamir-vector`, `shamir-index/src/backends/fts_ranked_backend.rs`, the subscriptions and the login snapshot of the server, the clients, the two documents. Not yours: `shamir-engine-table/src/read`, `write/delete`, `write/update`, `shamir-engine-tx`, `shamir-tx`.

Tests count work, not time.
