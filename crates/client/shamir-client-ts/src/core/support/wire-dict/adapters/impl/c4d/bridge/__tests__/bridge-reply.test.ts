/**
 * Bridge REPLY oracles (task #2210, lane A2).
 *
 * Reply bytes are composed with the production WRITER (`WireWriter`), never
 * hand-typed hex, so the decode side is exercised exactly as a server frame
 * would be. Each case names the OLD behavior it fails: a bare unsigned unit
 * reply used to be lost (the push classifier refused non-map roots), a data
 * map used to reach the public API as `{entries:[…]}`, an absent `Option`
 * member arrived as `null`, and a named body could fall through to a
 * permissive reader.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { decodeActivityPage } from '../../../../../../../builders/admin/activity/decode.js';
import type { WireValue } from '../../../../../primitives/reader.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import { decodePush } from '../../../c4k/subscription/push.js';
import { decodeSubscriptionData } from '../../../c4k/subscription/data.js';
import { decodeDbReply, deriveGrantExpectations, takeCheckedGrants } from '../db-bridge.js';

function bytesOf(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

/** One numeric QueryResult carrier `{1: records, 4: value}`. */
function resultCarrier(records: WireValue[], value: WireValue): WireValue {
  return { entries: [{ key: 1, value: records }, { key: 4, value }] };
}

/** The numeric wire has no bare data-map rows: a record is a TAGGED row
 * envelope. This builds one tag-22 FULL row whose BIN payload is the DVal
 * map `{<field-id>: <value>…}` (keys are the canonical little-endian K(F)
 * field-id bins; values are literal DVals — nil/bool/int/bin/str/array or
 * a nested field-id-keyed map). */
function fullRow(fields: { id: number; value: unknown }[]): WireValue {
  const writeDVal = (writer: WireWriter, value: unknown): void => {
    if (value === null) { writer.writeNil(); return; }
    if (typeof value === 'boolean') { writer.writeBool(value); return; }
    if (typeof value === 'number' || typeof value === 'bigint') { writer.writeSigned(value); return; }
    if (value instanceof Uint8Array) { writer.writeBin(value); return; }
    if (typeof value === 'string') { writer.writeStr(value); return; }
    if (Array.isArray(value)) {
      writer.writeArrayHeader(value.length);
      for (const item of value) writeDVal(writer, item);
      return;
    }
    const record = value as { entries: { key: number; value: unknown }[] };
    writer.writeMapHeader(record.entries.length);
    for (const entry of record.entries) {
      const width = entry.key <= 0xff ? 1 : entry.key <= 0xffff ? 2 : entry.key <= 0xffff_ffff ? 4 : 8;
      const bytes = new Uint8Array(width);
      let rest = entry.key;
      for (let i = 0; i < width; i += 1) { bytes[i] = rest & 0xff; rest >>>= 8; }
      writer.writeBin(bytes);
      writeDVal(writer, entry.value);
    }
  };
  const inner = new WireWriter();
  inner.writeMapHeader(fields.length);
  for (const field of fields) {
    const width = field.id <= 0xff ? 1 : field.id <= 0xffff ? 2 : field.id <= 0xffff_ffff ? 4 : 8;
    const bytes = new Uint8Array(width);
    let rest = field.id;
    for (let i = 0; i < width; i += 1) { bytes[i] = rest & 0xff; rest >>>= 8; }
    inner.writeBin(bytes);
    writeDVal(inner, field.value);
  }
  return { entries: [{ key: 22, value: { entries: [{ key: 0, value: inner.finish() }] } }] };
}

/** The numeric DB batch root `{3:{0:<BatchResponse>}}` around one result map. */
/**
 * The expectations of one public batch body: attaches the shared zero-based
 * slot map (`assignBodySlots`) used by the reply re-keying.
 */
function expectationsOf(queries: Record<string, unknown>) {
  return deriveGrantExpectations({ queries });
}

function batchRoot(results: Record<string, WireValue>): Uint8Array {
  return bytesOf({
    entries: [{
      key: 3,
      value: {
        entries: [{
          key: 0,
          value: {
            entries: [
              { key: 0, value: 1 },
              { key: 1, value: { entries: Object.entries(results).map(([alias, item]) => ({ key: /^\d+$/.test(alias) ? Number(alias) : alias, value: item })) } },
              { key: 2, value: [] },
              { key: 4, value: 5 },
            ],
          },
        }],
      },
    }],
  });
}

