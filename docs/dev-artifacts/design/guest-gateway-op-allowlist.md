# Guest gateway op allowlist — investigation and proposal (task #2384, lane gwal)

בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

Status: READ-ONLY lane deliverable. No code is changed by this lane; this document is the
deliverable. Every claim below is a SOURCE read on the integration head of
`numeric-fk-int-2210` (worktree `numeric-fkgwal-2210`, 2026-12-20). Nothing was built,
run or tested — compilation and tests run on GitHub CI, and this lane additionally bans
`cargo` entirely. Claims are marked **OBSERVED** (read at the cited lines in this
session) or **INFERRED** (mechanism derived from verified pieces; the inference steps are
named). Sibling lanes: `hostad` (edits the same gateway area), `shpar` (author of the
finding verified here and owner of the ledger in
`crates/wasm/shamir-lang/tests/ledger/`).

## 1. Questions this document answers

1. Verify or refute, with exact file:line, the lane-shpar finding about the guest
   `db_execute` gateway; follow `execute_as` → `authorize_batch` for EVERY `BatchOp`
   family (§3, §4).
2. Propose the fix — an explicit guest-gateway op ALLOWLIST versus extending
   `authorize_batch` — and recommend one with reasons (§6).
3. Test plan: an exhaustive-match classification over all 93 `BatchOp` variants,
   reusing the shamir-lang ledger as data (§7).
4. Severity assessment for the owner, in plain language (§8).

## 2. The guest `db_execute` path, verified end to end

Production file:
`crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_gateway.rs`
(`FacadeDbGateway`, created only for WASM function invocations; references below to
`db_gateway.rs` are this file unless prefixed otherwise).

### 2.1 Who the guest runs as

- OBSERVED `db_gateway.rs:91-98`: the gateway holds `actor: Actor`, documented as
  "Effective actor of the invoking function (caller, or function owner under setuid)".
  The gateway "runs the function's DB access AS this actor so per-table ACLs apply —
  NOT as System".
- OBSERVED `db_execute.rs:40-46` (`ShamirDb::execute`,
  `crates/engine/shamir-db/src/shamir_db/execute/repo_admin/db_execute.rs`) delegates to
  `execute_as(Actor::System, …)` — the embedded convenience. The gateway never calls
  `execute`; it calls `execute_as(self.actor.clone(), …)` (`db_gateway.rs:527-531`), so
  the guest path always carries a session-derived effective actor in production.
- OBSERVED `authorize.rs:55-61`
  (`crates/engine/shamir-db/src/shamir_db/shamir_db/access/authorize.rs`): BOTH
  `Actor::System` and `Actor::Admin(_)` short-circuit every ACL check — "Admin differs
  from System only in ownership attribution, not in gate semantics". A superuser
  session's actor is `Actor::Admin(principal64)` (doc at
  `admin_access.rs:145-149`, task #555), so a function invoked by, or setuid to, a
  superuser bypasses all per-resource checks on the guest path exactly as it would on
  the wire.

### 2.2 What `execute` accepts

- OBSERVED `db_gateway.rs:484-490`: the raw guest bytes are `wire_decode`d into a
  `BatchRequest`. Any `BatchOp` the numeric codec can decode is accepted here; the
  language surface plays no role at this boundary.
- OBSERVED `db_gateway.rs:491-497`: a `BatchTreeVisitor::new(&req.queries).any(...)`
  walk refuses **only** `BatchOp::Call`, with a fixed message.
  - OBSERVED `tree_visitor.rs:41-91`
    (`crates/query/shamir-query-types/src/ops/batch/plan/tree_visitor.rs`): the visitor
    descends into nested `Batch`/`ForEach` bodies (`body_queries` at :49-55, descent in
    `Iterator::next` at :76-91), so the Call refusal also covers calls nested at any
    depth.
- OBSERVED `db_gateway.rs:499-517`: a second visitor walk collects the repo route of
  `Read`, `Insert`, `Update`, `Set`, `Delete` only; the match's `_ => continue` sits at
  **:512**. Every other op contributes NO repo — and remains in `req.queries`.
- OBSERVED `db_gateway.rs:518-526`: for each collected repo the gateway mints a
  `ScopeTable` (repo + live dictionary incarnation, `scope_for` at :196-211, under
  write-domain admission) and **replaces** `req.scopes` wholesale (:526). A guest cannot
  forge scope entries; the FK1 §B.6 comment (:499-503) records that the engine refuses
  writes whose repo route is absent from the scope table (`unknown_repo_scope`).
- OBSERVED `db_gateway.rs:527-531`: the whole batch — including every op skipped at
  :512 — is submitted to `self.shamir.execute_as(self.actor.clone(), &self.db_name,
  &req)`.

