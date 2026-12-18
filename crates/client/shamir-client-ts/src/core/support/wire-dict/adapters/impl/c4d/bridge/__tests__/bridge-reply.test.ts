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

import { describe, expect, it } from 'vitest';
import type { WireValue } from '../../../../../primitives/reader.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import { decodeDbReply, deriveGrantExpectations, takeCheckedGrants } from '../db-bridge.js';
import { projectExternalEnum } from '../project-result.js';

function bytesOf(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

/** One numeric QueryResult carrier `{1: records, 4: value}`. */
function resultCarrier(records: WireValue[], value: WireValue): WireValue {
  return { entries: [{ key: 1, value: records }, { key: 4, value }] };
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
              { key: 1, value: { entries: Object.entries(results).map(([alias, item]) => ({ key: alias, value: item })) } },
              { key: 2, value: [] },
              { key: 4, value: 5 },
            ],
          },
        }],
      },
    }],
  });
}

describe('numeric dial bridge: reply projection', () => {
  it('a_bare_unsigned_unit_reply_decodes', () => {
    // `pong` = root id 0, `api_token_revoked` = 9, `change_password_ok` = 21,
    // all BARE unsigned (the canonical DB root grammar for a unit variant).
    expect(decodeDbReply(bytesOf(0), undefined)).toEqual({ kind: 'pong' });
    expect(decodeDbReply(bytesOf(9), undefined)).toEqual({ kind: 'api_token_revoked' });
    expect(decodeDbReply(bytesOf(21), undefined)).toEqual({ kind: 'change_password_ok' });
  });

  it('a_named_body_is_refused_fail_closed', () => {
    const named = bytesOf({ entries: [{ key: 'kind', value: 'batch' }] });
    expect(() => decodeDbReply(named, undefined)).toThrow(/named reply to a numeric request is refused/);
  });

  it('records_and_value_project_to_public_data', () => {
    const reply = batchRoot({
      0: resultCarrier(
        [{ entries: [{ key: 'a', value: 1 }, { key: 'name', value: 'x' }] }],
        { entries: [{ key: 'total', value: 7 }] },
      ),
    });
    const decoded = decodeDbReply(reply, expectationsOf({ r: {} }));
    const results = (decoded['response'] as { results: Record<string, Record<string, unknown>> }).results;
    // A row is the user's OWN fields; a value map is not `{entries:[…]}`.
    expect(results['r']?.['records']).toEqual([{ a: 1, name: 'x' }]);
    expect(results['r']?.['value']).toEqual({ total: 7 });
  });

  it('a_user_field_named_entries_and_types_bin_nil_and_big_survive', () => {
    const reply = batchRoot({
      0: resultCarrier([{
        entries: [
          { key: 'entries', value: [{ entries: [{ key: 'variant', value: 'op' }] }] },
          { key: 'blob', value: new Uint8Array([1, 2]) },
          { key: 'gone', value: null },
          { key: 'big', value: '18446744073709551615' },
        ],
      }], { entries: [] }),
    });
    const results = (decodeDbReply(reply, expectationsOf({ r: {} }))['response'] as {
      results: Record<string, { records: readonly Record<string, unknown>[] }>;
    }).results;
    const row = results['r']?.records[0];
    // The wrapper is never confused with data: a field literally named
    // `entries` keeps its own array, and the inner map is projected.
    expect(row?.['entries']).toEqual([{ variant: 'op' }]);
    expect(row?.['blob']).toBeInstanceOf(Uint8Array);
    expect(row?.['gone']).toBeNull(); // an explicit user nil stays null
    expect(row?.['big']).toBe('18446744073709551615'); // Rust `Value::Big` text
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

  it('a_empty_interner_delta_and_absent_transaction_are_dropped', () => {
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
                { key: 6, value: { entries: [] } },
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
      visibility: { state: 'pending', visible_through: 8, blocking_version: 9, reason: 'timeout' },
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
    // expectation and the projection emits the legacy named map.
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
    expect(results['a']?.value).toEqual({ subscription_grant: true, sources_count: 1n, sub: 7 });
    const checked = takeCheckedGrants(decoded['response'] as object);
    expect(checked?.get('a')).toEqual({
      kind: 'subscribe',
      // `SubscribeGrant` carries the wire marker field itself
      // (`adapters/impl/c4k/subscription/grant.ts`: `subscriptionGrant: true`).
      grant: { subscriptionGrant: true, sourcesCount: 1n, sub: 7 },
      sub: 7,
    });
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
});
