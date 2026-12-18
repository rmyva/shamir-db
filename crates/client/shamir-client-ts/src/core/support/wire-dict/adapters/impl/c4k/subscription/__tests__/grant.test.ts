/**
 * Grant union oracles — every literal is copied verbatim from the
 * frozen lane-1 Rust vectors (`crates/query/shamir-query-types/src/ops/
 * subscription_wire/tests/grant_tests.rs` / `refusal_tests.rs`), each
 * named by its source test, and was re-verified with a throwaway
 * stdlib decoder before being committed here. Expected bytes are never
 * produced by the code under test.
 */

import { describe, expect, it } from 'vitest';
import {
  UNSUBSCRIBE_GRANT_TAG,
  decodeGrant,
  encodeGrant,
  namedGrantFromValue,
} from '../grant.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// grant_tests.rs GRANT_MARKER_HEX — §2 row "Grant marker": {9: {0: true, 1: 1}}
const GRANT_MARKER_HEX = '81098200c30101';
// grant_tests.rs GRANT_ACTIVE_HEX — §2 row "active (n=1, sub=7)"
const GRANT_ACTIVE_HEX = '81098300c301010207';
// grant_tests.rs GRANT_CAP_FAULT_HEX — §2 row "refused cap=1": the typed
// fault is the NUMERIC WireFault {0: code 10 = Internal}, never prose.
const GRANT_CAP_FAULT_HEX = '81098300c301010381000a';
const CAP_FAULT = { code: 10 };
// grant_tests.rs UNSUBSCRIBE_GRANT_HEX — §2 row "unsubscribe 7"
const UNSUBSCRIBE_GRANT_HEX = '810a8200c30107';
// grant_tests.rs UNSUBSCRIBE_MAX_HEX — u64::MAX as an unsigned `cf`
const UNSUBSCRIBE_MAX_HEX = '810a8200c301cfffffffffffffffff';
// grant_tests.rs NAMED_GRANT_HEX — §1 legacy named twin (refused here)
const NAMED_GRANT_HEX = '82b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401';

