בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Этаж 9 — Offline seed recovery (R2-lite)

A follower stopped with `resync_required` (or a brand-new follower that
cannot start from version 0 against a gapped leader) is recovered by
**offline seeding** when its cursor intersects a residual certified gap or
another unrecoverable source divergence: export the leader's logical state
from a STOPPED server, install it into a NEW follower data directory, and
Resume from the seed version + 1. Cold open first reconciles derivable
journal events from surviving WAL; an unclean shutdown alone no longer
implies a gap or a seed. This remains the supported operator-driven recovery
path for residual gaps. A seed is a point-in-time artifact; the export also
leaves a time-limited **journal hold** on the source (§3.2) so that retention
does not take away the history a replica loading that artifact still has to
pull. It is "R2-lite": an offline, whole-repository
logical seed — NOT an online snapshot, NOT automatic reseeding,
NOT promotion/failover, and NOT full-server disaster recovery.

While a subscription is in `resync_required` quarantine, ordinary reads of
the covered repository are also refused (PR8b): client reads
(get/query/scan, incl. temporal AsOf/History) and local changefeed/journal
pulls fail with the wire code `resync_required` (non-retryable), so stale
state is never served. Status/`ReplicationStatus`/`ListSubscriptions`
(state + `status_message`) and DESCRIBE stay readable. There is no
automatic reseed. The quarantine is carried by a durable marker on the
subscription row (`quarantined`, plus the `resync_from_receipt` baseline
recording which `seed_receipt` the quarantine began from), so it survives
Pause/SetProfile: Pause and SetProfile of a quarantined subscription are
REFUSED with the same typed `resync_required` error, as is a plain
`Resume`. The recovery procedure is:

1. See the quarantine via status/list (reads and local pulls of the covered
   repos are refused; Pause/SetProfile/Resume are refused too).
2. Optionally retire the old subscription with an explicit confirmation:
   `DROP SUBSCRIPTION` of a quarantined subscription is refused by default
   with `replication_destination_quarantined`; passing the confirmation
   (wire field `confirm_quarantine`, `false` unless set — Rust builder
   `.confirm_quarantine()`, TypeScript/Node `{ confirmQuarantine: true }`,
   shell `--confirm-quarantine`) allows the drop. The confirmed drop removes
   only THIS subscription's binding:
   * If another subscription still binds the repository, nothing is detached
     and no receipt is released — the remaining binding keeps ownership, and
     ordinary writes of the repository stay blocked while an unresolved
     reservation from an interrupted apply exists.
   * If no other binding remains, the confirmed drop finishes the
     outstanding receipt FIRST (so every applied version and a verified
     journal suffix survive; allocations proven never written are settled as
     aborted), then retires the seed provenance: the repository becomes an
     ordinary one. Its data stays on disk and reads as ordinary data, but
     nothing proves it current — dropping is not a repair; verify against
     the source.
   A failed drop keeps the row or not depending on WHERE it failed: a
   refusal by the engine BEFORE the catalogue delete (ambiguous follower
   state, unexplained journal hole) keeps the row — fix the reported
   condition (retry with reopen when the message calls for it), verify the
   subscription status with `ListSubscriptions`/`ReplicationStatus`, and
   retry the confirmed drop. A failure of the post-delete flush/claim-refresh
   leaves the row possibly ALREADY absent: verify the status the same way,
   and retry the confirmed drop either way (the confirmed form is idempotent
   over the absent row).
