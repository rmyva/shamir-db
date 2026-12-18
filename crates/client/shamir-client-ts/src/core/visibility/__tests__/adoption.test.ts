import { describe, it, expect, vi } from 'vitest';
import { fixture } from './fixture.js';
import { VisibilityError } from '../errors.js';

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
      expect(commit).toMatchObject({ op: 'tx_commit', query_version: 4,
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
      expect(await f.nextRequest()).toMatchObject({ op: 'wait_for_visibility', version, query_version: 4 });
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
  it.each([[15, 'tx_conflict'], [17, 'wal_requires_reopen']] as const)('preserves abort classification %s', async (faultCode, reason) => {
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
      f.respondNumeric({ kind: code === 'as_of_visibility_timeout' ? code : 'error', code, message: 'detail',
        ...(code === 'as_of_visibility_timeout' ? { requested: 9007199254740993n, visible_through: 1, blocking_version: 2 } : {}) });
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
      f.respondNumeric({ kind: 'error', code: 'resync_required', message: 'detail' });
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
});
