# #2531 Reads: aggregates, top-K, more index shapes, cursor pages

Read `00-common.md` first. Report: `20261224-072638-group-4-performance-audit.md`, items E, H, N, O, P. The branch already holds C, D, F, G, L, M of the same report: look at the code, not at the line numbers of the report.

Order (one repair after the other; stop and report rather than leave one half done):

1. E: `sum`, `avg`, `count(*) where`, `group by` and `where … order by x limit K` without an index fail with `result_too_large` from about 10 MiB of matching rows. Top-K charges the byte budget for what the heap holds and gives back what it evicts. Aggregates accumulate during the scan and charge per group, on the scan path and on the index path alike. An aggregate over an unbounded set of values (`count distinct`, collected lists) stays charged. The answers must not change by one digit: number kinds, `NULL`, `NaN`, decimals, order of groups. `rowwise_byte_budget_tests.rs` pins refusals: keep those that still protect memory, say which ones you change and why.
2. H: `delete` and `update` use a sorted index for a range; `or` of indexed conditions; `like 'abc%'` over a sorted index only where the order of keys proves it right.
3. N: a cursor page and `AS OF` do not rescan the snapshot. The order of rows over the pages must equal today's; a page boundary under concurrent writes neither repeats nor loses a row.
4. O: a pessimistic read locks the rows its index and `limit` select. Keep "lock first, then read", and check the row again after the lock.
5. P: rows found by an index take the same direct path to the reply as scanned rows.

The whole `where` is checked again on each row, `compile_row_filter` compiles it, `index_scan_parity.rs` compares index answers with scans. Every path you add keeps these three and is added to the parity test. A read in a transaction still records what it read (`Serializable` depends on it).

Your files: `crates/engine/shamir-engine-table/src/{read,write/delete,write/update,table_manager/accessors}`, `crates/engine/shamir-engine-query`, the cursor handlers of the server. Not yours: `shamir-engine-tx`, `shamir-tx`, `write/insert`, the clients.

Tests count work, not time: rows read, store trips, bytes charged at N = 100 and N = 10 000.