3. Install the replacement seed with the real installer
   (`replication-seed-export` / `-install`; the export refuses a repository
   without a single committed write) — the NEW SEED TARGET is still a NEW
   follower data directory, whether or not the old subscription was dropped:
   the installer refuses an existing ordinary destination
   repository/database (`check_seed_target` in `seed/catalogue.rs` rejects an
   "existing ordinary or conflicting repository" and an "existing ordinary
   destination database"), so recovery means recreating/rebinding the follower
   there. The installer creates a FRESH paused subscription bound to the NEW
   `seed_receipt` (no marker) on that new directory.
4. `Resume` the fresh subscription — it succeeds, and the first read
   succeeds.

Read this together with:

* [`../architecture/SEED_FORMAT.md`](../architecture/SEED_FORMAT.md) — the
  artifact format specification.
* [`08-interconnect.md`](./08-interconnect.md) — replication semantics,
  gap certification, `resync_required`.
* [`../KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) — the gap and
  durability caveats summarized below.

## 1. When to use it

Use this runbook when ALL of these hold:

* A follower subscription is `resync_required` because its next required
  version intersects a residual certified recovery gap, or you are
  bootstrapping a new follower against a source with such a gap. Cold open
  rebuilds derivable v3 events from surviving WAL before serving; it does
  not turn every unclean restart into a gap. A follower's own cold start
  certifies through the journal horizon stored in its bookmark record (PR6c),
  leaving only the in-flight batch uncertain. A seed is needed only when the
  residual gap reaches the follower's cursor (or another unrecoverable
  divergence requires replacing the follower's state).
* You can STOP the leader for the export window (minutes for typical
  repository sizes). Export refuses to run against a live server.
* The repository is a normal user `(db, repo)`. System repositories are
  refused.

**What it does NOT recover:** writes already lost from the leader's own
recoverable state (the seed is taken from what the leader has AFTER crash
recovery — nothing resurreces a lost tail); DDL made after the export
(schema is not replicated — see §8); secondary indexes (excluded, see
§8); anything outside the single exported repository.

## 2. Preconditions

* Unix. The seed export/install path requires directory fsync and refuses
  to run on other platforms ("durable seed installation requires Unix").
* The leader server process is STOPPED and will not auto-restart during
  the export. The export takes an exclusive maintenance lock over the
  data directory; a running server (or another offline tool) holds it and
  the export refuses.
* The trusted manifest digest channel: SHA-256 inside the artifact proves
  integrity, not provenance. Receive the digest out-of-band (e.g. from
  the export operator over a trusted channel) and pass it with
  `--manifest-digest` on every later command.
* Enough disk for the artifact (roughly the live logical size of the
  repository) and for the new follower data directory.
* The artifact is SENSITIVE DATA: it contains every live record of the
  repository. Store it with the same protections as a backup of the data
  itself, and delete it when the recovery is done.

## 3. Step-by-step

Placeholders: `<config>` is the server `.ktav` config whose `data_dir`
points at the relevant data directory; `app` / `main` are the source
database and repository names (they must be identical on the follower in
this release); `DIGEST` is the trusted manifest SHA-256; `ENDPOINT` is
the leader address the follower will pull from, e.g. `tcp://10.0.0.5:7331`.

```sh
# 1. STOP the leader server (systemctl stop / service stop). Verify it is
#    down; the export takes the maintenance lock and refuses otherwise.

# 2. Export the repository into a new artifact directory. --hold-hours (default
#    72, at most 720, 0 = none) must cover transfer, install and Resume (§3.2).
shamir-server --config <leader-config> replication-seed-export \
    --db app --repo main --out /secure/seed-app-main --hold-hours 72
# expected stdout:
#   manifest sha256: <64 hex chars>       <- this is DIGEST
#   journal hold: 72 h
# The leader can be started again as soon as the export has finished.

# 3. (Optional but recommended) Verify without opening any repository —
#    safe to run anywhere, including on the follower host.
shamir-server --config <follower-config> replication-seed-verify \
    /secure/seed-app-main --manifest-digest DIGEST
# expected stdout:
#   manifest sha256: <DIGEST>             <- must match DIGEST exactly

# 4. Install into a NEW, previously nonexistent follower data directory.
#    This creates the repository image, the paused receipt-bound
#    subscription `app-main`, the profile `seedprof`, and the durable
#    upstream bookmark at the seed version V. It never activates
#    replication.
shamir-server --config <follower-config> replication-seed-install \
    --db app --repo main \
    --artifact /secure/seed-app-main --manifest-digest DIGEST \
    --subscription app-main --upstream ENDPOINT \
    --publication pub --profile seedprof
# expected stdout:
#   installed manifest sha256: <DIGEST>

# 5. Start the follower server. The subscription stays PAUSED; no pull
#    loop runs. Check status (see §5): installation_state must be
#    `complete` and subscription_state `paused`.

# 6. Resume — an explicit, VALIDATED operator action (root `Manage`):
#    before activating, the server contacts the upstream, validates the
#    repository lineage, history epoch, schema digest, publication scope,
#    and confirms no new source gap sits above the bookmark. Only then
#    does the loop start, pulling from V+1.
```

Resume is the shell command `replication subscription-resume app-main` (an
admin operation with root `Manage`; OQL has no statement for it), the same
way ordinary subscriptions are managed (see `08-interconnect.md`).

### 3.1 The identity fence is universal (S5c-X PR7)

The identity fence is NOT limited to seeded subscriptions. Every
subscription — seeded or ordinary — records the leader's
`(source_lineage_id, source_history_epoch)` at its first successful
Hello (or Pull if Hello failed) in the SAME durable `__tx__` bookmark
value (one atomic `set` + `flush`). Every advance preserves the pinned
identity; this is not a separate record carrying a stale cursor. Every
later Hello and Pull is compared with that record BEFORE
any event of the response is applied. A different lineage or epoch stops
the loop terminally: nothing from that response is applied, the
subscription shows `seed_wrong_identity` / `seed_wrong_history_epoch` with
structured `recorded_identity` and `observed_identity` fields in
per-repository `ReplicationStatus`, and the
loop is not restarted automatically. Subscriptions created before this
change adopt the first observed identity exactly once (one WARN line in
the follower log) and then fence like any other. Leaders on `in_memory`
and `hybrid` engines keep `__tx__` in RAM only, so every process start
mints a NEW lineage: a restarted ephemeral leader stops its followers by
design, while durable (`fjall`) leaders keep their identity across
restarts. Seeded subscriptions keep their stricter SEED-4 checks; the
identity and receipt schema checks form one decision, with one typed error.
Identity mismatches increment `shamir_repl_identity_mismatch_total` for
seeded and ordinary subscriptions. Missing identity fails closed even on
first contact (`seed_missing_identity`). There is no production disable
switch. Fresh ordinary bookmarks use the same one-WARN adoption rule.

### 3.2 Journal holds: what the source keeps, and for how long

The only thing that takes catch-up history away from a replica is a recovery
gap certified by WAL retention (`on_wal_retention_exceeded = declare_gap`,
when the sealed WAL exceeds `wal_retention_max_bytes`); journal rows themselves
are never purged. A durable **journal hold** in the source repository names the
first version still needed. While one is in force, retention certifies no gap
at or above that version and does not refuse writes on account of it. The WAL
is still truncated as soon as the journal checkpoint covers it, so a hold costs
no disk in normal operation. Only while that checkpoint fails can the WAL grow
past `wal_retention_max_bytes`; the source then logs
`WAL of repository ... stays above wal_retention_max_bytes`.

**The export's hold** is named by the manifest digest.

* Taken before the rows are copied, at version `V + 1`; a failed export cancels
  it, and an unfinished one left by a killed export is cancelled by the next
  export. The lifetime starts again when the artifact is complete.
* It stays for followers the source has not seen yet, until its expiry
  (`--hold-hours`). No pull extends or releases it, so one follower catching up
  takes nothing away from another follower of the same artifact.

**Each follower has its own hold**, created by its first pull:

* A seeded follower that is still at the artifact's position takes one from the
  export's hold, with the export's lifetime.
* A follower that starts from version 0 without a seed takes one with its first
  pull, with a lifetime of 72 h.
* A pull that names no follower (the shell's `replication pull`, an ad-hoc
  consumer) takes no hold, seeded or not.
* It belongs to the account that authenticated the pulling session, together
  with the follower id the replica names (the identity of the repository it
  replicates into). Another account can neither release nor extend it.
  Replicas that share one replicator account can name each other's ids; give
  each replica its own account where that matters. A follower names itself with
  the pull capability `follower:<id>@<node_id>` and its seed with
  `seed_hold:<manifest digest>`.
* It is **extended only when the follower's position advances**. A follower
  that keeps pulling without advancing loses it after one lifetime.
* It is **released** when the follower pulls from above the source's settled
  head, that is, it has caught up. A hold covers a first load: a follower that
  falls behind later takes no new one.
* A hold that expired, was given up or was cancelled is **not taken again**
  while the follower keeps pulling.

**Byte limit.** A hold may keep at most four times
`wal_retention_max_bytes` of sealed WAL (the segments from its version on).
Past that the source gives the hold up, logs `journal hold <id> given up` and
counts it in `shamir_journal_holds_given_up_total`. Retention then certifies a
gap as usual and the follower gets the answer it gets for any gap
(`resync_required`; `seed_horizon_above_bookmark` on Resume). Raise the limit
by raising `wal_retention_max_bytes`.

**Number of holds.** A repository keeps at most 64 export holds and, counted
separately, 64 follower holds, at most 8 of them for one account. Follower
holds never count against an export; an export fails only at its own bound. A
follower past either of its bounds pulls without a hold (the source logs
`journal hold <id> refused`); cancel one to make room. Replicas that load at
the same time through one replicator account share its 8, and so does a
replica that loses its identity on every restart (an in-memory one): give
replicas their own accounts where that matters.

Every expiry is logged. The export and install are offline, so nothing renews
the export's hold before Resume: if it expires and retention certifies a gap
above the bookmark, Resume refuses with `seed_horizon_above_bookmark`.

**Listing and cancelling.** On a running source a superuser lists and cancels
holds with `list_journal_holds` / `cancel_journal_hold` (Rust and TypeScript
`listJournalHolds` / `cancelJournalHold`, the Node client, and the shell):

```sh
# in the admin shell, on the profile's database
holds list main
holds cancel main <ID> --yes
```

With the source stopped:

```sh
shamir-server --config <leader-config> replication-seed-holds --db app --repo main
# hold <DIGEST>: export, from version V+1, expires in N s
# hold f:<account>:<follower>: follower "node-1" of "replicator", from version W, expires in N s
# journal holds: 2
shamir-server --config <leader-config> replication-seed-holds --db app --repo main \
    --release <ID>
```

Both ways of cancelling write `cancel_journal_hold` to the server's audit log.
A subscription cannot cancel a hold: a reactive delivery batch carrying
`cancel_journal_hold` is refused.
Cancelling the export's hold does not cancel holds followers already have.

A hold does not protect against a gap certified by crash recovery (history the
source itself lost), nor against a restored or recreated source: those change
the identity or the certified gap and require a new export. Under
`refuse_writes` no gap is ever certified, so a hold changes nothing there.

## 4. Failure boundaries during install

Durability order (SEED-3): data + schema + interner + counters + local
floor → upstream bookmark → `Complete` receipt → registry publication →
paused subscription. An interruption at any point leaves the destination
UNUSABLE-but-HARMLESS: the image is never registered or served, and a
retry of the SAME artifact (same digest, same identity) into the same data
directory continues where the install stopped. Every row already there is read
back and compared with the artifact; a different or unreadable one is written
again, and an image holding rows the artifact does not name is set aside for a
clean attempt. A DIFFERENT artifact (the source was exported again) never
continues an earlier attempt: it starts clean and leaves the old
`*-attempt-*` directory for the operator to delete.

| Failure after… | On disk | Operator action |
|---|---|---|
| artifact verification | nothing created | fix digest/artifact, rerun install |
| data/schema/bindings/counter import (partial) | staging attempt only (`*-attempt-*`), nothing published, bookmark 0 | rerun the SAME install command; it continues that attempt, verifying the rows already loaded |
| image durable, bookmark NOT yet durable | staging image complete but unbookmarked | rerun the SAME install command |
| bookmark durable, `Complete` NOT written | image looks usable but is refused (`seed_incomplete_install`) | rerun the SAME install command |
| `Complete` written, repo NOT published | receipt on disk, repository absent | rerun: exact retry verifies the receipt and finishes publication without replay |
| published, subscription NOT created | repository served, subscription absent | rerun: exact retry creates the paused subscription only |
| everything (install succeeded) | complete + paused | move on to Resume |

Rerunning after a refusal is always safe: every conflict (different
artifact, existing ordinary repository, wrong names/scope) is refused
with a typed code and NO state change.

## 5. Status and refusal codes

Per-repository status (`ReplicationStatus`; `ListSubscriptions` lists
catalogue rows) reports, for seeded
repositories: `installation_state`, `artifact_digest`, `source_db`,
`source_repo`, `source_lineage_id`, `source_history_epoch`,
`seed_source_version`, `upstream_bookmark`, `next_pull_version`,
`local_baseline_version`, `local_consistent_version`, `schema_digest`,
`certified_gap_first`, `certified_gap_through`, `subscription_state`,
`last_terminal_reason`. Every repository also exposes `recorded_identity`
and `observed_identity`: objects with `lineage_id` (16-byte array) and
`history_epoch`, or null before contact.

Note the two version domains: `upstream_bookmark`/`next_pull_version`/
`seed_source_version` count LEADER versions; `local_baseline_version`/
`local_consistent_version` count FOLLOWER-local versions (the seed lands
at local baseline 1; the first applied upstream event becomes local 2).
They are deliberately never compared.

Refusal codes (they appear in admin errors, terminal
`last_terminal_reason`, and the install CLI's non-zero exit output):

| Code | Meaning | Operator action |
|---|---|---|
| `seed_incomplete_install` | the destination image has no durable Complete receipt | rerun the exact install command (§4) |
| `seed_ordinary_repository` | destination is an existing ordinary (non-seed) repository | seed only into a NEW empty data directory |
| `seed_wrong_scope` | subscription/profile scope does not match the receipt, or the publication covers a different scope, or `set_profile` was sent for a seeded subscription | drop the publication or the profile and create it again under the same name, so that it covers exactly the receipt's `(db, repo)`; a seeded subscription keeps its profile, and a profile with other Pull destinations stops it at the next restart ([guide 08](./08-interconnect.md)) |
| `seed_wrong_publication` | the upstream does not advertise the subscribed publication | create/restore the publication on the leader |
| `seed_missing_identity` | the upstream did not advertise lineage/epoch (older peer or repo missing) | upgrade/repair the leader; do NOT bypass |
| `seed_wrong_identity` | the leader repository was RECREATED or regenerated (new lineage) — checked on EVERY subscription, seeded or not (§3.1) | the old replication relationship is dead: re-export and reseed into a new repository |
| `seed_wrong_history_epoch` | leader history was restored/rewound (epoch advanced) — checked on EVERY subscription, seeded or not (§3.1) | same as above: reseed |
| `seed_wrong_schema` | leader schema diverged after the export (DDL is not replicated) | re-export and reseed (§8) |
| `seed_horizon_above_bookmark` | a certified gap lies above the follower bookmark: a crash/recovery pass on the source, or retention after the journal hold expired, was given up or was cancelled (§3.2) | repeat this runbook: export again, seed into ANOTHER new repository |
| `seed_source_regression` | leader settled version regressed below the seed position | leader inconsistency — investigate before trusting it |
| `seed_bookmark_overflow` | bookmark+1 would overflow u64 | practically unreachable; file a bug |
| `seed_competing_owner` | another subscription already owns a pull stream for this repository | keep exactly one pull subscription per repository |
| `seed_upstream_unavailable` | upstream unreachable during Resume validation | check network/leader, retry Resume |
| `seed_storage_failure` | this server could not read or write its own data (over the network: `internal_error`) | read the server log for the cause, repair the storage, retry |
| `reopen_required` | the follower repository needs a cold-reopen certification pass first | restart the follower server, then Resume again |

## 6. Process crash vs power loss — honesty

The CI certification (`crates/server/shamir-server/tests/seed_recovery_e2e/`)
kills the leader PROCESS (SIGKILL) and proves the scenarios covered there:
crash-recovery behavior, `resync_required` without payload applied when a
certified gap is encountered, and export→install→Resume→convergence for the
seed path. This is process-crash coverage only. Data still in the OS page
cache at process death survives a process kill but not necessarily a machine
power cut; these tests do not — and cannot — prove power-loss guarantees.
Cold reconciliation must persist repaired journal state and the recovery
floor before J, and J before serving; that ordering is a recovery protocol,
not a power-loss guarantee beyond the configured storage durability.

## 7. Permissions

* Export / verify / install authorization is OS filesystem authority:
  whoever can read the data directory and the artifact can do this. There
  is no fabricated "replicator login" for offline tools.
* Online `Resume` requires root `Manage`; status reading requires root
  `List`; the replication transport still requires a session of an account with
  the `replicator` flag (or a superuser) plus per-repository read access on the
  leader.
* The artifact and the follower data directory are sensitive: protect
  them like the production data they contain.

## 8. Limitations (exactly what R2-lite is)

* **No DDL replication.** Schema is captured once in the artifact; if the
  leader schema changes afterwards, Resume refuses with
  `seed_wrong_schema`. Keep DDL frozen for the replication relationship,
  or reseed.
* **No secondary indexes on the follower.** Index definitions are
  exported as explicitly-excluded metadata; the follower runs with
  indexes disabled. A follower without a seed cannot take a table with a
  `unique` or foreign-key rule either: both need an index, and indexes
  under a subscription are refused (see [guide 08](./08-interconnect.md)).
* **Whole-repository scope only.** One artifact = one `(db, repo)`; the
  subscription is a single whole-repository pull.
* **A replaced table stops the follower.** A format 2 artifact names the source
  incarnation of every table, so a table the leader drops and creates again after
  the export is refused (`table_replaced`, see
  [guide 08](./08-interconnect.md)), also before the first pull. A format 1
  artifact does not name them: such a follower takes them from the leader's first
  Hello, and a table replaced between the export and that contact goes unnoticed;
  its subscription's `status_message` names the tables taken on trust, after a
  restart too, until the table is re-created or the replica is seeded anew.
  Reseed from a format 2 artifact where that matters. An installer refuses a
  format newer than it reads and says so.
* **Unix-only publication.** Install requires directory fsync and refuses
  off-Unix.
* **Not** an online snapshot, **not** automatic reseeding, **not**
  leader promotion, **not** multi-master, **not** full-server disaster
  recovery (no credentials, audit, TLS material, or system stores are
  seeded).
* **Writes lost by the leader are not recovered** — the seed is the
  leader's post-recovery logical state at a settled version V, and V is
  required to cover the certified gap horizon.
