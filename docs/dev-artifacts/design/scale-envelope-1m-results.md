# Scale envelope, 1 000 000 rows: scaling-mode results (2026-12-08)

Source: the `perf-gate` workflow, job `scale-envelope`, `scale_mode=scaling`,
`scale_scaling_rows=1000000`, hosted Linux runner, table loader. Tasks #2134,
#2195, #2200.

## Run 1 — before the ordered overlay (branch `scale-step2-2195`, run 48091364883)

| Phase | Result |
|---|---|
| load 1M rows | 36.8 s |
| `scaling_scan_hot` (full scan right after load, 1M rows in the overlay) | TIMEOUT: 143 999 rows in 1813 s |
| `scaling_env_after_create` (regular index on 1M rows) | TIMEOUT (1800 s) |

Cause: the snapshot stream kept the overlay winners in an insertion-ordered
map and removed each matched winner with `shift_remove`, an O(N) shift. While
the drainer materialised history during the scan, every history row paid a
shift over up to 1M entries: about 12.5 ms per row.

## Run 2 — overlay winners in a `BTreeMap` (branch `scale-verify-2195`, run 48123206254)

| Phase | Elapsed | Rows/s |
|---|---|---|
| load 1M rows | 32.5 s | 30 800 |
| `scaling_scan_hot` | 1.79 s | 557 700 |
| `scaling_scan_snapshot_hot` | 1.69 s | 592 600 |
| `scaling_reopen` | 1.45 s | |
| `scaling_scan_cold` | 1.38 s | 726 900 |
| `scaling_reopen_snapshot` | 0.29 s | |
| `scaling_scan_snapshot_cold` | 1.32 s | 757 100 |
| `scaling_create_index_regular` | 25.8 s | |
| `scaling_create_index_sorted` | 26.0 s | |
| `scaling_index_before_load` (index exists before the load) | 52.7 s | 19 000 |
| `scaling_index_before_reopen` | 5.6 s | |

Peak RSS 2.6 GiB; the cold scan allocates 76 MB peak against 1.75 GB for the
hot one.

## Reading

- The hot-scan and index-build timeouts were one defect, fixed by the ordered
  overlay map: both phases dropped from the 30-minute bound to seconds.
- Cold scans after a reopen (list stream 1.38 s, snapshot stream 1.32 s) are
  within 5 % of each other; the cold snapshot scan now runs before the full
  scan on a freshly reopened instance (#2195).
- Loading with an index in place costs 1.6x a plain load; reopening a table
  with an index takes about 4x a reopen without one (5.6 s against 1.4 s).