/** A batch root whose `BatchResponse` carries the given member entries
 * (member ids 0=id, 1=results, 2=execution_plan, 3=edge_provenance,
 * 4=execution_time_us). */
function batchReply(members: { key: number; value: WireValue }[]): Uint8Array {
  return bytesOf({
    entries: [{
      key: 3,
      value: {
        entries: [{ key: 0, value: { entries: members } }],
      },
    }],
  });
}

describe('numeric dial bridge: reply projection', () => {
  it('a_bare_unsigned_unit_reply_decodes', () => {
    // `pong` = root id 0, `shape_stats_reset` = 13, `change_password_ok` = 21,
    // all BARE unsigned (the canonical DB root grammar for a unit variant).
    expect(decodeDbReply(bytesOf(0), undefined)).toEqual({ kind: 'pong' });
    expect(decodeDbReply(bytesOf(13), undefined)).toEqual({ kind: 'shape_stats_reset' });
    expect(decodeDbReply(bytesOf(21), undefined)).toEqual({ kind: 'change_password_ok' });
  });

  it('a_named_body_is_refused_fail_closed', () => {
    const named = bytesOf({ entries: [{ key: 'kind', value: 'batch' }] });
    expect(() => decodeDbReply(named, undefined)).toThrow(/the reply is not keyed by numeric field ids/);
  });

  it('records_and_value_project_to_public_data', () => {
    const reply = batchRoot({
      0: resultCarrier(
        [fullRow([{ id: 1, value: 1 }, { id: 2, value: 'x' }])],
        { entries: [{ key: 'total', value: 7 }] },
      ),
    });
    const decoded = decodeDbReply(reply, expectationsOf({ r: {} }));
    const results = (decoded['response'] as { results: Record<string, Record<string, unknown>> }).results;
    // A full row decodes to the typed row record — the DVal map keys are
    // the bigint field ids; a value map is not `{entries:[…]}`.
    expect(results['r']?.['records']).toEqual([
      { rowKind: 'full', value: { entries: [{ key: 1n, value: 1 }, { key: 2n, value: 'x' }] } },
    ]);
    expect(results['r']?.['value']).toEqual({ total: 7 });
  });

  it('a_row_value_bin_nil_and_big_survive_the_numeric_row_decode', () => {
    const reply = batchRoot({
      0: resultCarrier([fullRow([
        // A nested DVal map keyed by the field-id bins.
        { id: 1, value: { entries: [{ key: 3, value: 'op' }] } },
        { id: 2, value: new Uint8Array([1, 2]) },
        { id: 3, value: null },
        { id: 4, value: '18446744073709551615' },
      ])], { entries: [] }),
    });
    const results = (decodeDbReply(reply, expectationsOf({ r: {} }))['response'] as {
      results: Record<string, { records: readonly Record<string, unknown>[] }>;
    }).results;
    const row = results['r']?.records[0] as {
      rowKind: string; value: { entries: { key: bigint; value: unknown }[] };
    };
    expect(row?.rowKind).toBe('full');
    const field = (id: bigint): unknown =>
      row.value.entries.find((entry) => entry.key === id)?.value;
    // The wrapper is never confused with data: the nested field-id-keyed
    // DVal map decodes as the `{entries}` record.
    expect(field(1n)).toEqual({ entries: [{ key: 3n, value: 'op' }] });
    expect(field(2n)).toBeInstanceOf(Uint8Array);
    expect(field(3n)).toBeNull(); // an explicit nil stays null
    expect(field(4n)).toBe('18446744073709551615'); // Rust `Value::Big` text
  });

  it('an_absent_result_member_is_absent_not_null', () => {
    // serde skips every `Option::is_none` member on the named side; the
    // numeric struct reader synthesizes `null`, so the projection restores
    // absence (a present null in USER data is untouched, above).
    const reply = batchRoot({ 0: { entries: [{ key: 1, value: [] }] } });
    const results = (decodeDbReply(reply, expectationsOf({ r: {} }))['response'] as {
      results: Record<string, Record<string, unknown>>;
    }).results;
    const projected = results['r'];
    expect(projected?.['records']).toEqual([]);
    expect(projected !== undefined && 'value' in projected).toBe(false);
    expect(projected !== undefined && 'pagination' in projected).toBe(false);
    expect(projected !== undefined && 'transaction' in projected).toBe(false);
  });

  // Member 6 (the former `interner_delta`) is retired: a frame carrying it is
  // refused, so the named form's empty default is what must not leak out.
  it('an_absent_interner_delta_and_transaction_are_dropped', () => {
    const reply = bytesOf({
      entries: [{
        key: 3,
        value: {
          entries: [{
            key: 0,
            value: {
              entries: [
                { key: 0, value: 1 },
                { key: 1, value: { entries: [] } },
                { key: 2, value: [] },
                { key: 4, value: 5 },
              ],
            },
          }],
        },
      }],
    });
    const response = decodeDbReply(reply, undefined)['response'] as Record<string, unknown>;
    // Actual (the member list after projection) vs expected (absent).
    expect(Object.keys(response).sort()).toEqual(['execution_plan', 'execution_time_us', 'id', 'results']);
  });

  it('a_visibility_state_is_projected_to_its_serde_tag', () => {
    // `VisibilityState` is internally tagged `state` in the public contract
    // (`validateTransactionVisibility` reads `.state`); the numeric decode
    // yields the discriminated `variant` object, so the projection restores
    // the tag. Root id 1 = `visibility_observed`, fields {0: version,
    // 1: visibility}; visibility id 1 = `pending` {0,1,2}.
    const reply = bytesOf({
      entries: [{
        key: 1,
        value: {
          entries: [
            { key: 0, value: 7 },
            {
              key: 1,
              value: {
                entries: [{
                  key: 1,
                  value: {
                    entries: [
                      { key: 0, value: 8 },
                      { key: 1, value: 9 },
                      // `VisibilityPendingReason` is a UNIT enum on the
                      // wire: the bare declaration index (0 = timeout).
                      { key: 2, value: 0 },
                    ],
                  },
                }],
              },
            },
          ],
        },
      }],
    });
    expect(decodeDbReply(reply, undefined)).toEqual({
      kind: 'visibility_observed',
      version: 7,
      visibility: { state: 'pending', visible_through: 8n, blocking_version: 9n, reason: 'timeout' },
    });
  });

  it('a_ddl_state_is_projected_to_its_external_tag', () => {
    // `DdlOpState` is EXTERNALLY tagged: `{variant:"succeeded",…}` becomes
    // `{succeeded:{…}}`, the single-key form `normalizeTokenDdlState` reads.
    expect(projectExternalEnum({ variant: 'succeeded', finished_at_millis: 5 }))
      .toEqual({ succeeded: { finished_at_millis: 5 } });
    expect(projectExternalEnum('in_progress')).toBe('in_progress');
    expect(projectExternalEnum({ variant: 'older_than', timestamp: 9 }))
      .toEqual({ older_than: { timestamp: 9 } });
  });

  it('a_designated_grant_slot_is_checked_and_projected', () => {
    // Grant union id 9 `{active, sources_count, sub}` at the designated
    // alias: the strict slot reader checks it against the request's
    // expectation and the public result value is the typed numeric grant.
    const grant: WireValue = {
      entries: [
        { key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1 }, { key: 2, value: 7 }] } },
      ],
    };
    const reply = batchRoot({ 0: resultCarrier([], grant) });
    // One subscribe source at slot 0 (the shared per-body assignment).
    const expectations = deriveGrantExpectations({ queries: { a: { subscribe: [{}] } } });
    const decoded = decodeDbReply(reply, expectations);
    const results = (decoded['response'] as { results: Record<string, { value?: unknown }> }).results;
    expect(results['a']?.value).toEqual({ subscriptionGrant: true, sourcesCount: 1n, sub: 7 });
    const checked = takeCheckedGrants(decoded['response'] as object);
    expect(checked?.get('a')).toEqual({
      kind: 'subscribe',
      // `SubscribeGrant` carries the wire marker field itself
      // (`adapters/impl/c4k/subscription/grant.ts`: `subscriptionGrant: true`).
      grant: { subscriptionGrant: true, sourcesCount: 1n, sub: 7 },
      sub: 7,
    });
  });

  it('a_designated_grant_slot_projects_repository_identity_and_keeps_bigint', () => {
    const grant: WireValue = {
      entries: [
        { key: 9, value: { entries: [
          { key: 0, value: true },
          { key: 1, value: 1 },
          { key: 2, value: 7 },
          { key: 4, value: 'opaque-lineage' },
          { key: 5, value: 9007199254740993n },
        ] } },
      ],
    };
    const reply = batchRoot({ 0: resultCarrier([], grant) });
    const decoded = decodeDbReply(reply, deriveGrantExpectations({ queries: { a: { subscribe: [{}] } } }));
    const response = decoded['response'] as { results: Record<string, { value?: unknown }> };
    expect(response.results['a']?.value).toEqual({
      subscriptionGrant: true,
      sourcesCount: 1n,
      sub: 7,
      lineageId: 'opaque-lineage',
      historyEpoch: 9007199254740993n,
    });
    const value = response.results['a']?.value as Record<string, unknown>;
    expect((value as Record<symbol, unknown>)[Symbol.for('shamir.bigintMembers')]).toEqual(['historyEpoch']);
  });

  it('a_sources_count_mismatch_refuses_the_reply', () => {
    const grant: WireValue = {
      entries: [
        { key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1 }, { key: 2, value: 7 }] } },
      ],
    };
    const reply = batchRoot({ 0: resultCarrier([], grant) });
    // Two subscribe sources at slot 0: the count mismatch is the refusal.
    const expectations = deriveGrantExpectations({ queries: { a: { subscribe: [{}, {}] } } });
    expect(() => decodeDbReply(reply, expectations)).toThrow(/does not match the executed op|mismatch/);
  });

  it('an_unknown_execution_plan_slot_refuses_the_reply', () => {
    // Three ops = slots 0..2; a plan row with slot 7 echoes a slot the
    // request never had (a skipped op still owns its slot).
    const reply = batchReply([
      { key: 0, value: 1 },
      { key: 1, value: { entries: [] } },
      { key: 2, value: [[7]] },
      { key: 4, value: 5 },
    ]);
    const expectations = expectationsOf({ a: {}, b: {}, c: {} });
    expect(() => decodeDbReply(reply, expectations)).toThrow(
      new RegExp('numeric dial: the reply execution_plan references operation slot 7 but the request has 3 operations'),
    );
  });

  it('an_unknown_outer_edge_provenance_key_refuses_the_reply', () => {
    const reply = batchReply([
      { key: 0, value: 1 },
      { key: 1, value: { entries: [] } },
      { key: 2, value: [] },
      { key: 3, value: { entries: [{ key: 7, value: { entries: [] } }] } },
      { key: 4, value: 5 },
    ]);
    const expectations = expectationsOf({ a: {}, b: {}, c: {} });
    expect(() => decodeDbReply(reply, expectations)).toThrow(
      new RegExp('numeric dial: the reply edge_provenance key references operation slot 7 but the request has 3 operations'),
    );
  });

  it('an_unknown_inner_edge_provenance_dependency_key_refuses_the_reply', () => {
    // Slot 0 is known (outer), its dependency map references slot 7 (inner).
    const reply = batchReply([
      { key: 0, value: 1 },
      { key: 1, value: { entries: [] } },
      { key: 2, value: [] },
      { key: 3, value: { entries: [{ key: 0, value: { entries: [{ key: 7, value: 0 }] } }] } },
      { key: 4, value: 5 },
    ]);
    const expectations = expectationsOf({ a: {}, b: {}, c: {} });
    expect(() => decodeDbReply(reply, expectations)).toThrow(
      new RegExp('numeric dial: the reply edge_provenance dependency references operation slot 7 but the request has 3 operations'),
    );
  });

  it('an_unknown_decimal_result_key_refuses_the_reply', () => {
    const reply = batchReply([
      { key: 0, value: 1 },
      { key: 1, value: { entries: [{ key: 7, value: { entries: [{ key: 1, value: [] }] } }] } },
      { key: 2, value: [] },
      { key: 4, value: 5 },
    ]);
    const expectations = expectationsOf({ a: {}, b: {}, c: {} });
    expect(() => decodeDbReply(reply, expectations)).toThrow(
      new RegExp('numeric dial: the reply results carry an unexpected operation slot 7 but the request has 3 operations'),
    );
  });

  it('a_skipped_op_is_accepted_and_results_remap_to_aliases', () => {
    // Three ops, but only slot 0 returns a result (b/c skipped by
    // `return_result`/`when`): a subset of the request's slots is VALID.
    const reply = batchRoot({ 0: resultCarrier([], { entries: [] }) });
    const decoded = decodeDbReply(reply, expectationsOf({ a: {}, b: {}, c: {} }));
    const results = (decoded['response'] as { results: Record<string, unknown> }).results;
    expect(Object.keys(results).sort()).toEqual(['a']);
    expect(results['a']).toBeDefined();
  });

  it('a_tx_opened_keeps_optional_timing_members_as_exact_bigints', () => {
    const response = projectDbReply({
      kind: 'tx_opened',
      tx_handle: 5,
      snapshot_version: 1,
      isolation: 'snapshot',
      idle_timeout_secs: 30,
      lifetime_secs: 9007199254740993n,
    });
    expect(response).toEqual({
      kind: 'tx_opened',
      tx_handle: 5,
      snapshot_version: 1n,
      isolation: 'snapshot',
      idle_timeout_secs: 30n,
      lifetime_secs: 9007199254740993n,
    });
  });

  it('a_legacy_tx_opened_keeps_absent_optional_timing_members_absent', () => {
    expect(projectDbReply({
      kind: 'tx_opened', tx_handle: 5, snapshot_version: 1, isolation: 'snapshot',
    })).toEqual({ kind: 'tx_opened', tx_handle: 5, snapshot_version: 1n, isolation: 'snapshot' });
    expect(projectDbReply({
      kind: 'tx_opened', tx_handle: 5, snapshot_version: 1, isolation: 'snapshot',
      idle_timeout_secs: null, lifetime_secs: null,
    })).toEqual({ kind: 'tx_opened', tx_handle: 5, snapshot_version: 1n, isolation: 'snapshot' });
  });

  it('a_transaction_info_folds_numeric_wire_fault_reason_and_error', () => {
    expect(projectTransactionInfo({
      tx_id: 7,
      status: 'aborted',
      reason: { code: 34 },
      materialized: false,
    })).toEqual({
      tx_id: 7n,
      status: 'aborted',
      reason: 'cursor_expired',
      materialized: false,
    });
    expect(projectTransactionInfo({
      tx_id: 7,
      status: 'aborted',
      reason: { code: 2, repo: 0 },
      materialized: false,
    })).toMatchObject({
      tx_id: 7n,
      status: 'aborted',
      reason: 'dictionary_mismatch',
      materialized: false,
    });
    const marked = projectTransactionInfo({
      tx_id: 7,
      status: 'aborted',
      reason: { code: 2, repo: 0 },
      materialized: false,
    }) as Record<symbol, unknown>;
    expect(marked[Symbol.for('shamir.dictionaryFenceRepo')]).toBe(0);
    expect(projectTransactionInfo({
      tx_id: 7,
      status: 'committed',
      error: { code: 14 },
      materialized: true,
      visibility: {
        variant: 'pending',
        visible_through: 3,
        blocking_version: 4,
        reason: 'timeout',
      },
    })).toEqual({
      tx_id: 7n,
      status: 'committed',
      error: 'wal_durability',
      materialized: true,
      visibility: {
        state: 'pending',
        visible_through: 3n,
        blocking_version: 4n,
        reason: 'timeout',
      },
    });
  });

  it('a_batch_reply_projects_the_implicit_commit_receipt_fault', () => {
    const projected = projectDbReply({
      kind: 'batch',
      response: {
        id: 1,
        results: {
          r: {
            receipt: {
              tx_id: 7,
              status: 'committed',
              materialized: true,
              error: { code: 14 },
              visibility: {
                variant: 'pending',
                visible_through: 3,
                blocking_version: 4,
                reason: 'timeout',
              },
            },
          },
        },
        execution_plan: [],
        execution_time_us: 0,
      },
    });
    const response = projected['response'] as {
      results: { r: { receipt: { error: string } } };
    };
    expect(response.results.r.receipt.error).toBe('wal_durability');
  });
});

