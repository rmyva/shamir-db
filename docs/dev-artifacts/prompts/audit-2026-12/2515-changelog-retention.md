# #2515 The changefeed journal is never cut

Read `00-common.md` first.

`__changelog__` keeps the full body of every row ever written. Nothing deletes from it on a running server (`ChangelogStore` in `crates/storage/shamir-tx/src/changefeed/feed/core.rs` has no delete), so the disk grows for ever and deleted personal data stays readable through `changes_since` and reaches new replicas.

Decided: keep 7 days and at most 1 GiB per repository by default; both limits are options of the repository, in DDL and in every client (Rust, TypeScript, Node, shell).

- Cut from the beginning up to a version F. F is stored durably BEFORE anything is deleted; a crash in between loses nothing and repeats the cut.
- A read before F answers `gap_at` honestly; a replica then seeds anew. Never an empty or partial answer without the gap.
- A live replica, `list_journal_holds`, an online copy and a running first load of a replica hold the journal. The size limit is hard: past it the hold loses and its owner gets the gap.
- Run in small slices beside `HistorySweep` (`drain/history_sweep.rs`, already in this branch) under the same replay lock, so that commits do not stall.

Read before you start: `feed/core.rs` (`gap_at`), `changelog_store.rs`, `clean_horizon`, the journal holds, `docs/guide-docs/guide/08-interconnect.md`, `KNOWN_LIMITATIONS.md` (Replication). Correct `data-protection.md`, which says truthfully today that the journal is not cut.

Tests at least: age limit, size limit, restart between storing F and deleting, a hold that is respected and a hold that is overrun, a subscriber behind F, options through DDL, a reopened repository keeps its limits.