### 2.3 What `execute_as` checks (the type-level authorization seam)

- OBSERVED `db_execute.rs:60-68`
  (`crates/engine/shamir-db/src/shamir_db/execute/repo_admin/db_execute.rs`):
  `execute_as` delegates to `execute_with_policy(..., ExecPolicy::EMBEDDED)` and onward
  to `execute_with_admin_options` (:135-146), whose first act is
  `self.authorize_batch(request, actor, db_name)` (:142-144). (The interactive-tx path
  has the identical call at `db_tx.rs:328`.)
- OBSERVED `batch_gate.rs:98-109`
  (`…/shamir_db/shamir_db/access/batch_gate.rs`): `authorize_batch` mints the engine's
  `Authorized` token through `Authorized::authorize(request, actor, db_name, &gate)`.
- OBSERVED `authorized.rs:155-243`
  (`crates/engine/shamir-engine/src/query/batch/control/authorized.rs`), `authorize`
  performs exactly three kinds of checks:
  1. **DB visibility** (:161-163): `Action::Read` on `ResourcePath::database(db_name)`.
  2. **DML table pairs** (:165-199): every `(Action, ResourcePath)` collected by
     `RequestMetadata::collect` — including nested `Batch`/`ForEach` bodies at any
     depth (:129-133). The pairs come from `BatchOp::required_access`
     (`batch_op_classify.rs:35-144`), which returns `Some` for **exactly the five data
     ops** (`Read → Action::Read`, `Insert → Action::Create`, `Set|Update →
     Action::Write`, `Delete → Action::Delete`; :38-41) and `None` for **all 83 admin
     leaves, Call, Batch, ForEach, Subscribe, Unsubscribe** (:46-133). `Insert` with
     `on_conflict` additionally requires `Read` on the target table
     (`additional_required_access`, `batch_op_classify.rs:158-175`).
  3. **Subscribe sources** (:208-232): `Action::Read` on each source table.
  The doc contract at `batch_op_classify.rs:10-13` states the design: `None` means the
  op is "authorized separately in `execute_admin`".

### 2.4 How the batch then executes

- OBSERVED `db_execute.rs:178-193`: the executor resolves the database and builds
  `ShamirAdminExecutor { shamir, db_name, actor: auth.actor().clone(), … }` (:188-193) —
  the SAME principal `authorize_batch` checked. Admin handlers therefore check the
  guest's effective actor, not System.