/** A row of the vectors the Rust codec asserts. */
function sharedRow(name: string): Uint8Array {
  const rows = JSON.parse(readFileSync(new URL(
    '../../../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
    import.meta.url,
  ), 'utf8')) as { name: string; hex: string }[];
  return Uint8Array.from(Buffer.from(rows.find((row) => row.name === name)!.hex, 'hex'));
}

describe('members the server skips stay absent', () => {
  it('an activity page without continuation or session handle passes the strict decoder', () => {
    const reply = decodeDbReply(sharedRow('dbresponse-activity-page-request-row'));
    expect(decodeActivityPage(reply['page'])).toEqual({
      rows: [{
        kind: 'request', request_exec_id: 5n, user: 'a', db: 'app', op_kind: 'read',
        state: 'waiting_lock', elapsed_ns: 9n,
      }],
    });
  });

  it('pagination and explain carry only the members that were sent', () => {
    const reply = projectDbReply({
      kind: 'cursor_page', cursor_id: 1, has_more: false,
      page: {
        records: [],
        pagination: { total_count: null, current_page: null, has_next: false, has_prev: false },
        explain: { plan_type: 'FullScan', index_used: null, estimated_rows: null },
      },
    });
    expect(reply['page']).toEqual({
      records: [],
      pagination: { has_next: false, has_prev: false },
      explain: { plan_type: 'FullScan' },
    });
  });
});

