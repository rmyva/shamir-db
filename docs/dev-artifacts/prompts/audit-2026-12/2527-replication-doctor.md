# #2527 Replication names the true cause, the doctor compares entries, history ends

Read `00-common.md` first. Reports: `20261224-071953-audit-group6-code-quality.md` (Б6) and `20261224-071113-earlier-audits-open-findings.md` (section 1.3).

1. Б6: a failed read looks like `seed_wrong_scope` and the like, and `streams(...).unwrap_or_default()` passes over a protective check. A storage failure gets a cause of its own and the check fails closed.
2. A follower accepts local writes by default and the settings have no switch. Do not change the default. Write in your report what a user meets today, the options and your recommendation.
3. The doctor compares only the numbers of index entries, not the pairs "value - row". Compare the pairs in both directions, for every kind of index, in bounded memory. Another branch (`ops-2524`) rewrites the loop over tables in `doctor.rs`: work in the engine's `verify`, and touch `doctor.rs` as little as possible.
4. `purge_below_ts` and `vacuum_key` remove a commit time that all rows of the commit share: under retention by age the other rows then stay for ever. A time goes only with its last user.
5. Tombstones and commit times of deleted rows are never removed, and the map `cells` grows with the number of touched rows. Remove them once no snapshot, retention or online backup needs them. If this is larger than the rest together, do 1, 3 and 4 completely and report a design for 5.

The branch already holds the removal of old versions (`history_sweep.rs`) and the cut of the changefeed journal (`journal_retention.rs`): use their slices and their lock, add no second background task.

Tests: a crash between two steps of a removal leaves nothing wrong after the reopen; a wrong, a missing and a surplus index entry are each found and repaired; a row of an old commit is removed under retention by age although another row of the same commit went first.