- OBSERVED `runner.rs:197-335`
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/runner.rs`), the
  per-entry dispatch:
  - `Batch`/`ForEach` containers recurse (:198-210); their nested leaves are dispatched
    and classified individually.
  - `entry.op.is_admin()` routes the entry to `executor.execute_admin(&entry.op)`
    (:213-227). `is_admin()` recurses into nested bodies
    (`batch_op_classify.rs:193-199`), and `is_admin_leaf()` (:201-288) lists exactly the
    83 admin variants.
  - `Call` inside a transactional batch is refused (`call_in_tx_not_supported`,
    :240-247); otherwise the `FunctionInvoker` runs it (:248-259) — unreachable from
    guests because the gateway already refused every Call.
  - `Subscribe` resolves and validates its sources, then is **refused** with
    `unsupported_operation` ("subscription grant must be produced by the activation
    handler", :266-321; refusal at :316-320).
  - `Unsubscribe` returns an inert typed grant (:324-328); real deactivation is
    server-side.
- OBSERVED `admin_dispatch.rs:52-209`
  (`crates/engine/shamir-db/src/shamir_db/execute/core/admin_dispatch.rs`):
  `execute_admin` matches every admin family to a handler; the fallthrough
  `_ => Err("Not an admin operation")` sits at **:208**. Twelve wire-only variants have
  NO arm and land there (§4).

## 3. Verification of the lane-shpar finding

| # | Claim (shpar) | Verdict | Evidence |
|---|---|---|---|
| 1 | `execute` refuses only `BatchOp::Call` | **CONFIRMED** | `db_gateway.rs:491-497` |
| 2 | Ops without a repo route are skipped (`_ => continue`) at ~:512 | **CONFIRMED** | `db_gateway.rs:512` (skipped from ROUTE collection only; the ops stay in the batch and are executed) |
| 3 | The whole batch is passed to `execute_as(actor)` at ~:527-529 | **CONFIRMED** | `db_gateway.rs:527-531` |
| 4 | ~85 admin/DDL/replication variants are accepted from guest code although the language cannot build them (a hand-encoding WASM guest could) | **CONFIRMED with exact numbers** | Gateway accepts 92 of 93 variants (all but `Call`, :491-497). Of those: 5 data ops are scope-bound and ACL-checked (§4 row 1); 2 containers recurse; Subscribe is refused at execution and Unsubscribe is inert (runner.rs:316-328); **71 admin leaves execute under their handler's own `authorize_access` under the guest's actor** (§4); **3 backup ops execute with NO authorization at all** (§4); **9 wire-only ops are refused at execution by the dispatch fallthrough** `admin_dispatch.rs:208` — fail-closed, but by accident of missing dispatch, not by policy. The codec accepts any decodable `BatchOp` from raw guest bytes (`db_gateway.rs:484-490`). |
| 5 | For 9 variants (backup ×3, export ×3, activity, shape-stats ×2) the enum docs place authorization in the server wire handler, so on the guest path those rights may not be checked at all | **CONFIRMED FOR THE BACKUP TRIO; CORRECTED FOR THE OTHER SIX** | Enum docs OBSERVED at `batch_op.rs:200-206` (backup: "authorization is enforced inside `shamir-server`'s admin handler"), :209-216 (export: "The wire handler requires a SCRAM superuser"), :224-237 (shape stats: "authorization … enforced in the server handler"); `ListActivity`'s doc (:207-208) carries no authorization sentence — theActivityView gate is documented at `handlers/admin.rs:610-616`. `required_access` returns `None` for all of them (`batch_op_classify.rs:121-133`; the cited :122-133 range is the tail of that arm). **Actual guest-path behavior:** the backup trio IS dispatched inside `shamir-db` and executes (`admin_dispatch.rs:175-181`, handler :420-449) — `handle_online_backup`'s own comment states "NOT database-scoped — no per-database authorization here; the superuser gate is the server handler bridge" (:423-425). The export trio, `ListActivity`, the shape-stats pair — plus the cancel trio (`CancelRequest`/`CancelTx`/`CancelCursorAdmin`, docs at `batch_op.rs:217-223` do NOT name a server gate) — have NO `execute_admin` arm anywhere in `shamir-db` or `shamir-engine` (grep over both crates: zero handling sites) and therefore hit the `_ => Err("Not an admin operation")` fallthrough (`admin_dispatch.rs:208`). They fail closed, with a misleading diagnostic — not an authorization decision. |

Net correction to the finding's last sentence: "those rights may not be checked at all"
is TRUE today only for `StartBackup`/`BackupStatus`/`CancelBackup`. The other six of the
nine named variants (and the cancel trio) are refused on the guest path — by missing
dispatch, not by a policy the gateway states.

## 4. Per-family table: all 93 `BatchOp` variants

Counts are OBSERVED against the enum (`batch_op.rs:49-238`) and the exhaustive index
`crates/wasm/shamir-lang/tests/ledger/variant_index.rs:15-110` (`VARIANT_COUNT = 93`,
:12). "Guest verdict" = what happens on `FacadeDbGateway::execute` → `execute_as`.

| Family (variants) | n | Guest verdict | Authorization on the guest path |
|---|---|---|---|
| Data DML — `Read`, `Insert`, `Update`, `Set`, `Delete` | 5 | scope-bound (`db_gateway.rs:505-517`), executed | `authorize_batch` checks `(Action, table path)` per op + `Read` for `on_conflict` inserts (`authorized.rs:165-199`, `batch_op_classify.rs:38-41,158-175`) |
| `Call` | 1 | **REFUSED by the gateway** | none needed (`db_gateway.rs:491-497`) |
| Containers — `Batch`, `ForEach` | 2 | accepted, recursed (`runner.rs:198-210`) | nested leaves classified individually; nested `Call` caught by the same visitor descent (`tree_visitor.rs:76-91`) |
| `Subscribe` | 1 | accepted, **refused at execution** (`unsupported_operation`) | source `Read` pre-checked by `authorize_batch` (`authorized.rs:208-232`); runner refusal `runner.rs:316-320` |
| `Unsubscribe` | 1 | accepted, inert grant | none (`runner.rs:324-328`) |
| Online backup — `StartBackup`, `BackupStatus`, `CancelBackup` | 3 | accepted, **EXECUTED** | **NONE.** `admin_dispatch.rs:423-449`: port dispatch with the explicit "no per-database authorization here" comment (:423-425); the injected `OnlineBackupAdminPort` takes no actor (`gateway/online_backup.rs:76-85`) |
| Wire-only ops — `StartExport`, `ExportStatus`, `CancelExport`, `ListActivity`, `ListShapeStats`, `ResetShapeStats`, `CancelRequest`, `CancelTx`, `CancelCursorAdmin` | 9 | accepted, **REFUSED at execution** ("Not an admin operation") | no `execute_admin` arm in `shamir-db`/`shamir-engine`; fallthrough `admin_dispatch.rs:208`. On the server path they are extracted and gated at the wire (`export_gate.rs:83-170` SCRAM-superuser + strict form; `tx_handlers.rs:272-294,300-333`; `handlers/admin.rs:617-627`) |
| All other admin leaves (71) — see the sub-table below | 71 | accepted, executed | handler-level `authorize_access(&actor, path, action)` **under the guest's actor** (with the `System`/`Admin` bypass of `authorize.rs:55-61`) |

### 4.1 The 71 handler-authorized admin leaves — authorization evidence per family

Evidence quality: **VERIFIED** = the handler and its ACL call were read this session;
**SITE-VERIFIED** = the `authorize_access` call site is confirmed present in the
handler's file (73 call sites inventoried by grep) but the per-handler mapping was not
individually read; **INFERRED** = derived from a verified helper's documented purpose.

| Family (count) | Required right (handler-level) | Evidence |
|---|---|---|
| DB lifecycle (3): `CreateDb`, `DropDb`, `RenameDb` | Root `Create` for `CreateDb`; `Delete` on the target database for `DropDb`; `Manage`-class for `RenameDb` | VERIFIED: `CreateDb` Root `Create` before the existence probe (`admin_db_repo.rs:38-51`); `DropDb` `Delete` on `ResourcePath::database(op.drop_db)` before the `if_exists` probe (`admin_db_repo.rs:110-123`); `RenameDb` SITE-VERIFIED (`admin_db_repo.rs:469` region; per-op mapping not individually read) |
| Repo lifecycle (3): `CreateRepo`, `DropRepo`, `RenameRepo` | `Create` on the target DATABASE for `CreateRepo`; `Manage`-class for drop/rename | VERIFIED for `CreateRepo`: `Create` on `ResourcePath::Database { db }` before the exists probe (`admin_db_repo.rs:288-302`); Drop/Rename SITE-VERIFIED (`admin_db_repo.rs:469,604` sites; per-op mapping not individually read) |
| Table + index DDL (6): `CreateTable`, `DropTable`, `RenameTable`, `CreateIndex`, `DropIndex`, `RenameIndex` | table/repo `Manage`-class | SITE-VERIFIED (`admin_table_index.rs:38,138,288,341`; `admin_index_ops.rs:38,282`) |
| Buffer config (3): `GetBufferConfig`, `SetBufferConfig`, `AlterBufferConfig` | repo-class rights | SITE-VERIFIED (`admin_buffer.rs:31,87,136`) |
| `List` (1) | per-arm: `List` on Root/database/store/table; `Manage` on Root for `Users` | VERIFIED (`admin_list.rs:29-122`) |
| Engine migration (4): `StartMigration`, `CommitMigration`, `RollbackMigration`, `MigrationStatus` | experimental gate first, table `Manage` | VERIFIED for `StartMigration` (`admin_migration.rs:41-76`); SITE-VERIFIED for the others (`admin_migration.rs:285,592,695`) |
| Auth (4): `CreateUser`, `DropUser`, `GrantRole`, `RevokeRole` | `Manage` on Root, or db-owner `Manage` for scoped users; Root `Manage` for roles | VERIFIED: Grant/Revoke Root `Manage` (`admin_users_roles.rs:129-133,177-181`); the db-owner OR-path VERIFIED in `authorize_user_lifecycle` (`admin_dispatch.rs:462-507`), applied to Create/DropUser INFERRED from its doc (:462-463) |
| Access-control (9): `Chmod`, `Chown`, `Chgrp`, groups ×5, `AccessTree` | `Manage` on the target path / Root; group ops accept `Manage(Group)` OR Root; `Chown`-to-System restricted to `System`/`Admin` | VERIFIED: Chmod target `Manage` (`admin_access.rs:63-73`), Chown (:128-138) + System-owner rule (:140-155), CreateGroup Root `Manage` (:315-319), DropGroup group-or-root OR-gate (:359-370); Chgrp SITE-VERIFIED (:239); `AccessTree`/remaining arms SITE-VERIFIED (:592) |
| Function DDL (7) + folders (2) | namespace `Create` / function-path `Read`- and `Manage`-class | VERIFIED: `CreateFunction` namespace `Create` (`admin_function.rs:57-64`); `DescribeFunction` dispatches from `admin_function_wire.rs:112-161` and authorizes `Read` on `ResourcePath::Function` inside the facade (`function/facade/describe.rs:16-29`); Export/Check dispatch VERIFIED (`admin_function_wire.rs:163-293`) into the actor-carrying facade entries `function/facade/export.rs:18` and `function/facade/check.rs:22` (facade-internal authorize SITE-VERIFIED); `AlterFunction` via `function/facade/ddl/alter.rs` (not individually read); remaining sites `admin_function.rs:172,249,307,369,388` |
| Validator DDL (6) | namespace `Write` / target `Write` via `authorize_admin_binding_target_write` | VERIFIED for Bind/Unbind binding gate (`admin_dispatch.rs:260-268` → `admin_validator.rs:302-311,357-366`); SITE-VERIFIED for the rest (`admin_validator.rs:55,134,195,251,412`) |
| Declarative schema + describe (6): `SetTableSchema`, `AddSchemaRule`, `RemoveSchemaRule`, `GetTableSchema`, `DescribeTable`, `DescribeRepo` | table `Write`/`Read`-class | VERIFIED for `DescribeTable` (table `Read`, `admin_describe.rs:51-59`); SITE-VERIFIED for the rest (`admin_schema.rs:368,588,794,947`) |
| Interner (2): `InternerDump`, `InternerTouch` | repo-class rights | SITE-VERIFIED (`admin_interner.rs:60,140`) |
| Temporal (3): `PurgeHistory`, `SetRetention`, `ChangesSince` | repo/table-class rights | SITE-VERIFIED (`admin_retention.rs:39,96,180`) |
| Replication (10) | mutations Root `Manage`; reads Root `List` | VERIFIED gates (`admin_replication.rs:63-86`), applied to `CreateReplicationProfile` VERIFIED (:95); SITE-VERIFIED for the remaining nine |
| `AlterRepo` (1) | repo `Manage`-class durability patch | SITE-VERIFIED (`admin_repo_durability.rs:67,191`) |
| `ApplicationSchema` (1) | `Read` on the db for status; `Manage` for plan/apply — "no bypass" | VERIFIED doc + sites (`schema_migration.rs:65-68`, `plan.rs:41-48`, `apply.rs:16,451,753`) |

Count: 3+3+6+3+1+4+4+9+9+6+6+2+3+10+1+1 = 71 — the rows above enumerate exactly the 71
unique leaves of `is_admin_leaf` minus the backup trio and the nine wire-only ops, each
listed once (`DescribeRepo` belongs to the describe row only).

## 5. Root cause

Three facts combine:

1. The engine's per-op contract deliberately excludes admin ops from `required_access`
   ("authorized separately in `execute_admin`", `batch_op_classify.rs:10-13`) — the
   embedded model.
2. The WIRE contract adds a coarse session gate on top: any admin op from a
   non-superuser session is refused before dispatch unless it is in the 11-op exemption
   list (`handlers/admin.rs:597-629`), applied at `execute.rs:325-342` in
   `crates/server/shamir-server`. That gate lives ONLY in the server wire handler.
3. The guest path enters `execute_as` directly (`db_gateway.rs:527-531`) and therefore
   gets the embedded contract, not the wire contract. For 71 admin leaves the handler
   ACLs happen to re-establish per-resource enforcement; for the backup trio the
   handler deliberately defers to the (bypassed) server bridge; for the nine wire-only
   ops there is no handler at all, so they fail closed by accident.

Secondary effect: because the embedded model, not the wire model, governs the guest
path, embedded-model nuances become reachable from guest code for actors that hold the
corresponding rights — the db-owner user-lifecycle path (`admin_dispatch.rs:469-472`),
the group-manage-or-root OR-gate (`admin_access.rs:359-370`) — and the
`System`/`Admin` bypass (`authorize.rs:55-61`) applies to every handler check. On the
wire a non-superuser holding those same rights would be refused by the coarse gate; a
guest function of theirs succeeds. This is a CONTRACT divergence, not a level
escalation beyond the actor's own ACLs.

## 6. Fix proposal

### 6.1 Option A — explicit guest-gateway allowlist (RECOMMENDED)

In `FacadeDbGateway::execute`, replace the Call-only refusal with a full-tree
classification walk: every leaf op must belong to the guest-permitted set; anything
else is refused with a typed error that names the op.

Recommended (strict) allowlist: **`Read`, `Insert`, `Update`, `Set`, `Delete`** —
exactly the five data ops. Refuse `Batch`/`ForEach`/`Subscribe`/`Unsubscribe` too.

- This is precisely the surface the shamir language can build today (`db_get`,
  `db_query`, `db_insert`, `batch_read`, `batch_insert`, `batch_update`,
  `batch_delete`, `request`/`db_execute`/`response_*` — flat batches only; the ledger
  records that the language has no nesting or upsert builtin,
  `classification.rs:50-67`). `Set` is included although no language builtin builds it
  yet: it is a data op with identical gateway scope-binding and identical
  `authorize_batch` enforcement, so allowing it costs nothing and unblocks a future
  upsert builtin.
- Containers gain nothing on the guest path (flat batches only; nested leaves would get
  identical checks) and add a recursive classification obligation — refuse them.
- Typed refusal WITHOUT an API change. `DbGatewayError` is defined once, in
  `crates/wasm/shamir-wasm-host/src/gateway/db_gateway.rs:39-68`, and reaches
  `shamir-db` only through the re-export `pub use shamir_wasm_host as function`
  (`crates/engine/shamir-engine/src/lib.rs:12`); `shamir-db` has NO local
  `engine/function/` module. Adding an enum variant is therefore a wasm-host API
  change (lane hostad's crate) and would contradict this fix's "no cross-crate API
  change" property. The RECOMMENDED form is a coded refusal through the EXISTING
  `DbGatewayError::ExecutionSource { message, code: Some("gateway_op_disallowed"),
  source }` raised by the allowlist walk itself — the same construction `execute`
  already uses for decode errors (`db_gateway.rs:486-490`). Unlike today's `Call`
  refusal (plain `Execution(String)`, which carries no code, `db_gateway.rs:494-497`),
  `ExecutionSource` preserves the code, so the guest sees the stable
  `gateway_op_disallowed` through `InvokeFailure::Refused` (`db_gateway.rs:38-52`).
  A dedicated typed variant remains a later, hostad-owned ergonomic improvement; the
  recommendation does NOT depend on it.
- Reasons to prefer A:
  - Fail-closed by construction: a NEW `BatchOp` variant is refused until a conscious
    decision admits it — the opposite of today's `_ => continue` + handler-fallthrough
    default.
  - The allowlist is one exhaustive match in one file; no cross-crate API, DTO, ABI or
    wire change; the six-import ceiling and production dependencies are untouched.
  - It removes the embedded-vs-wire contract divergence for guests entirely: after the
    fix the guest surface is data ops only, and data ops already receive byte-for-byte
    the same `authorize_batch` enforcement as wire clients.
  - Owner decisions hold: backward compatibility may break freely; the shamir language
    surface is unchanged; no `FieldId` exposure.

### 6.2 Option B — extend `authorize_batch` to classify admin ops (NOT recommended)

Would require expressing every handler's admission as declarative
`(Action, ResourcePath)` pairs in the authorization metadata: Root-Manage gates, the
db-owner OR-path, group-manage-or-root, namespace Create/Write, experimental-feature
gates, per-arm `List` targets. That duplicates fifteen different handler admission
models in a second place (drift risk the codebase already paid for once — see the
exhaustive-match rationale at `batch_op_classify.rs:15-23`); the server's decisive
coarse gate is session-based (`SessionPermissions::is_superuser`, `execute.rs:330`) and
unavailable inside `shamir-db`; `ExecPolicy::EMBEDDED` vs network is orthogonal to
actor privilege; and the blast radius covers every embedded caller, not just guests.

### 6.3 Defense in depth (recommended follow-up; OUTSIDE this lane's write set)

1. `handle_online_backup` (`admin_dispatch.rs:420-449`) should enforce the documented
   "Superuser-only" contract (`batch_op.rs:200-206`) itself — refuse any actor the
   server bridge would refuse — so the embedded API matches its docs on EVERY path.
   This is a `shamir-db` production edit; it needs its own lane/decision.
2. The shamir-lang ledger wording should be corrected by its owner (lane shpar):
   `NotExposedGatewayAccepts` over-claims for 12 variants
   (`classification.rs:151-167,207-219`); a honest classification needs
   `NotExposedGatewayRefuses` (9) and `NotExposedGatewayExecutesUnauthorized` (3) — or,
   after the allowlist lands, a single `NotExposedGatewayRefuses` for all 88
   non-data leaves.

## 7. Test plan (task 3)

Goal: an exhaustive-match test over all 93 `BatchOp` variants so a new variant MUST be
classified, and per-variant behavior pinned.

- **Placement, entry point, size budget (layout-constrained).** `src/shamir_db/tests/gateway/`
  already holds 7 direct entries (the limit) and `src/shamir_db/tests/` also holds 7 —
  a NEW test file in either folder would violate the 7-entry layout rule. Extend the
  existing wired file `src/shamir_db/tests/gateway/db_gateway_request_tests.rs`
  instead (423 lines today; wired via `#[cfg(test)] #[path = …]` at
  `db_gateway.rs:583-585`). That file is a child module of `db_gateway.rs` which
  ALREADY constructs the real `FacadeDbGateway` directly (`seeded_facade`,
  :313-341) and drives the guest surface through `gateway.execute(&request_bytes)`
  (:391-394) — exactly the entry point the allowlist guards: the refusal lives in
  `FacadeDbGateway::execute`, BEFORE `execute_as`, so the new tests must assert on
  `execute`'s `DbGatewayError`; tests that drive `execute_as` directly (the
  `facade_gateway_acl_tests.rs` pattern) would bypass the fix under test and observe
  nothing.