describe('the log, the audit log and the metrics of the server', () => {
  const T = 1_700_000_000_000_000_000n;

  it('a page of the ring has identities and times as bigint and lacks what is absent', () => {
    const reply = decodeDbReply(sharedRow('dbresponse-read-log-ring'));
    expect(reply['records']).toStrictEqual([
      {
        seq: 4097n, time_ns: T + 1n, level: 'warn', target: 'shamir_server::boot',
        message: 'listener refused port=8443', truncated: false,
      },
      { seq: 4098n, time_ns: T + 2n, level: 'error', target: 'shamir_server', message: 'x...[truncated]', truncated: true },
    ]);
    expect(reply).toMatchObject({
      kind: 'read_log', continuation: 'AQID', ring_id: (1n << 64n) - 1n, lost: 3, restarted: true, bytes_read: 0,
      truncated: false,
    });
    expect(reply).not.toHaveProperty('file_change');
    // Only the later line fits: no continuation leads to the earlier one.
    expect(decodeDbReply(sharedRow('dbresponse-read-log-truncated'))).toMatchObject({
      records: [{ seq: 4098n }], continuation: 'AQID', truncated: true,
    });
  });

  it('a page of the file has offsets and neither a continuation nor a ring at its beginning', () => {
    const reply = decodeDbReply(sharedRow('dbresponse-read-log-file'));
    expect(reply['records']).toStrictEqual([
      { offset: 5_000_000_000n, time_ns: T + 3n, level: 'info', target: 'shamir_tx', message: 'opened', truncated: false },
    ]);
    expect(reply).toMatchObject({ damaged_lines: 1, too_long_lines: 2, bytes_read: 65_537 });
    expect(reply).not.toHaveProperty('continuation');
    expect(reply).not.toHaveProperty('ring_id');
    expect(decodeDbReply(sharedRow('dbresponse-read-log-rotated'))).toMatchObject({ records: [], file_change: 'rotated' });
  });

  it('an audit record has its details as the value they hold', () => {
    expect(decodeDbReply(sharedRow('dbresponse-read-audit'))).toStrictEqual({
      kind: 'read_audit',
      records: [
        {
          seq: 7n, time_ns: T + 4n, event: 'alter_repo', transport: 'tcp', user: 'alice', ip_subnet: '192.0.2.0/24',
          session_id_prefix: Uint8Array.of(1, 2, 3, 4, 5, 6, 7, 8), result: 'ok', details: { db: 'app', repo: 'main' },
        },
        {
          seq: 6n, time_ns: T, event: 'restore', transport: 'offline', user: '', ip_subnet: '',
          session_id_prefix: new Uint8Array(), result: 'ok', details: null,
        },
      ],
      continuation: 'AQID',
      damaged_lines: 1,
      too_long_lines: 2,
      damaged_files: ['audit.log'],
      unreadable_files: ['audit.log.00000000000000000001'],
      bytes_read: 4096,
    });
  });

  it('samples have a tagged value and only the lists that hold something', () => {
    expect(decodeDbReply(sharedRow('dbresponse-server-metrics'))).toStrictEqual({
      kind: 'server_metrics',
      samples: [
        {
          name: 'shamir_requests_total', labels: [{ name: 'op', value: 'read' }, { name: 'result', value: 'ok' }],
          kind: 'counter', value: { counter: 1_099_511_627_776 },
        },
        {
          name: 'shamir_wait_ms', labels: [], kind: 'histogram',
          buckets: [{ upper_bound: 0.5, count: 1 }, { count: 2 }], sum: 1.25, count: 2,
        },
        {
          name: 'shamir_wait_summary', labels: [], kind: 'summary', sum: 1.25, count: 2,
          quantiles: [{ quantile: 0.5, value: 0.25 }, { quantile: 0.99, value: 1 }],
        },
        { name: 'shamir_wal_lag', labels: [], kind: 'gauge', value: { gauge: -0.5 } },
      ],
      total: 9,
      truncated: true,
    });
  });

  it.each(['dbresponse-read-log-ring', 'dbresponse-read-audit', 'dbresponse-server-metrics'])(
    '%s: members of a newer server are passed over at every depth',
    (name) => {
      const newer = `${name.replace(/-ring$/, '')}-nested-unknown-member`;
      expect(decodeDbReply(sharedRow(newer))).toStrictEqual(decodeDbReply(sharedRow(name)));
    },
  );

  it('a gauge may be infinite or no number', () => {
    // By hand, because the writer refuses both: one gauge `g` without labels.
    const gauge = (...bits: number[]): unknown => decodeDbReply(Uint8Array.of(
      0x81, 0x25, 0x83, 0x00, 0x91, 0x84, 0x00, 0xa1, 0x67, 0x01, 0x90, 0x02, 0x01, 0x03, 0x81, 0x01, 0xcb,
      ...bits, 0, 0, 0, 0, 0, 0, 0x01, 0x01, 0x02, 0xc2,
    ))['samples'];
    expect(gauge(0x7f, 0xf0)).toStrictEqual([{ name: 'g', labels: [], kind: 'gauge', value: { gauge: Infinity } }]);
    expect(gauge(0x7f, 0xf8)).toStrictEqual([{ name: 'g', labels: [], kind: 'gauge', value: { gauge: NaN } }]);
  });

  it('details keep a large integer and refuse what has no plain form', () => {
    const detailsOf = (details: Uint8Array): unknown => {
      const reply = projectDbReply({ kind: 'read_audit', records: [{ seq: 1, time_ns: 2, details }] });
      return (reply['records'] as { details: unknown }[])[0]!.details;
    };
    const handle = (1n << 64n) - 1n;
    expect(detailsOf(bytesOf({
      entries: [
        { key: 'target', value: handle },
        { key: 'ratio', value: { f32: 0.5 } },
        { key: '__proto__', value: [1, null, { entries: [] }] },
      ],
    }))).toStrictEqual(Object.fromEntries([['target', handle], ['ratio', 0.5], ['__proto__', [1, null, {}]]]));
    expect(() => detailsOf(bytesOf({ entries: [{ key: 1, value: 2 }] }))).toThrow('texts for keys');
    expect(() => detailsOf(Uint8Array.of(0x01, 0x02))).toThrow('trailing bytes');
  });
});