describe('subscription grant union (tags 9/10)', () => {
  it('grant_marker_decodes (grant_tests.rs)', () => {
    const value = decodeGrant(hex(GRANT_MARKER_HEX));
    expect(value.tag).toBe(9);
    if (value.tag !== 9) return;
    expect(value.grant.subscriptionGrant).toBe(true);
    expect(value.grant.sourcesCount).toBe(1n);
    expect(value.grant.sub).toBeUndefined();
    expect(value.grant.error).toBeUndefined();
  });

  it('grant_active_decodes_with_sub (grant_tests.rs)', () => {
    const value = decodeGrant(hex(GRANT_ACTIVE_HEX));
    if (value.tag !== 9) throw new Error('expected tag 9');
    expect(value.grant.sourcesCount).toBe(1n);
    expect(value.grant.sub).toBe(7);
    expect(value.grant.error).toBeUndefined();
    // Canonical re-encode reproduces the frozen literal exactly.
    expect(encodeGrant(value)).toEqual(hex(GRANT_ACTIVE_HEX));
  });

  it('grant_cap_refusal_decodes (grant_tests.rs)', () => {
    const value = decodeGrant(hex(GRANT_CAP_FAULT_HEX));
    if (value.tag !== 9) throw new Error('expected tag 9');
    expect(value.grant.sourcesCount).toBe(1n);
    expect(value.grant.sub).toBeUndefined();
    expect(value.grant.error).toEqual(CAP_FAULT);
    expect(encodeGrant(value)).toEqual(hex(GRANT_CAP_FAULT_HEX));
  });

  it('unsubscribe_grants_decode_with_unsigned_ids (grant_tests.rs)', () => {
    const value = decodeGrant(hex(UNSUBSCRIBE_GRANT_HEX));
    expect(value.tag).toBe(UNSUBSCRIBE_GRANT_TAG);
    if (value.tag !== 10) return;
    expect(value.grant.subId).toBe(7);
    const max = decodeGrant(hex(UNSUBSCRIBE_MAX_HEX));
    if (max.tag !== 10) throw new Error('expected tag 10');
    expect(max.grant.subId).toBe(0xffff_ffff_ffff_ffffn);
    expect(encodeGrant(max)).toEqual(hex(UNSUBSCRIBE_MAX_HEX));
  });

  // refusal_tests.rs grant_tag_rules_are_enforced
  it('refuses wrong/forbidden/mixed tags', () => {
    expect(() => decodeGrant(hex('81088200c30101'))).toThrow(); // tag 8 at the slot
    expect(() => decodeGrant(hex('81038200c30101'))).toThrow(); // record-only id 3
    expect(() => decodeGrant(hex('810b8200c30107'))).toThrow(); // unknown tag 11
    expect(() => decodeGrant(hex('82098200c301010a8200c30107'))).toThrow(); // two union entries
    expect(() => decodeGrant(hex('81090285'))).toThrow(); // unknown field id
  });

  // refusal_tests.rs grant_payload_rules_are_enforced
  it('refuses false marker, sub+error, missing sub_id, duplicate ids, trailing bytes', () => {
    expect(() => decodeGrant(hex('81098200c20101'))).toThrow(); // false marker
    expect(() => decodeGrant(hex('81098400c30101020703d92d00'))).toThrow(); // sub + error
    expect(() => decodeGrant(hex('810a8100c3'))).toThrow(); // missing sub_id
    expect(() => decodeGrant(hex('81098300c3010000c3'))).toThrow(); // duplicate field 0
    const trailing = new Uint8Array([...hex(UNSUBSCRIBE_GRANT_HEX), 0x00]);
    expect(() => decodeGrant(trailing)).toThrow(/trailing/i);
  });

  // refusal_tests.rs signed_and_imprecise_ids_are_refused
  it('refuses signed and imprecise ids', () => {
    expect(() => decodeGrant(hex('810a8200c301d007'))).toThrow(); // signed sub_id
    expect(() => decodeGrant(hex('810a8200c301cb4010000000000000'))).toThrow(); // float
  });

  // refusal_tests.rs named_metadata_at_numeric_slots_is_refused
  it('refuses the named grant substitute at the numeric slot', () => {
    expect(() => decodeGrant(hex(NAMED_GRANT_HEX))).toThrow();
  });

  // refusal_tests.rs data_lookalike_never_registers + context_tests.rs
  it('data lookalikes never decode as grants', () => {
    expect(() => decodeGrant(hex('81a373756207'))).toThrow(); // {"sub":7}
    expect(() => decodeGrant(hex('81a130a178'))).toThrow(); // {"0":"x"}
    expect(() => decodeGrant(hex('80'))).toThrow(); // empty Call value
  });

  // refusal_tests.rs named_response_control_bytes_are_not_a_grant
  it('named response control bytes are not a grant', () => {
    expect(() => decodeGrant(hex('82a372696401a474797065a4706f6e67'))).toThrow();
  });

  it('accepts a wider unsigned marker (no shortest-form requirement)', () => {
    // refusal_tests "wider marker" control, mirror of the push `cc` case.
    // The wide union tag rides the ENVELOPE key site (`81 cc 09 82 …`), the
    // wide form of the shared `subresultvalue-grant-marker` row
    // (`81 09 82 00 c3 01 01`).
    const value = decodeGrant(hex('81cc098200c30101'));
    if (value.tag !== 9) throw new Error('expected tag 9');
    expect(value.grant.subscriptionGrant).toBe(true);
  });
});

describe('named legacy grant projection (namedGrantFromValue)', () => {
  it('accepts the strict named grant shape with an exact sub', () => {
    expect(
      namedGrantFromValue({ subscription_grant: true, sources_count: 1, sub: 7 }),
    ).toEqual({ grant: 'subscribe', sourcesCount: 1, sub: 7 });
    expect(
      namedGrantFromValue({
        subscription_grant: true,
        sources_count: 1,
        sub: 9007199254740993n,
      })?.sub,
    ).toBe(9007199254740993n);
    expect(
      namedGrantFromValue({
        subscription_grant: true,
        sources_count: 1,
        error: CAP_FAULT,
      })?.error,
    ).toEqual(CAP_FAULT);
  });

  it('refuses lookalikes: row data, extra keys, wrong marker, imprecise ids', () => {
    expect(namedGrantFromValue({ sub: 7 })).toBeUndefined();
    expect(namedGrantFromValue({ subscription_grant: true, sub: 7 })).toBeUndefined();
    expect(namedGrantFromValue({ subscription_grant: false, sources_count: 1 })).toBeUndefined();
    expect(namedGrantFromValue({ subscription_grant: true, sources_count: 1.5 })).toBeUndefined();
    expect(namedGrantFromValue({ subscription_grant: true, sources_count: 1, extra: 1 })).toBeUndefined();
    expect(namedGrantFromValue(null)).toBeUndefined();
    expect(namedGrantFromValue(new Uint8Array([1]))).toBeUndefined();
    expect(namedGrantFromValue('users')).toBeUndefined();
  });
});
