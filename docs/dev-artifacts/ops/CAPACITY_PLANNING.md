# Capacity planning — ShamirDB server

What is known about the server's resource use: what follows from the code and
the configured caps in `server.ktav`, and what has been measured. Memory per
session and per connection, request cost and request throughput have not been
measured; take them from `/metrics` of your own deployment.

## Memory

**Gated KDF working memory** ≈ `argon2_concurrent_max × kdf_defaults.memory_kb × 1.05` KiB, not peak process RAM. Queued blocking jobs retain passwords and task state, and permit waiters use thread stacks. Bootstrap, bootstrap-token rotation, follower outbound SCRAM, and SQL `argon2id` use memory independently. Admission also does not isolate the blocking pool: up to `2 × argon2_concurrent_max` jobs are admitted, while both server runtimes keep Tokio's default **512** blocking threads, so any setting above **256** lets the gate's own backlog fill the shared pool and queue unrelated blocking work (WAL sync, HTTP login proof lookups) behind it. There is no separate pool for derivations and the limit is not configurable.

## CPU

Argon2id derivation on the server happens at user creation; its cost depends on
`kdf_defaults` and hardware. Admission caps submitted jobs, not the blocking
pool: above `argon2_concurrent_max: 256` the admitted backlog (`2 × capacity`)
exceeds the pool's 512 default threads. Login proof verification runs no
server-side KDF and takes no permit. The exported metrics measure gate load and
refusals, not successful creation throughput.

## Disk

| Path under `data_dir` | Holds |
|---|---|
| `server_meta/` | Server identity, ticket keys, audit chain anchor |
| `users/` | User directory; grows with the number of users |
| `shamir_db_meta.redb` | Database and repository metadata (a `fjall` store despite the name) |
| `shamir_db_default_main.redb` | Data of the default repository (a `fjall` store despite the name) |
| `wire_tables.mpack` | Tables per `(db, repo)` |
| audit log | One record per audited event |

Disk per row depends on the row, the indexes and the retained history; no
ratio has been measured. Load a sample of your own data and extrapolate.

The audit log is rotated at `audit.max_file_size_mb` (default 100 MB) and
rotated files older than `audit.retention_days` (default 30) are deleted; `0`
disables either. Its size is your event rate times the record size you observe.

## Index & cursor sizing (engine-level)

Measured figures, with the build they come from, are in
`docs/guide-docs/KNOWN_LIMITATIONS.md` §11: full scan, restart and index build
times up to 1,000,000 rows. In short, a full scan of 1,000,000 rows of the
bench's shape took about 0.65 s in that build.

- A cursor page that is not eligible for keyset seek (a multi-column, computed
  or unindexed `ORDER BY`, or an index changed by a concurrent write) scans the
  pinned snapshot in full, so its cost grows with the table, not with
  `page_size` (§6). A later page of an unordered cursor starts after the last
  row of the previous one.
- Index builds other than regular/hash block writers for the whole backfill (§3).
- On every table open a `ranked` full-text index reads all rows, one pass per
  such index. A functional index is not rebuilt. A vector index is restored
  from its snapshot and replays the changes made since: up to the greater of
  10,000 and 5 % of its live vectors.

### Vector index quality (HNSW recall) — #1070, 2026-08-11

60 fresh CI runs (20 × 3 OS: ubuntu/windows/macos) against both
statistical recall tests replaced outdated/incorrect doc claims:

- `restart_preserves_recall_at_10_against_brute_force` (**3K** vectors —
  docs previously and incorrectly said 10K): min 0.968 (ubuntu) / 0.970
  (windows) / 0.978 (macos), mean 0.983–0.987 across all three. Recall
  floor recalibrated to **0.90** (had been lowered to 0.60 chasing two
  historical single-run CI outliers that did not reproduce even once
  across the fresh 60-run sweep).
- `recall_at_10_on_1k_vectors` (single-query, so recall only lands on
  multiples of 0.1): every one of 60 runs landed at exactly 0.80 or 0.90
  across all 3 platforms, never lower. Floor raised to **0.75**. The
  docs' old "~95–99%" claim was never actually true — corrected to the
  real observed 80–90% range.

See `docs/guide-docs/guide/06-search.md` for the current, corrected
vector-index documentation and `.github/workflows/hnsw-recall-matrix.yml`
for the cross-platform matrix workflow that produced these numbers.

## Sizing

No load test backs a table of users or requests per second per machine size.
Start from your own measurement. The limits that bound memory are
configuration: `max_active_connections` (default **1000**),
`max_active_connections_per_ip` (default 100), `max_result_size_bytes` and
`argon2_concurrent_max` (each permit claims about `memory_kb × 1.05` KiB).

Sessions live in the memory of one server and are not shared between replicas,
so a load balancer in front of replicas has to pin a session to its server.

## Things that will hurt you if you ignore them

* **Argon2id working memory × concurrency.** A KDF tuning that looks
  great for security (`memory_kb: 512000`) combined with
  `argon2_concurrent_max: 64` means ~32 GB of gated KDF working memory
  alone. This estimates only the gated user-creation gate — queued
  password/task state, waiter stacks, bootstrap/rotation, follower SCRAM
  and SQL `argon2id` add memory on top. Don't assume it covers peak
  process RAM.
* **Audit log without rotation** grows without bound. It is rotated by
  default (100 MB / 30 days); leave it on.
* **Slow queries serialise on Tokio workers** (because `block_in_place`
  doesn't release the worker for synchronous DB calls — it just lets
  the runtime schedule other I/O on a *different* worker). The server
  runs one worker per CPU core, at least four; a sort or grouping of a
  large result does not yield, so as many of them as there are workers
  delay everything else. `SHAMIR_WORKER_THREADS` (1..=1024) sets the
  number; shorter queries help more.
* **`wire_tables.mpack` is single-writer.** Schema changes during heavy
  load may serialise on the registry mutex. Negligible at most rates,
  worth knowing if you create thousands of tables/sec.
* **Identity seed is plaintext** in `server_meta/`. Use disk-level
  encryption (LUKS / EBS encryption) to mitigate; HSM-grade isolation
  is a P2 item.

## Where to look

* `process_resident_memory_bytes` (Prometheus) — running RAM usage
* `process_cpu_seconds_total` rate — CPU load
* `process_io_*_bytes_total` rate — disk I/O
* `process_threads`, `process_open_fds` — watch their trend under load
