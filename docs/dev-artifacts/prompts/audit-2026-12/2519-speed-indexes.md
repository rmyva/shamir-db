# #2519 Indexes and read limits do the work they promise

Read `00-common.md` first. Report: `20261224-072638-group-4-performance-audit.md`, items C, D, F, G, I, J3, L, M.

Order (one repair after the other; stop and report rather than leave one half done):

1. C: a schema rule `unique` scans the whole table on every insert. Use a unique index of the field when there is one; without one keep the scan and say so in the guide.
2. D: `eq` and `in` do not use a unique or a sorted index although `DDL.md` promises it. Reads, `update`, `delete`, `upsert` and foreign keys all suffer.
3. G: only one of the two bounds of a range is used.
4. F: `limit` is applied after every found row was read. Only where the order and the residual filter allow it.
5. L: one needless empty trip to fjall per read. M: a cold read walks all versions of a row.
6. J3: the subscription cache of a quiet repository is never cleaned.

The branch already holds the repairs of #2516, #2517 and #2518: the whole `where` is checked again on each row, `compile_row_filter` compiles it, and `index_scan_parity.rs` compares index answers with scans. Every index path you add must keep these three. A read inside a transaction must still record what it read.

Tests count work, not time: rows read, store trips and scans at N = 100 and N = 10 000 must not grow with N. Extend `index_scan_parity.rs` with the new paths.