describe('a subscribe or unsubscribe whose result is not returned', () => {
  const queries = { a: { subscribe: [{}] }, u: { unsubscribe: 7 } };

  it('is accepted when the reply leaves it out', () => {
    const decoded = decodeDbReply(batchRoot({}), deriveGrantExpectations({ queries }));
    expect((decoded['response'] as { results: object }).results).toEqual({});
    expect(takeCheckedGrants(decoded['response'] as object)?.size).toBe(0);
  });

  it('is not designated with return_result false', () => {
    const hidden = { a: { subscribe: [{}], return_result: false } };
    expect(deriveGrantExpectations({ queries: hidden }).size).toBe(0);
  });

  it('is accepted when skipped by when', () => {
    // `{1: [], 4: none, 6: skipped}` — the value slot is absent.
    const skipped: WireValue = { entries: [{ key: 1, value: [] }, { key: 6, value: true }] };
    const decoded = decodeDbReply(batchRoot({ 0: skipped }), deriveGrantExpectations({ queries }));
    const results = (decoded['response'] as { results: Record<string, { skipped?: boolean }> }).results;
    expect(results['a']?.skipped).toBe(true);
    expect(takeCheckedGrants(decoded['response'] as object)?.size).toBe(0);
  });
});

describe('future replies', () => {
  const vectors = readFileSync(
    new URL('../../../../../../../../../../../../docs/guide-docs/client-server-protocol-spec/future-replies.txt', import.meta.url),
    'utf8',
  ).split('\n').filter((line) => line !== '' && !line.startsWith('#'));

  it('unknown top-level future fault keeps its wire number', () => {
    const [, hex, code] = vectors.find((line) => line.startsWith('unknown_code\t'))!.trim().split('\t');
    const body = Uint8Array.from(hex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    expect(decodeDbReply(body)).toEqual({ kind: 'error', code });
    expect(code).toBe('unknown_fault(65535)');
  });

  it('known error codes keep malformed optional members as decode failures', () => {
    expect(() => decodeDbReply(Uint8Array.from([0x81, 0x0e, 0x82, 0x00, 0x0a, 0x02, 0xc2]))).toThrow();
  });
  it('keeps the code of every future error reply', () => {
    for (const line of vectors.filter((row) => !row.split('\t')[2]?.startsWith('success:') && !row.split('\t')[2]?.startsWith('push:'))) {
      const [name, hex, code] = line.trim().split('\t');
      const body = Uint8Array.from(hex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
      expect(decodeDbReply(body)).toMatchObject({ kind: 'error', code });
      expect(name).toBeTruthy();
    }
  });

  it('a_tx_opened_skips_unknown_trailing_reply_fields', () => {
    const [, hex] = vectors.find((line) => line.startsWith('future_tx_opened\t'))!.trim().split('\t');
    const body = Uint8Array.from(hex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    expect(decodeDbReply(body)).toEqual({
      kind: 'tx_opened',
      tx_handle: 5,
      snapshot_version: 9n,
      isolation: 'snapshot',
      idle_timeout_secs: 30n,
      lifetime_secs: 300n,
    });
  });
  it('future_subscribe_grant_keeps_identity_and_skips_unknown_fields', () => {
    const [, hex] = vectors.find((line) => line.startsWith('future_subscribe_grant\t'))!.trim().split('\t');
    const body = Uint8Array.from(hex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    const decoded = decodeDbReply(body, deriveGrantExpectations({ queries: { a: { subscribe: [{}] } } }));
    const results = (decoded['response'] as { results: Record<string, { value: unknown }> }).results;
    expect(results['a']?.value).toEqual({
      subscriptionGrant: true,
      sourcesCount: 1n,
      sub: 7,
      lineageId: '00112233445566778899aabbccddeeff',
      historyEpoch: 9n,
    });
  });

  it('future_tx_committed_preserves_unknown_abort_fault', () => {
    const [, hex] = vectors.find((line) => line.startsWith('future_tx_aborted_unknown_fault\t'))!.trim().split('\t');
    const body = Uint8Array.from(hex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    expect(decodeDbReply(body)).toMatchObject({
      kind: 'tx_committed',
      transaction: { status: 'aborted', reason: { code: 'unknown_fault(65535)' } },
    });
  });
  it('future_subscription_fault_vectors_preserve_unknown_code_and_number', () => {
    const [, grantHex] = vectors.find((line) => line.startsWith('future_subscribe_refused_unknown_fault\t'))!.trim().split('\t');
    const grantBody = Uint8Array.from(grantHex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    const refused = decodeDbReply(grantBody, deriveGrantExpectations({ queries: { a: { subscribe: [{}] } } }));
    const grants = (refused['response'] as { results: Record<string, { value: { error: { code: unknown } } }> }).results;
    expect(grants['a']?.value.error.code).toBe('unknown_fault(65535)');

    const [, pushHex] = vectors.find((line) => line.startsWith('future_push_unknown_fault\t'))!.trim().split('\t');
    const pushBody = Uint8Array.from(pushHex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    const push = decodePush(pushBody);
    expect(push.kind).toBe('event');
    const inner = decodeSubscriptionData(push.data!);
    expect(inner).toMatchObject({
      variant: 'reactive-error',
      error: { code: 10, faults: [{ code: 'unknown_fault(65535)' }] },
    });
  });

  it('a_changes_since_skips_unknown_trailing_reply_fields', () => {
    const [, hex] = vectors.find((line) => line.startsWith('future_changes_since\t'))!.trim().split('\t');
    const body = Uint8Array.from(hex!.match(/../g)!, (pair) => Number.parseInt(pair, 16));
    const decoded = decodeDbReply(body);
    const results = (decoded['response'] as { results: Record<string, { records: unknown[] }> }).results;
    expect(results['0']?.records[0]).toEqual({
      typedReply: 4,
      changes_since: 7,
      events: [],
      gap_at: null,
      visible_through: 8,
      lineage_id: '00112233445566778899aabbccddeeff',
      history_epoch: 9n,
    });
  });
});
