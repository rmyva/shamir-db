import { describe, it, expect, vi } from 'vitest';
import { fixture } from './fixture.js';
import { VisibilityError, responseError } from '../errors.js';
import { ShamirDbError } from '../../support/errors.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../protocol/scram.js';
import type { ShamirClient } from '../../client/client.js';
import { runTransaction } from '../transaction.js';

// Oracle: protocol v3 receipts are committed independently of visibility/durability.
describe('visibility wire adoption', () => {
  it.each([9007199254740993n, 18446744073709551615n])('retains u64 %s and callback value without replay', async (version) => {
    const f = await fixture();
    try {
      const result = f.client.db('db').tx(async () => 'value', {
        visibilityWait: { mode: 'bounded', timeout_ms: 0 },
      });
      expect((await f.nextRequest()).op).toBe('tx_begin');
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      const commit = await f.nextRequest();
      expect(commit).toMatchObject({ op: 'tx_commit', query_version: CURRENT_QUERY_LANG_VERSION,
        visibility_wait: { variant: 'bounded', timeout_ms: 0 } });
      f.respondNumeric({ kind: 'tx_committed', transaction: {
        tx_id: 7, status: 'committed', commit_version: version, snapshot_version: 1,
        materialized: false, error: { code: 14 }, visibility: { variant: 'pending', visible_through: version - 2n, blocking_version: version - 1n, reason: 'timeout' },
      } });
      const receipt = await result;
      expect(receipt).toMatchObject({ status: 'committed', state: 'pending', value: 'value',
        transaction: { commit_version: version, error: 'wal_durability' } });
      expect(receipt.visibility).toMatchObject({ visible_through: version - 2n,
        blocking_version: version - 1n, reason: 'timeout' });
      expect(f.requests.map((r) => r.op)).toEqual(['tx_begin', 'tx_commit']);
      const observed = f.client.waitForVisibility('db', 'main', version, { mode: 'bounded', timeout_ms: 0 });
      expect(await f.nextRequest()).toMatchObject({ op: 'wait_for_visibility', version, query_version: CURRENT_QUERY_LANG_VERSION });
      // VisibilityState's `visible` arm is a UNIT variant: the numeric
      // adapter named form is the bare wire string (only `pending` carries
      // the `{variant, ...members}` discriminated object).
      f.respondNumeric({ kind: 'visibility_observed', version, visibility: 'visible' });
      expect(await observed).toEqual({ state: 'visible' });
    } finally { await f.client.close(); }
  });

  it('transactional execute options and receipt survive the wire', async () => {
    const f = await fixture();
    try {
      // Query construction uses the public builder; the fixture tests response wire metadata.
      const batch = f.client.db('db').batch().transactional().build();
      const result = f.client.execute('db', batch, { mode: 'bounded', timeout_ms: 0 });
      expect(await f.nextRequest()).toMatchObject({ op: 'execute', batch: {
        transactional: true, visibility_wait: { variant: 'bounded', timeout_ms: 0 },
      } });
      f.respondNumeric({ kind: 'batch', response: { id: 1, results: {}, execution_plan: [], execution_time_us: 0,
        transaction: { tx_id: 7, status: 'committed', commit_version: 4, materialized: true,
          visibility: { variant: 'pending', reason: 'reopen_required', visible_through: 1, blocking_version: 2 } } } });
      expect((await result).transaction).toMatchObject({ commit_version: 4n,
        visibility: { state: 'pending', visible_through: 1n, blocking_version: 2n } });
      expect(f.requests).toHaveLength(1);
    } finally { await f.client.close(); }
  });

  it('visible commits retain the callback and normalize small wire positions', async () => {
    const f = await fixture();
    try {
      const result = f.client.db('db').tx(async () => 123);
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_committed', transaction: { tx_id: 7, status: 'committed',
        commit_version: 2, snapshot_version: 1, materialized: true, visibility: 'visible' } });
      expect(await result).toMatchObject({ status: 'committed', state: 'visible', value: 123,
        transaction: { commit_version: 2n, snapshot_version: 1n } });
      expect(f.requests.map((r) => r.op)).toEqual(['tx_begin', 'tx_commit']);
    } finally { await f.client.close(); }
  });

  // Numeric WireFault codes: tx_conflict = 15, wal_requires_reopen = 17.
  // Visibility/as-of codes 27..=33 fold to their stable labels too.
  it.each([[15, 'tx_conflict'], [17, 'wal_requires_reopen'], [27, 'as_of_future_version'],
    [28, 'as_of_reopen_required'], [29, 'visibility_future_version'],
    [30, 'visibility_wait_invalid'], [31, 'write_committed_visibility_pending'],
    [32, 'resync_required'], [33, 'as_of_visibility_timeout'],
    [34, 'cursor_expired'], [35, 'cursor_limit_exceeded'],
    [36, 'cursor_page_too_large'], [37, 'cursor_temporal_not_supported'],
    [38, 'unknown_db'], [39, 'unknown_repo'], [40, 'unknown_table'],
    [41, 'cursor_not_found'], [42, 'not_found'], [43, 'exists'],
    [44, 'still_referenced'], [45, 'online_export_not_found'],
    [46, 'online_export_unavailable'], [47, 'online_export_already_running'],
    [48, 'online_export_scope_unavailable'], [49, 'backup_already_running'],
    [50, 'backup_unavailable'], [113, 'table_rename_in_progress'],
    [54, 'replication_destination_bound'], [55, 'replication_destination_quarantined'],
    [56, 'pending_creation_barrier'], [57, 'index_drain_in_progress'],
    [58, 'server_shutting_down'], [59, 'result_too_large'],
    [60, 'schema_migration_in_progress'],
    [61, 'schema_migration_in_doubt'],
    [62, 'schema_migration_checksum_mismatch'],
    [63, 'schema_migration_gap'],
    [64, 'schema_migration_predecessor_mismatch'],
    [65, 'schema_migration_follower_read_only'],
    [66, 'schema_migration_durability_unavailable'],
    [67, 'schema_migration_postcondition_failed'],
    [68, 'schema_migration_identity_mismatch'],
    [69, 'schema_migration_operation_deferred'],
    [70, 'server_busy'],
    [71, 'user_exists'],
    [72, 'tx_not_found'],
    [73, 'tx_too_large'],
    [74, 'tx_handle_conflict'],
    [75, 'timeout'],
    [76, 'lock_timeout'],
    [77, 'read_only_replica'],
    [78, 'online_backup_follower_read_only'],
    [79, 'permission_denied'],
    [80, 'hmac_required'],
    [81, 'hmac_mismatch'],
    [82, 'invalid_owner'],
    [83, 'backup_invalid_destination'],
    [84, 'backup_io_error'], [85, 'nesting_too_deep']] as const)('preserves abort classification %s', async (faultCode, reason) => {
    const f = await fixture();
    try {
      const result = f.client.db('db').tx(async () => 1);
      const rejected = expect(result).rejects.toMatchObject({ code: reason, transaction: { reason, status: 'aborted' } });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_committed', transaction: { tx_id: 7, status: 'aborted', reason: { code: faultCode }, materialized: false } });
      await rejected;
      expect(f.requests.map((r) => r.op)).toEqual(['tx_begin', 'tx_commit']);
    } finally { await f.client.close(); }
  });

  // A raw commit handle carries no attempt history, so this refusal may follow
  // an earlier commit whose reply was lost.
  it('marks a raw tx_not_found refusal as unknown', async () => {
    const f = await fixture();
    try {
      const result = f.client.txCommit('db', 7);
      const rejected = expect(result).rejects.toMatchObject({ code: 'tx_not_found', unknownOutcome: true });
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code: 'tx_not_found' });
      await rejected;
      expect(f.requests.map((request) => request.op)).toEqual(['tx_commit']);
    } finally { await f.client.close(); }
  });

  it('rolls back a transaction whose commit is refused as rollback-only', async () => {
    const f = await fixture();
    try {
      const result = f.client.db('db').tx(async () => 1);
      const rejected = expect(result).rejects.toMatchObject({
        code: 'tx_rollback_only', retryable: false, clientAction: 'rollback_and_restart',
      });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code: 'tx_rollback_only' });
      expect(await f.nextRequest()).toMatchObject({ op: 'tx_rollback', tx_handle: 7 });
      f.respondNumeric({ kind: 'tx_rolled_back', tx_handle: 7 });
      await rejected;
    } finally { await f.client.close(); }
  });

  // runTransaction's single commit attempt proves these handle checks precede it.
  it.each(['tx_not_found', 'tx_wrong_db', 'access_denied'])('marks the managed transaction refusal known not-applied for %s', async (code) => {
    const f = await fixture();
    try {
      const result = f.client.db('db').tx(async () => 1);
      const rejected = expect(result).rejects.toMatchObject({ code, unknownOutcome: false });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code });
      expect(await f.nextRequest()).toMatchObject({ op: 'tx_rollback', tx_handle: 7 });
      f.respondNumeric({ kind: 'tx_rolled_back', tx_handle: 7 });
      await rejected;
      expect(f.requests.map((request) => request.op)).toEqual(['tx_begin', 'tx_commit', 'tx_rollback']);
    } finally { await f.client.close(); }
  });

  it('rolls back on that refusal whatever class the error has', async () => {
    const calls: string[] = [];
    const refusal = Object.assign(new Error('refused'), { code: 'tx_rollback_only' });
    const client = {
      txBegin: async () => ({ tx_handle: 7 }),
      txCommit: async () => { throw refusal; },
      txRollback: async (_db: string, handle: number) => { calls.push(`rollback ${handle}`); },
    } as unknown as ShamirClient;
    await expect(runTransaction(client, 'db', async () => 1)).rejects.toBe(refusal);
    expect(calls).toEqual(['rollback 7']);
  });

  // RV-WAL-3B29232E: indeterminate outcome throws like aborted but carries
  // its own classification on the attached transaction.
  it('rv_wal_3b29232e indeterminate transaction maps to an error carrying transaction', async () => {
    const f = await fixture();
    try {
      const result = f.client.db('db').tx(async () => 1);
      const rejected = expect(result).rejects.toMatchObject({
        code: 'wal_requires_reopen',
        transaction: { status: 'indeterminate', commit_version: 9n },
      });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_committed', transaction: { tx_id: 7, status: 'indeterminate', commit_version: 9, snapshot_version: 1, error: { code: 18 }, materialized: false } });
      await rejected;
      expect(f.requests.map((r) => r.op)).toEqual(['tx_begin', 'tx_commit']);
    } finally { await f.client.close(); }
  });

  it('commit acknowledgement timeout neither rolls back nor resends', async () => {
    vi.useFakeTimers();
    const f = await fixture(50);
    try {
      const result = f.client.db('db').tx(async () => 1);
      const rejected = expect(result).rejects.toMatchObject({ code: 'client_timeout', retryable: false, acknowledgement: 'unknown' });
      await f.nextRequest();
      f.respondNumeric({ kind: 'tx_opened', tx_handle: 7, snapshot_version: 1, isolation: 'snapshot' });
      await f.nextRequest();
      await vi.advanceTimersByTimeAsync(50);
      await rejected;
      expect(f.requests.map((r) => r.op)).toEqual(['tx_begin', 'tx_commit']);
    } finally { await f.client.close(); vi.useRealTimers(); }
  });

  it.each(['as_of_visibility_timeout', 'as_of_future_version', 'as_of_reopen_required',
    'visibility_future_version', 'visibility_wait_invalid', 'write_committed_visibility_pending'])('maps %s from real response fields', async (code) => {
    const f = await fixture();
    try {
      const result = f.client.waitForVisibility('db', 'main', 1n, { mode: 'bounded', timeout_ms: 0 });
      const rejected = expect(result).rejects.toBeInstanceOf(VisibilityError);
      await f.nextRequest();
      f.respondNumeric(code === 'as_of_visibility_timeout'
        ? { kind: code, fault: { code }, requested: 9007199254740993n, visible_through: 1, blocking_version: 2 }
        : { kind: 'error', code });
      await rejected;
      const error = await result.catch((e: unknown) => e);
      expect(error).toMatchObject({ code, retryable: false });
      if (code === 'as_of_visibility_timeout') expect(error).toMatchObject({ requested: 9007199254740993n, visible_through: 1n, blocking_version: 2n });
    } finally { await f.client.close(); }
  });

  it('maps resync_required from real response fields', async () => {
    const f = await fixture();
    try {
      const result = f.client.waitForVisibility('db', 'main', 1n, { mode: 'bounded', timeout_ms: 0 });
      const rejected = expect(result).rejects.toBeInstanceOf(VisibilityError);
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code: 'resync_required' });
      await rejected;
      const error = await result.catch((e: unknown) => e);
      expect(error).toMatchObject({ code: 'resync_required', retryable: false });
    } finally { await f.client.close(); }
  });

  // Raw DbResponse::TxCommitted root bytes (root id from DB_RESPONSE_IDS:
  // tx_committed = 17 = 0x11) carrying a visibility reason that is NOT a
  // VisibilityPendingReason variant ('timeout' = 0, 'reopen_required' = 1):
  // {17: {0: {0: 7, 1: "committed", 7: true, 8: {1: {0: 3, 1: 4, 2: 2}}}}}.
  // Rust's closed enum makes this row unencodable by the TS encoder, so it
  // rides respondNumeric's pre-encoded Uint8Array path instead.
  const MALFORMED_REASON_BODY = new Uint8Array([
    0x81, 0x11, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0xa9,
    0x63, 0x6f, 0x6d, 0x6d, 0x69, 0x74, 0x74, 0x65, 0x64,
    0x07, 0xc3, 0x08, 0x81, 0x01, 0x83, 0x00, 0x03, 0x01,
    0x04, 0x02, 0x02,
  ]);
  it.each([
    { visibility: undefined },
    { visibility: { variant: 'pending', visible_through: 3, blocking_version: 5, reason: 'timeout' } },
    { raw: MALFORMED_REASON_BODY },
  ])('rejects malformed metadata', async ({ visibility, raw }) => {
    const f = await fixture();
    try {
      const result = f.client.txCommit('db', 7);
      const rejected = expect(result).rejects.toThrow();
      await f.nextRequest();
      if (raw !== undefined) f.respondNumeric(raw);
      else f.respondNumeric({ kind: 'tx_committed', transaction: { tx_id: 7, status: 'committed', materialized: true, visibility } });
      await rejected;
      expect(f.requests).toHaveLength(1);
    } finally { await f.client.close(); }
  });

  it('a nesting refusal states its limit and is not retryable', async () => {
    const f = await fixture();
    try {
      const result = f.client.waitForVisibility('db', 'main', 1n, { mode: 'bounded', timeout_ms: 0 });
      const rejected = expect(result).rejects.toMatchObject({
        name: 'ShamirDbError', code: 'nesting_too_deep', retryable: false, clientAction: 'simplify_request',
        detail: 'The request is nested past a server limit; simplify it (limit 64)',
      });
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code: 'nesting_too_deep', numeric_limit: 64n });
      await rejected;
    } finally { await f.client.close(); }
  });

  it('keeps cursor_not_found distinct from cursor_expired and exposes required client actions', () => {
    const notFound = responseError({ kind: 'error', code: 'cursor_not_found' });
    const expired = responseError({ kind: 'error', code: 'cursor_expired' });
    expect(notFound).toMatchObject({ name: 'ShamirDbError', code: 'cursor_not_found', retryable: false, clientAction: 'discard_handle' });
    expect(expired).toMatchObject({ name: 'ShamirDbError', code: 'cursor_expired', retryable: false, clientAction: undefined });
    expect(notFound).toBeInstanceOf(ShamirDbError);
    expect((notFound as ShamirDbError).code).not.toBe((expired as ShamirDbError).code);
    expect(responseError({ kind: 'error', code: 'server_shutting_down' })).toMatchObject({
      code: 'server_shutting_down', retryable: false, clientAction: 'reconnect_and_reconcile',
    });
    expect(responseError({ kind: 'error', code: 'result_too_large' })).toMatchObject({
      code: 'result_too_large', retryable: false, clientAction: 'reduce_result_size',
    });
    expect(responseError({ kind: 'error', code: 'online_export_scope_unavailable' })).toMatchObject({
      code: 'online_export_scope_unavailable', retryable: true, clientAction: 'refresh_or_backoff',
    });
  });

  it.each([
    [41, 'cursor_not_found', false],
    [34, 'cursor_expired', false],
    [48, 'online_export_scope_unavailable', true],
    [113, 'table_rename_in_progress', true],
    [57, 'index_drain_in_progress', true],
    [58, 'server_shutting_down', false],
    [59, 'result_too_large', false],
    [60, 'schema_migration_in_progress', true],
    [62, 'schema_migration_checksum_mismatch', false],
    [70, 'server_busy', true],
    [75, 'timeout', false],
    [79, 'permission_denied', false],
    [85, 'nesting_too_deep', false],
  ] as const)('maps error reply for code %i to ShamirDbError kind %s', async (_faultCode, code, retryable) => {
    const f = await fixture();
    try {
      const result = f.client.waitForVisibility('db', 'main', 1n, { mode: 'bounded', timeout_ms: 0 });
      const rejected = expect(result).rejects.toMatchObject({ name: 'ShamirDbError', code, retryable });
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code });
      await rejected;
    } finally { await f.client.close(); }
  });
});
