/**
 * The per-round STANDALONE base accept-vector table, moved verbatim (pure
 * move, no row or assertion change) out of
 * `root/__tests__/root-nested-standalone.test.ts` to keep that file within
 * the 1000-line limit. The table is spread into `NESTED_ACCEPT_VECTORS`
 * there, which owns the count and exhaustiveness checks against the shared
 * JSON fixture.
 */

import type { NestedAcceptRow } from '../../ids/__tests__/standalone-c4-vectors.js';

/**
 * The standalone nested-slice accept vectors (round C3 item-4 gap; 93 here
 * plus the 23 of `C4_NESTED_ACCEPT_VECTORS`, the 19 grammar rows, the 8 C4e
 * goldens and the 15 of `C4D_NESTED_ACCEPT_VECTORS`: 158 pre-C4f rows in
 * total, and the 23-row C4f table brings the spread to a lower bound of 181):
 * one type-specific family per nested unit enum / externally tagged enum /
 * transparent newtype / plain
 * struct whose canonical value and encoding a converted Rust oracle pins
 * (`wire/codec/tests/derive/converted/`). `expected` is the named form the
 * slice codec reads (unit-enum members by wire name, newtypes unwrapped,
 * struct and newtype variants as discriminated objects, struct members by
 * wire name with every member written), and the ONLY
 * encoding the Rust `wire_encode` produces for it (canonical, every member
 * present, no `skip_serializing_if` omission fires).
 */