- **Size consequence (derived from the ledger's own constructor list, not guessed).**
  The ledger constructor table `crates/wasm/shamir-lang/tests/ledger/variants.rs`
  spans :73 to ~:520 for the 93 variants — ~450 lines of full-fidelity constructors.
  A naive port (that table + a ~95-line exhaustive match + per-variant request and
  assert blocks) adds ~850 lines and takes the file to ~1270 — OVER the 1000-line
  limit; that shape must not be attempted here. The fitting shape: minimal
  per-variant constructors (most admin ops are single-field structs — one to three
  lines each, as `variants.rs:506-529` shows), one minimal request per variant (the
  classification walk fires immediately after decode, BEFORE any scope resolution or
  seeding, so refused variants need no fixture), grouped assertions — estimate
  ≈ +450-550 lines → ≈ 875-975 total. Implementation carries a HARD rule: measure
  the file after the constructors land; if the projection exceeds 1000 lines, STOP.
  The natural split target (a new subfolder under `tests/gateway/`) is blocked by the
  7-entry limit, so exceeding the budget means the fix lane must first consolidate
  existing gateway test files — an explicit decision for that lane, not a squeeze.
- **The exhaustive ledger (data reuse).** Define
  `fn guest_surface(op: &BatchOp) -> GuestSurface` as an exhaustive `match` with NO
  wildcard arm, `GuestSurface::Allowed` for the five data ops and
  `GuestSurface::Refused` for the other 88. Copy the arm list from
  `crates/wasm/shamir-lang/tests/ledger/variant_index.rs:15-110` — that file is itself
  pinned (unique dense indices, ledger test) and enumerates the variants in enum order;
  reuse it as DATA (shamir-db must not dev-depend on shamir-lang). A new enum variant
  then fails compilation here until classified, exactly as the repo's other exhaustive
  classifiers promise (`batch_op_classify.rs:15-23`).
- **Per-variant behavior tests.** For each variant, build the payload through the typed
  builders (the pattern of `crates/wasm/shamir-lang/tests/ledger/variants.rs:1-46` —
  builders only, never hand-assembled JSON) and drive `FacadeDbGateway::execute`
  directly, reusing `seeded_facade` for the five Allowed ops and a minimal unseeded
  one-op request for each Refused op (refusal precedes all fixture work). Assert:
  - `Allowed` → the request is accepted into `execute_as` (executes or fails on data
    semantics, never on op admission);
  - `Refused` → the coded `DbGatewayError::ExecutionSource` with code
    `gateway_op_disallowed`, whose message names the op kind (§6.1).
- **The two assertions that pin the security fix.**
  1. `StartBackup` (and its two siblings) from an `Actor::User` guest request must be
     refused with the typed op error. Today this EXECUTES (§4) — before the fix this
     test fails, which is exactly the wanted red→green pair for this task; implement it
     together with the fix so CI sees it green (the repo's red/green protocol runs in
     the PR's CI, not locally).
  2. Data-op regression: `Read`/`Insert` requests still execute end to end under a
     restricted `Actor::User` (the existing ACL fixtures at
     `facade_gateway_acl_tests.rs:43-44,113` keep guarding the visibility gate).
- **CI note.** All of the above compiles and runs in the PR's CI per the repo policy;
  nothing in this lane executes it.

## 8. Severity assessment for the owner (plain language)

**Who can exploit this.** Any authenticated SCRAM-session account that can run a WASM
function with database access — i.e. an account allowed to upload a function
(`Create` on the function namespace, `admin_function.rs:57-64`) and invoke it, or
allowed to invoke an existing Invoker-visible function. The guest does not need to
understand the scope table: the gateway discards whatever scope list the request
carried and mints its own (`db_gateway.rs:518-526`). Hand-crafting one numeric
`BatchRequest` containing a `StartBackup` op is enough.

**What they gain.**
1. **A confirmed, high-impact gap — the backup trio.** `StartBackup`, `BackupStatus`,
   `CancelBackup` from guest code execute with NO authorization check at all
   (`admin_dispatch.rs:423-425`, port dispatch :436-447). The manual `StartBackup`
   path validates `to` ONLY as absolute and not inside the data directory
   (`crates/server/shamir-server/src/boot/config/diagnostics/backup_online/schedule/destination.rs:56-95`)
   and the registry then runs `create_dir_all(&to)`
   (`crates/server/shamir-server/src/boot/config/diagnostics/backup_online/registry/core.rs:346-357`).
   There is NO operator destination root. A non-superuser guest can therefore make
   the server process CREATE a directory at any server-writable absolute path and
   write a complete node-wide backup into it, regardless of the attacker's own ACLs:
   wherever the attacker has or later gains ANY host-side read access to that path
   (a second service serving the directory, a co-tenant, host compromise), this is a
   full-database exfiltration primitive. `BackupStatus` additionally returns the
   destination and `dest_dir` paths, stage, progress and repo names
   (`excluded_repos`,
   `crates/server/shamir-server/src/boot/config/diagnostics/backup_online/admin_port.rs:80-109`)
   — node-local operational disclosure. `CancelBackup` disrupts an operator's running
   backup. On the wire the same ops require a superuser session
   (`execute.rs:330-342`; backup ops are not in the coarse-gate exemption list,
   `handlers/admin.rs:597-628`), so the guest path is strictly weaker than the
   documented contract ("Superuser-only", `batch_op.rs:200-206`).
2. **Surface widening, not level escalation — the other 71 admin leaves.** They
   execute only where the actor's own ACLs admit (handler-level `authorize_access`),
   so an attacker gains nothing their account cannot already do — but they gain it
   through an entrance the language cannot express and the wire contract would have
   gated differently (superuser coarse gate; embedded-model nuances such as the
   db-owner user-lifecycle path become guest-reachable for owners who hold that
   right, §5).
3. **What they do NOT gain.** The export trio, activity view, shape-stats and the
   operator-cancel trio are refused on the guest path today — fail-closed by accident
   of missing dispatch (`admin_dispatch.rs:208`), not by an enforced policy; their
   refusal diagnostic is misleading but the door is shut. `Call` is refused at the
   gateway. Data DML is fully ACL-checked exactly as on the wire.

**Preconditions and limits, stated honestly.** The exfiltration reading of item 1
requires the attacker to have SOME host-side read path to the chosen destination;
against an attacker with no host filesystem reach the primitive degrades to arbitrary
directory creation on the server volume, disk/CPU/IO consumption, backup disruption
and the operational disclosure of `BackupStatus` — still all without any
authorization check. Under setuid the effective actor is the function OWNER: a weak
user invoking a superuser-owned setuid function runs with full `Admin` bypass
(`authorize.rs:55-61`) — pre-existing setuid semantics, unchanged here, which also
extends the backup gap to any invoker of such a function. Effort to exploit: low
(one hand-encoded request).

**Recommended rating: high** (raised from this document's first draft, which
understated the backup primitive as "writes under the operator destination root").
A guest-reachable, unauthorized full-database copy to an attacker-chosen absolute
server path, plus backup disruption and disclosure; cheap to exploit, cheap to close
(§6.1), and the wire contract already treats it as superuser-only.

## 9. What is unverified

- Nothing was executed: all verdicts are source reads at the cited lines on this
  worktree's HEAD; CI owns runtime verification.
- Per-handler ACL mapping marked SITE-VERIFIED in §4.1: the `authorize_access` call
  sites exist in the named handler files (73 sites inventoried), but each handler→op
  mapping was not individually read; none of them is believed absent, and none of them
  affects the headline finding (the backup trio and the nine wire-only ops are fully
  read).
- The default openness of the function-namespace resource meta (who can upload the
  first function on a fresh node) was not read.
- `function/facade/ddl/alter.rs` and the export/check facade bodies were not
  individually read; the dispatch and actor pass-through are VERIFIED at
  `admin_function_wire.rs:112-293` and `function/facade/describe.rs:16-29`.
- The production wasm-host wiring that constructs `FacadeDbGateway` (which sessions can
  obtain a DB gateway, `net_grants`-style gates on `db_execute`) is lane hostad's
  area and was not audited here; §2 describes the shamir-db side only.
- `lanegate` was not run: this lane touched no crate (docs-only deliverable), so there
  are no crates to gate; the orchestrator gates the fix lane.

## 10. Coordination points for the orchestrator

- The §6.1 edit and the §6.3(1) edit are `shamir-db` production changes (engine
  `db_gateway.rs`, `admin_dispatch.rs`) plus tests in the wired gateway test file —
  disjoint from lane hostad only if hostad's write set is confirmed; hostad "edits the
  same gateway area", so the fix lane must be sequenced after or merged with hostad.
- The ledger wording correction (§6.3(2)) belongs to lane shpar's write set.
- The exhaustive test (§7) reuses ledger data as a copied arm list; if the owner
  prefers a shared dev-dependency instead of a copy, that is a deliberate dependency
  decision to make explicitly (shamir-db currently does not depend on shamir-lang).