export const NESTED_BASE_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  { name: 'activity-kind-canonical', type: 'ActivityKind', expected: 'sessions' },
  { name: 'activity-request-state-canonical', type: 'ActivityRequestState', expected: 'running' },
  { name: 'activity-scope-canonical', type: 'ActivityScope', expected: 'all' },
  { name: 'activity-tx-state-canonical', type: 'ActivityTxState', expected: 'active' },
  { name: 'agg-func-canonical', type: 'AggFunc', expected: 'count' },
  { name: 'cancel-outcome-canonical', type: 'CancelOutcome', expected: 'cancelled' },
  { name: 'filter-expr-op-canonical', type: 'FilterExprOp', expected: 'add' },
  { name: 'fk-action-canonical', type: 'FkAction', expected: 'cascade' },
  { name: 'isolation-level-canonical', type: 'IsolationLevel', expected: 'snapshot' },
  { name: 'order-direction-canonical', type: 'OrderDirection', expected: 'asc' },
  { name: 'result-encoding-canonical', type: 'ResultEncoding', expected: 'id' },
  { name: 'value-compare-op-canonical', type: 'ValueCompareOp', expected: 'eq' },
  { name: 'visibility-pending-reason-canonical', type: 'VisibilityPendingReason', expected: 'timeout' },
  { name: 'write-op-canonical', type: 'WriteOp', expected: 'insert' },
  { name: 'status-role-canonical', type: 'StatusRole', expected: 'follower' },
  { name: 'status-stamp-outcome-canonical', type: 'StatusStampOutcome', expected: 'created' },
  { name: 'cursor-id-canonical', type: 'CursorId', expected: 5 },
  { name: 'request-exec-id-canonical', type: 'RequestExecId', expected: 5 },
  { name: 'secret-string-canonical', type: 'SecretString', expected: 'pw' },
  { name: 'alter-function-op-canonical', type: 'AlterFunctionOp', expected: {
      alter_function: 'db0',
      optimize: 'db0',
    } },
  { name: 'bind-validator-op-canonical', type: 'BindValidatorOp', expected: {
      bind_validator: 'db0',
      db: 'db0',
      repo: 'db0',
      table: 'db0',
      ops: ['insert'],
      priority: 3,
    } },
  { name: 'change-password-secrets-canonical', type: 'ChangePasswordSecrets', expected: {
      client_proof_old: new Uint8Array([1, 2]),
      new_salt: new Uint8Array([1, 2]),
      new_stored_key: new Uint8Array([1, 2]),
      new_server_key: new Uint8Array([1, 2]),
      active_keys: 'keep_active',
    } },
  // Round numeric-fkts27: the canonical Rust golden `810080` — member 0 is
  // the EMPTY `CheckFunctionSpec` map (every member omitted), and the absent
  // `Option` members decode as `null` in the named form (they re-encode as
  // omitted). The `-source`/`-wasm` rows carry an artifact body as opaque text.
  { name: 'check-function-op-canonical', type: 'CheckFunctionOp', expected: {
      check_function: {
        lang: null,
        wasm: null,
        source: null,
        optimize: null,
      },
    } },
  { name: 'check-function-op-metadata-only', type: 'CheckFunctionOp', expected: {
      check_function: {
        lang: null,
        wasm: null,
        source: null,
        optimize: null,
      },
    } },
  { name: 'check-function-spec-canonical', type: 'CheckFunctionSpec', expected: {
      lang: null,
      wasm: null,
      source: null,
      optimize: null,
    } },
  { name: 'check-function-spec-metadata-only', type: 'CheckFunctionSpec', expected: {
      lang: null,
      wasm: null,
      source: null,
      optimize: null,
    } },
  { name: 'check-function-op-source', type: 'CheckFunctionOp', expected: {
      check_function: {
        lang: null,
        wasm: null,
        source: 'x',
        optimize: null,
      },
    } },
  { name: 'check-function-op-wasm', type: 'CheckFunctionOp', expected: {
      check_function: {
        lang: null,
        wasm: 'x',
        source: null,
        optimize: null,
      },
    } },
  { name: 'check-function-spec-source', type: 'CheckFunctionSpec', expected: {
      lang: null,
      wasm: null,
      source: 'x',
      optimize: null,
    } },
  { name: 'check-function-spec-wasm', type: 'CheckFunctionSpec', expected: {
      lang: null,
      wasm: 'x',
      source: null,
      optimize: null,
    } },
  { name: 'compare-dto-numeric-path', type: 'CompareDto', expected: {
      other: [1],
      op: '>',
    } },
  // Round numeric-fkts27: the canonical Rust golden `8200a16603c2` — the
  // declaration-order members with every `skip_serializing_if` member
  // omitted: only member 0 (`create_function`) and member 3 (`replace`, a
  // `default` bool with NO skip predicate, written as `false`) ride the
  // frame.
  { name: 'create-function-op-canonical', type: 'CreateFunctionOp', expected: {
      create_function: 'f',
      source: null,
      wasm: null,
      replace: false,
      visibility: null,
      security: null,
      secret_grants: [],
      net_grants: [],
      lang: null,
      optimize: null,
      hmac: null,
    } },
  { name: 'create-function-op-source', type: 'CreateFunctionOp', expected: {
      create_function: 'f',
      source: 'x',
      wasm: null,
      replace: false,
      visibility: null,
      security: null,
      secret_grants: [],
      net_grants: [],
      lang: null,
      optimize: null,
      hmac: null,
    } },
  { name: 'create-function-op-wasm', type: 'CreateFunctionOp', expected: {
      create_function: 'f',
      source: null,
      wasm: 'x',
      replace: false,
      visibility: null,
      security: null,
      secret_grants: [],
      net_grants: [],
      lang: null,
      optimize: null,
      hmac: null,
    } },
  // Round numeric-fkts27: the canonical Rust golden `8200a17603c2` — member
  // 0 (`create_validator`) and member 3 (`replace`, always written `false`);
  // every skip-listed member omitted.
  { name: 'create-validator-op-canonical', type: 'CreateValidatorOp', expected: {
      create_validator: 'v',
      source: null,
      wasm: null,
      replace: false,
      hmac: null,
      lang: null,
    } },
  { name: 'create-validator-op-source', type: 'CreateValidatorOp', expected: {
      create_validator: 'v',
      source: 'x',
      wasm: null,
      replace: false,
      hmac: null,
      lang: null,
    } },
  { name: 'create-validator-op-wasm', type: 'CreateValidatorOp', expected: {
      create_validator: 'v',
      source: null,
      wasm: 'x',
      replace: false,
      hmac: null,
      lang: null,
    } },
  { name: 'drop-function-op-canonical', type: 'DropFunctionOp', expected: {
      drop_function: 'db0',
      if_exists: true,
      hmac: 'db0',
    } },
  { name: 'drop-table-op-canonical', type: 'DropTableOp', expected: {
      drop_table: 'db0',
      repo: 'db0',
      hmac: 'db0',
      if_exists: true,
      cascade: true,
    } },
  { name: 'drop-validator-op-canonical', type: 'DropValidatorOp', expected: {
      drop_validator: 'db0',
      if_exists: true,
      hmac: 'db0',
    } },
  { name: 'foreign-key-dto-numeric-ref-field', type: 'ForeignKeyDto', expected: {
      ref_table: 't',
      ref_field: [3],
      on_delete: 'restrict',
      on_update: 'no_action',
    } },
  { name: 'remove-schema-rule-numeric-path', type: 'RemoveSchemaRuleOp', expected: {
      remove_schema_rule: 't',
      repo: 'main',
      path: [1],
    } },
  { name: 'rename-function-op-canonical', type: 'RenameFunctionOp', expected: {
      rename_function: 'db0',
      to: 'db0',
    } },
  { name: 'rename-table-op-canonical', type: 'RenameTableOp', expected: {
      rename_table: 'db0',
      to: 'db0',
      repo: 'db0',
    } },
  { name: 'rename-validator-op-canonical', type: 'RenameValidatorOp', expected: {
      rename_validator: 'db0',
      to: 'db0',
    } },
  { name: 'retention-canonical', type: 'Retention', expected: {
      max_age_secs: 3,
      max_count: 3,
      min_count: 3,
    } },
  { name: 'schema-migration-metadata-canonical', type: 'SchemaMigrationMetadata', expected: {
      id: 'db0',
      ordinal: 3,
      display_name: 'db0',
      canonical_version: 3,
    } },
  { name: 'shape-stats-page-canonical', type: 'ShapeStatsPage', expected: {
      rows: [{
        shape_hex: 'db0',
        executions: 3,
        total_nanos: 3,
        errors: 3,
      }],
      other: {
        executions: 3,
        total_nanos: 3,
        errors: 3,
      },
      tracked: 3,
      truncated: true,
    } },
  { name: 'shape-stats-totals-canonical', type: 'ShapeStatsTotals', expected: {
      executions: 3,
      total_nanos: 3,
      errors: 3,
    } },
  { name: 'status-replication-canonical', type: 'StatusReplication', expected: {
      db: 'db0',
      repo: 'db0',
      gap_versions_merged: 3,
      age: 3,
      receipt_age_ns: 3,
    } },
  { name: 'status-wal-canonical', type: 'StatusWal', expected: {
      backend_mem: true,
      watermark_w: 3,
      recoverable_through: 3,
      pending_versions: 3,
      first_pending_version: 3,
      first_pending_age_ns: 3,
      sync_now_calls: 3,
      sync_rounds: 3,
      sync_coalesced: 3,
      sync_errors: 3,
      sync_duration_ns: 3,
    } },
  { name: 'unbind-validator-op-canonical', type: 'UnbindValidatorOp', expected: {
      unbind_validator: 'db0',
      db: 'db0',
      repo: 'db0',
      table: 'db0',
    } },
  // Task #242 continuation 2: the simple batch-op payload structs, pinned
  // byte for byte by the converted batch-op oracle
  // (`batch_op_tests.rs::batch_op_hand_derived_numeric_bytes_pin_the_simple_payloads`).
  // Every skipped default decodes through its pinned `dv`.
  { name: 'create-db-op-canonical', type: 'CreateDbOp', expected: {
      create_db: 'x',
      if_not_exists: false,
    } },
  { name: 'drop-db-op-canonical', type: 'DropDbOp', expected: {
      drop_db: 'x',
      hmac: null,
      cascade: false,
      if_exists: false,
    } },
  { name: 'get-buffer-config-op-canonical', type: 'GetBufferConfigOp', expected: {
      get_buffer_config: 'x',
      repo: 'main',
    } },
  // Round C4a: the externally tagged enums with unit and struct variants,
  // pinned byte for byte by the converted read-side oracle
  // (`converted/read_side/visibility_tests.rs` lines 43-113). A unit variant
  // decodes to the bare wire string (C3 unit-enum shape); a struct variant
  // decodes to the discriminated object `{ variant: <wire>, ...members }`.
  { name: 'visibilitywait-strict', type: 'VisibilityWait', expected: 'strict' },
  { name: 'visibilitywait-bounded-zero', type: 'VisibilityWait', expected: {
      variant: 'bounded',
      timeout_ms: 0,
    } },
  { name: 'visibilitywait-bounded-five', type: 'VisibilityWait', expected: {
      variant: 'bounded',
      timeout_ms: 5,
    } },
  { name: 'visibilitywait-bounded-u64-max', type: 'VisibilityWait', expected: {
      variant: 'bounded',
      timeout_ms: 18446744073709551615n,
    } },
  { name: 'visibilitystate-visible', type: 'VisibilityState', expected: 'visible' },
  { name: 'visibilitystate-pending-timeout', type: 'VisibilityState', expected: {
      variant: 'pending',
      visible_through: 3,
      blocking_version: 4,
      reason: 'timeout',
    } },
  { name: 'visibilitystate-pending-reopen-required', type: 'VisibilityState', expected: {
      variant: 'pending',
      visible_through: 3,
      blocking_version: 4,
      reason: 'reopen_required',
    } },
  // Wire recount (25 bytes total): 81 01 83 = map(1) + enum prefix + variant payload map(3);
  // key 0: cf ff ff ff ff ff ff ff fe = UINT64 marker + 8 payload bytes, visible_through = u64::MAX - 1 (9 bytes);
  // key 1: 01 (1 byte); key 1 payload: cf ff ff ff ff ff ff ff ff = UINT64 + 8 bytes, blocking_version = u64::MAX (9 bytes);
  // key 2: 02 (1 byte); reason id: 00 = Timeout (1 byte). 4 + 9 + 1 + 9 + 1 + 1 = 25.
  // Second recount (byte enumeration, 25 bytes): 81 01 83 00 cf ff ff ff ff ff
  // ff ff fe 01 cf ff ff ff ff ff ff ff ff 02 00 = 50 hex digits.
  { name: 'visibilitystate-pending-u64-boundary', type: 'VisibilityState', expected: {
      variant: 'pending',
      visible_through: 18446744073709551614n,
      blocking_version: 18446744073709551615n,
      reason: 'timeout',
    } },
  // Round C4a continuation: the newly eligible externally tagged enums
  // `GroupRef` (`converted/read_side/untagged/group_ref_tests.rs` lines
  // 14-87) and `ListOp` (`converted/read_side/tagged/list_op_tests.rs`
  // lines 44-112). Both struct variants decode to the discriminated object
  // `{ variant: <wire>, ...members }`.
  // Recount (9 bytes): 81 00 = map(1) {variant id 0 (Name)}, 81 00 = payload
  // map(1) {member 0}, a4 = fixstr marker (1 byte), "devs" = 4 UTF-8 bytes.
  // 2 + 2 + 5 = 9.
  { name: 'groupref-name-devs', type: 'GroupRef', expected: {
      variant: 'Name',
      name: 'devs',
    } },
  // Recount (5 bytes): 81 00 81 00 a0 — fixstr(0) empty name. 1+1+1+1+1 = 5.
  { name: 'groupref-name-empty', type: 'GroupRef', expected: {
      variant: 'Name',
      name: '',
    } },
  { name: 'groupref-id-three', type: 'GroupRef', expected: {
      variant: 'Id',
      id: 3,
    } },
  { name: 'groupref-id-zero', type: 'GroupRef', expected: {
      variant: 'Id',
      id: 0,
    } },
  // Recount (13 bytes): 81 01 81 00 cf + 8 payload bytes (u64::MAX).
  { name: 'groupref-id-u64-max', type: 'GroupRef', expected: {
      variant: 'Id',
      id: 18446744073709551615n,
    } },
  { name: 'listop-databases', type: 'ListOp', expected: 'databases' },
  { name: 'listop-repos', type: 'ListOp', expected: 'repos' },
  // Recount (16 bytes): 81 02 = map(1) {2 (Tables)}, 81 00 = payload map(1)
  // {member 0 (repo)}, ab = fixstr(11), "tables-repo" (11 bytes; the pinned
  // `default_repo` is NOT applied on encode because the member is present).
  { name: 'listop-tables', type: 'ListOp', expected: {
      variant: 'tables',
      repo: 'tables-repo',
    } },
  // Recount (31 bytes): 81 03 82 00 ac "orders-table"(12) 01 ac
  // "indexes-repo"(12). 4 + 13 + 1 + 13 = 31.
  { name: 'listop-indexes', type: 'ListOp', expected: {
      variant: 'indexes',
      table: 'orders-table',
      repo: 'indexes-repo',
    } },
  { name: 'listop-users', type: 'ListOp', expected: 'users' },
  // Recount (3 bytes): 81 05 80 — payload map(0): the Option member `folder`
  // is None and OMITTED (skip_serializing_if), so the decoded named form is
  // `folder: null` (serde missing_field → None).
  { name: 'listop-functions-none', type: 'ListOp', expected: {
      variant: 'functions',
      folder: null,
    } },
  // Recount (21 bytes): 81 05 81 00 b0 "analytics-folder"(16). 4 + 1 + 16 = 21.
  { name: 'listop-functions-some', type: 'ListOp', expected: {
      variant: 'functions',
      folder: 'analytics-folder',
    } },
  { name: 'listop-validators', type: 'ListOp', expected: 'validators' },
  { name: 'listop-function-folders-none', type: 'ListOp', expected: {
      variant: 'function_folders',
      parent: null,
    } },
  // Recount (18 bytes): 81 07 81 00 ad "parent-folder"(13). 4 + 1 + 13 = 18.
  { name: 'listop-function-folders-some', type: 'ListOp', expected: {
      variant: 'function_folders',
      parent: 'parent-folder',
    } },
  // Round C4c-1: the buffer/repo structs whose `usize` members kept them out
  // before (`usize` is now the terminal `u64` tag, pinned by the ActivityRow
  // Session golden); oracle `converted/ddl_side/repo_repl_source_tests/
  // buffer_config_tests.rs`.
  // 82 00 00 01 00: two members, with TTL omitted (5 bytes).
  { name: 'buffer-config-dto-minimal', type: 'BufferConfigDto', expected: {
      max_bytes: 0,
      max_entries: 0,
      ttl_ms: null,
    } },
  // 83 00 a1 74 01 a4 "main" 02 <five-byte DTO>: 16 bytes.
  { name: 'set-buffer-config-op-minimal', type: 'SetBufferConfigOp', expected: {
      set_buffer_config: 't',
      repo: 'main',
      config: {
        max_bytes: 0,
        max_entries: 0,
        ttl_ms: null,
      },
    } },
  // Round C4c-1: the NEWTYPE-variant enums. A unit variant decodes to the
  // bare wire string; a NEWTYPE variant decodes to the discriminated object
  // `{ variant: <wire>, <member wire>: value }` (the single member wire is
  // the snapshot's "0"). Oracles:
  // `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27,
  // `num_dto_tests.rs` lines 17-38, `select_expr_value_tests.rs` lines 20-56,
  // `converted/roots_side/execute_oracle_tests.rs` lines 200-220 (BatchLimits).
  // Recount (5 bytes): 81 00 = {variant id 0 (Field)}, 91 = fixarray(1),
  // a1 78 = "x". 2 + 1 + 2 = 5.
  { name: 'aggregate-field-path-one', type: 'AggregateField', expected: {
      variant: 'Field',
      '0': [1],
    } },
  // Recount (1 byte): the bare unit id 01 (All).
  { name: 'aggregate-field-all', type: 'AggregateField', expected: 'All' },
  // Recount (3 bytes): 81 00 {Int}, 05 = positive fixint 5. 2 + 1 = 3.
  { name: 'num-dto-int-5', type: 'NumDto', expected: {
      variant: 'Int',
      '0': 5,
    } },
  // Recount (11 bytes): 81 01 {F64}, cb = float64 marker, 3f f8 00 00 00 00
  // 00 00 = 1.5. 2 + 1 + 8 = 11. Second recount: 22 hex digits, even.
  { name: 'num-dto-f64-1-5', type: 'NumDto', expected: {
      variant: 'F64',
      '0': 1.5,
    } },
  // Recount (1 byte): the bare unit id 00 (Null).
  { name: 'select-expr-value-null', type: 'SelectExprValue', expected: 'Null' },
  // Recount (3 bytes): 81 01 {Bool}, c3 = true. 2 + 1 = 3.
  { name: 'select-expr-value-bool-true', type: 'SelectExprValue', expected: {
      variant: 'Bool',
      '0': true,
    } },
  // Recount (3 bytes): 81 02 {Int}, 05. 2 + 1 = 3.
  { name: 'select-expr-value-int-5', type: 'SelectExprValue', expected: {
      variant: 'Int',
      '0': 5,
    } },
  // Recount (11 bytes): 81 03 {Float}, cb + 3f f8 00 00 00 00 00 00 = 1.5.
  { name: 'select-expr-value-float-1-5', type: 'SelectExprValue', expected: {
      variant: 'Float',
      '0': 1.5,
    } },
  // Recount (4 bytes): 81 04 {String}, a1 78 = "x". 2 + 2 = 4.
  { name: 'select-expr-value-string-x', type: 'SelectExprValue', expected: {
      variant: 'String',
      '0': 'x',
    } },
  // Recount (41 bytes): 8a = fixmap(10); pairs 00 32 / 01 0a / 02 1e /
  // 03 ce 00 a0 00 00 / 04 04 / 05 cd 03 e8 / 06 cd 27 10 / 07 ce 00 0f 42 40 /
  // 08 ce 00 01 86 a0 / 09 ce 00 0f 42 40 — the `BatchLimits::default()`
  // golden of `execute_oracle_tests.rs` (`LIMITS_NUMERIC`, 41 bytes,
  // second recount: 82 hex digits, even).
  { name: 'batch-limits-default', type: 'BatchLimits', expected: {
      max_queries: 50,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10485760,
      max_nesting_depth: 4,
      max_iterations: 1000,
      max_total_queries: 10000,
      max_total_work: 1000000,
      max_page_size: 100000,
      max_offset: 1000000,
    } },
  // Round C4c-1 continuation: the pre-existing per-type accept vectors of
  // `ActivityRow` (family `admin`) and `ResourceRef` (family `batch`) are
  // now slice-owned and join the table. Goldens:
  // `converted/admin_side/activity_row_tests.rs` lines 105-110 (Session:
  // `81 00 87 00 01 01 a1 61 02 a1 74 03 02 04 03 05 04 06 05`) and
  // lines 146-149 (Cursor: `81 03 86 00 0b 01 01 02 a1 61 03 a1 74 04 02
  // 05 03`); `converted/batch_side/resource_ref_tests.rs` lines 45-99 (one
  // golden per STRUCT variant). Recounts beside each vector.
  // Recount (19 bytes): 81 00 = {variant id 0 (session)}, 87 = fixmap(7);
  // pairs 00 01 / 01 a1 61 / 02 a1 74 / 03 02 / 04 03 / 05 04 / 06 05.
  // 2 + 1 + 2 + 3 + 3 + 2 + 2 + 2 + 2 = 19. Second recount: 38 hex digits, even.
  { name: 'activity-row-session', type: 'ActivityRow', expected: {
      variant: 'session',
      session_handle: 1,
      user: 'a',
      transport: 't',
      created_at_ns: 2,
      idle_ns: 3,
      open_transactions: 4,
      open_cursors: 5,
    } },
  // Recount (17 bytes): 81 03 = {variant id 3 (cursor)}, 86 = fixmap(6);
  // pairs 00 0b / 01 01 / 02 a1 61 / 03 a1 74 / 04 02 / 05 03.
  // 2 + 1 + 2 + 2 + 3 + 3 + 2 + 2 = 17. Second recount: 34 hex digits, even.
  { name: 'activity-row-cursor', type: 'ActivityRow', expected: {
      variant: 'cursor',
      cursor_id: 11,
      session_handle: 1,
      user: 'a',
      table: 't',
      pinned_version: 2,
      open_ns: 3,
    } },
  // Recount (7 bytes): 81 00 = {0 (Database)}, 81 00 = payload map(1),
  // a2 64 62 = "db". 2 + 2 + 3 = 7. Second recount: 14 hex digits, even.
  { name: 'resource-ref-database', type: 'ResourceRef', expected: {
      variant: 'Database',
      database: 'db',
    } },
  // Recount (13 bytes): 81 01 = {1 (Store)}, 81 00, 92 = fixarray(2),
  // a2 64 62 = "db" (3), a4 6d 61 69 6e = "main" (5). 2 + 2 + 1 + 3 + 5 = 13.
  // Second recount: 26 hex digits, even.
  { name: 'resource-ref-store', type: 'ResourceRef', expected: {
      variant: 'Store',
      store: ['db', 'main'],
    } },
  // Recount (19 bytes): 81 02 = {2 (Table)}, 81 00, 93 = fixarray(3),
  // "db" (3) + "main" (5) + a5 75 73 65 72 73 = "users" (6).
  // 2 + 2 + 1 + 3 + 5 + 6 = 19. Second recount: 38 hex digits, even.
  { name: 'resource-ref-table', type: 'ResourceRef', expected: {
      variant: 'Table',
      table: ['db', 'main', 'users'],
    } },
  // Recount (7 bytes): 81 03 = {3 (Function)}, 81 00, a2 66 6e = "fn".
  // 2 + 2 + 3 = 7. Second recount: 14 hex digits, even.
  { name: 'resource-ref-function', type: 'ResourceRef', expected: {
      variant: 'Function',
      function: 'fn',
    } },
  // Recount (13 bytes): 81 04 = {4 (FunctionFolder)}, 81 00, 92 = fixarray(2),
  // a4 74 65 61 6d = "team" (5), a2 66 6e = "fn" (3). 2 + 2 + 1 + 5 + 3 = 13.
  // Second recount: 26 hex digits, even.
  { name: 'resource-ref-function-folder', type: 'ResourceRef', expected: {
      variant: 'FunctionFolder',
      function_folder: ['team', 'fn'],
    } },
  // Recount (5 bytes): 81 05 = {5 (FunctionNamespace)}, 81 00, c3 = true.
  // 2 + 2 + 1 = 5. Second recount: 10 hex digits, even.
  { name: 'resource-ref-function-namespace', type: 'ResourceRef', expected: {
      variant: 'FunctionNamespace',
      function_namespace: true,
    } },
  // Recount (5 bytes): 81 06 = {6 (Compiler)}, 81 00, c3 = true.
  // 2 + 2 + 1 = 5. Second recount: 10 hex digits, even.
  { name: 'resource-ref-compiler', type: 'ResourceRef', expected: {
      variant: 'Compiler',
      compiler: true,
    } },
  { name: 'delete-select-source-and-record-identity', type: 'DeleteSelect', expected: {
      fields: [[17], { identity: true }],
    } },
  { name: 'insert-select-source-and-record-identity', type: 'InsertSelect', expected: {
      fields: [[17], { identity: true }],
    } },
  { name: 'insertconflict-select', type: 'InsertConflict', expected: {
      target: [[1]],
      action: 'select',
    } },
  { name: 'batch-response-minimal', type: 'BatchResponse', expected: {
      id: 7,
      results: {},
      execution_plan: [],
      edge_provenance: {},
      execution_time_us: 5,
      transaction: null,
      interner_delta: {},
    } },
  // #2831: the requests of the reads of the server itself; every member is an
  // `Option` that is left out when absent.
  { name: 'read-log-req-full', type: 'ReadLogReq', expected: {
      source: 'file',
      min_level: 'warn',
      target_prefix: 'shamir_server',
      substring: 'refused',
      from_time_ns: 1_700_000_000_000_000_000n,
      through_time_ns: 1_700_000_060_000_000_000n,
      limit: 50,
      continuation: 'AQID',
    } },
  { name: 'read-log-req-empty', type: 'ReadLogReq', expected: {
      source: null,
      min_level: null,
      target_prefix: null,
      substring: null,
      from_time_ns: null,
      through_time_ns: null,
      limit: null,
      continuation: null,
    } },
  { name: 'read-audit-req-full', type: 'ReadAuditReq', expected: {
      from_time_ns: 1_700_000_000_000_000_000n,
      through_time_ns: 1_700_000_060_000_000_000n,
      user: 'alice',
      event: 'alter_repo',
      result: 'ok',
      limit: 50,
      continuation: 'AQID',
    } },
  { name: 'server-metrics-req-full', type: 'ServerMetricsReq', expected: {
      name_prefix: 'shamir_',
      limit: 50,
    } },
];

