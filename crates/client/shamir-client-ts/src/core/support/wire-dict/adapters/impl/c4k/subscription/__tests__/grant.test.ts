/**
 * Grant union oracles — every literal is copied verbatim from the
 * frozen lane-1 Rust vectors (`crates/query/shamir-query-types/src/ops/
 * subscription_wire/tests/grant_tests.rs` / `refusal_tests.rs`), each
 * named by its source test, and was re-verified with a throwaway
 * stdlib decoder before being committed here. Expected bytes are never
 * produced by the code under test.
 */

import { describe, expect, it } from 'vitest';
import { StrictReader } from '../../../../../primitives/reader.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import {
  UNSUBSCRIBE_GRANT_TAG,
  decodeGrant,
  encodeGrant,
  readWireFault,
  writeWireFault,
} from '../grant.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// grant_tests.rs GRANT_INCOMPLETE_HEX — §2 incomplete marker-only shape:
// {9: {0: true, 1: 1}} is REFUSED (SubscribeGrant::validate needs sub or error)
const GRANT_INCOMPLETE_HEX = '81098200c30101';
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
  it('incomplete_grant_marker_is_refused (grant_tests.rs)', () => {
    // Rust golden `incomplete_grant_marker_is_refused`: the §2 marker-only
    // row {9: {0: true, 1: 1}} carries neither `sub` nor `error` —
    // `SubscribeGrant::validate` refuses it.
    expect(() => decodeGrant(hex(GRANT_INCOMPLETE_HEX))).toThrow();
  });

  it('grant_active_decodes_with_sub (grant_tests.rs)', () => {
    const value = decodeGrant(hex(GRANT_ACTIVE_HEX));
    if (value.tag !== 9) throw new Error('expected tag 9');
    expect(value.grant.sourcesCount).toBe(1n);
    expect(value.grant.sub).toBe(7);
    expect(value.grant.error).toBeUndefined();
    expect(value.grant.lineageId).toBeUndefined();
    expect(value.grant.historyEpoch).toBeUndefined();
    // Canonical re-encode reproduces the frozen literal exactly.
    expect(encodeGrant(value)).toEqual(hex(GRANT_ACTIVE_HEX));
  });

  it('round-trips optional lineage and full-width history epoch', () => {
    const lineageId = 's';
    const identity = {
      tag: 9 as const,
      grant: {
        subscriptionGrant: true as const,
        sourcesCount: 1n,
        sub: 7,
        lineageId,
        historyEpoch: 0xffff_ffff_ffff_ffffn,
      },
    };
    const bytes = encodeGrant(identity);
    expect(decodeGrant(bytes)).toEqual(identity);
    expect(encodeGrant(decodeGrant(bytes))).toEqual(bytes);
    expect(encodeGrant(identity)).toEqual(hex('81098500c30101020704a17305cfffffffffffffffff'));

    const lineageOnly = encodeGrant({
      tag: 9,
      grant: { subscriptionGrant: true, sourcesCount: 1n, sub: 7, lineageId },
    });
    const decodedLineageOnly = decodeGrant(lineageOnly);
    if (decodedLineageOnly.tag !== 9) throw new Error('expected subscribe grant');
    expect(decodedLineageOnly.grant.lineageId).toBe(lineageId);
    expect(decodedLineageOnly.grant).not.toHaveProperty('historyEpoch');

    const epochOnly = encodeGrant({
      tag: 9,
      grant: { subscriptionGrant: true, sourcesCount: 1n, sub: 7, historyEpoch: 9007199254740993n },
    });
    const decodedEpochOnly = decodeGrant(epochOnly);
    if (decodedEpochOnly.tag !== 9) throw new Error('expected subscribe grant');
    expect(decodedEpochOnly.grant.historyEpoch).toBe(9007199254740993n);
    expect(decodedEpochOnly.grant).not.toHaveProperty('lineageId');
    expect(() => encodeGrant({
      tag: 9,
      grant: { subscriptionGrant: true, sourcesCount: 1n, error: { code: 10 }, lineageId },
    })).toThrow(/refused grant/);
  });

  it('grant_cap_refusal_decodes (grant_tests.rs)', () => {
    const value = decodeGrant(hex(GRANT_CAP_FAULT_HEX));
    if (value.tag !== 9) throw new Error('expected tag 9');
    expect(value.grant.sourcesCount).toBe(1n);
    expect(value.grant.sub).toBeUndefined();
    expect(value.grant.error).toEqual(CAP_FAULT);
    expect(value.grant).not.toHaveProperty('lineageId');
    expect(value.grant).not.toHaveProperty('historyEpoch');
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
    // The grant `error` member runs the same Rust WireFault decoder, so
    // `WireFault::validate` (wire/scalars/wire_fault.rs 411-437) refuses at
    // the grant site too.
    expect(() => decodeGrant(hex('81098300c301010382000a039101'))).toThrow(); // grant error: path without repo (wire_fault.rs validate)
    expect(() => decodeGrant(hex('81098300c301010381000d'))).toThrow(); // grant error: ambiguous output 13 without op_trace and column
    // `too many leaf WireFaults` (wire_fault.rs 346/369; MAX_LEAF_FAULTS = 32
    // at 195): tag-9 union wrapper + {0: 10, 10: [33 × {0: 10}]} built
    // programmatically, same shape as the data.test.ts refusal.
    const faultBytes = hex('82000a0adc0021');
    const leaf = hex('81000a');
    const leaves = new Uint8Array(faultBytes.length + 33 * leaf.length);
    leaves.set(faultBytes, 0);
    for (let i = 0; i < 33; i += 1) leaves.set(leaf, faultBytes.length + i * leaf.length);
    const grantError = new Uint8Array([...hex('81098300c3010103'), ...leaves]);
    expect(() => decodeGrant(grantError)).toThrow(); // grant error: more than 32 leaf faults (wire_fault.rs MAX_LEAF_FAULTS)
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

  it('accepts a wider unsigned tag on a complete grant (no shortest-form requirement)', () => {
    // envelope_tests.rs wide-marker acceptance control, mirror of the push
    // `cc` case: the wide union tag rides the ENVELOPE key site
    // (`81 cc 09 …`) over the complete shared active row
    // (`81 09 83 00 c3 01 01 02 07`).
    const value = decodeGrant(hex('81cc098300c301010207'));
    if (value.tag !== 9) throw new Error('expected tag 9');
    expect(value.grant.subscriptionGrant).toBe(true);
    expect(value.grant.sourcesCount).toBe(1n);
    expect(value.grant.sub).toBe(7);
    // The wide-tag input re-encodes to the canonical narrow literal.
    expect(encodeGrant(value)).toEqual(hex(GRANT_ACTIVE_HEX));
  });

  it('accepts fault codes 34..=113 in a grant refusal except reserved codes', () => {
    const cases: readonly (readonly [number, string])[] = [
      [34, '22'], [35, '23'], [36, '24'], [37, '25'], [38, '26'], [39, '27'],
      [40, '28'], [41, '29'], [42, '2a'], [43, '2b'], [44, '2c'], [45, '2d'],
      [46, '2e'], [47, '2f'], [48, '30'], [49, '31'], [50, '32'],
      [54, '36'], [55, '37'], [56, '38'], [57, '39'],
      [58, '3a'], [59, '3b'], [60, '3c'], [61, '3d'], [62, '3e'], [63, '3f'],
      [64, '40'], [65, '41'], [66, '42'], [67, '43'], [68, '44'], [69, '45'],
      [70, '46'], [71, '47'], [72, '48'], [73, '49'], [74, '4a'], [75, '4b'],
      [76, '4c'], [77, '4d'], [78, '4e'], [79, '4f'], [80, '50'], [81, '51'],
      [82, '52'], [83, '53'], [84, '54'], [85, '55'],
      [86, '56'], [87, '57'], [88, '58'], [89, '59'], [90, '5a'], [91, '5b'],
      [92, '5c'], [93, '5d'], [94, '5e'], [95, '5f'], [96, '60'], [97, '61'],
      [98, '62'], [99, '63'], [100, '64'], [101, '65'], [102, '66'], [103, '67'],
      [104, '68'], [105, '69'], [106, '6a'], [107, '6b'], [108, '6c'], [109, '6d'],
      [110, '6e'], [111, '6f'], [112, '70'], [113, '71'],
    ];
    for (const [code, byte] of cases) {
      const frame = hex(`81098300c30101038100${byte}`);
      const value = decodeGrant(frame);
      if (value.tag !== 9) throw new Error('expected tag 9');
      expect(value.grant.error).toEqual({ code });
      expect(encodeGrant(value)).toEqual(frame);
    }
    for (const byte of ['16', '33', '34', '35', '72']) {
      expect(() => decodeGrant(hex(`81098300c30101038100${byte}`))).toThrow();
    }
  });

  it('reads a future fault code nested inside a refused subscription grant', () => {
    const bytes = hex('81098300c30101038100cdffff');
    const value = decodeGrant(bytes);
    if (value.tag !== 9) throw new Error('expected subscribe grant');
    expect(value.grant.error).toEqual({ code: 'unknown_fault(65535)' });
    const writer = new WireWriter();
    writeWireFault(writer, value.grant.error!, 0);
    expect(writer.finish()).toEqual(hex('8100cdffff'));
  });

  it('future unknown faults may place the code before or after ignored context', () => {
    for (const bytes of [
      hex('8200cdffff0201'),
      hex('8202010000cdffff'),
    ]) {
      const reader = new StrictReader(bytes);
      expect(readWireFault(reader, 0, true)).toEqual({ code: 'unknown_fault(65535)' });
      reader.finish();
    }
  });

  it('writeWireFault/readWireFault cover fault code 113 and refuse 114', () => {
    const writer = new WireWriter();
    writeWireFault(writer, { code: 113 }, 0);
    const bytes = writer.finish();
    expect(Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('')).toBe('810071');
    expect(() => writeWireFault(new WireWriter(), { code: 114 }, 0)).toThrow(TypeError);
    const reader = new StrictReader(bytes);
    expect(readWireFault(reader, 0)).toEqual({ code: 113 });
    reader.finish();
  });
});

describe('WireFault writer path segments', () => {
  it('accepts number field-id segments like the other unsigned writers and keeps the Rust rules', () => {
    // WireFault {0: 7, 2: 3, 3: [5, 200]}:
    // 83 | 00 07 | 02 03 | 03 92 05 cc c8 = 11 bytes (uint8 200 = cc c8).
    const writer = new WireWriter();
    writeWireFault(writer, { code: 7, repo: 3n, path: [5, 200] }, 0);
    const bytes = writer.finish();
    expect(Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('')).toBe('8300070203039205ccc8');
    const reader = new StrictReader(bytes);
    expect(readWireFault(reader, 0)).toEqual({ code: 7, repo: 3n, path: [5n, 200n] });
    reader.finish();
    // Rust rules stay: IdPath is nonempty and every FieldId is nonzero
    // (field_path.rs 65, 120-121); non-integers are refused too.
    expect(() => writeWireFault(new WireWriter(), { code: 7, repo: 3n, path: [] }, 0)).toThrow(TypeError);
    expect(() => writeWireFault(new WireWriter(), { code: 7, repo: 3n, path: [0] }, 0)).toThrow(TypeError);
    expect(() => writeWireFault(new WireWriter(), { code: 7, repo: 3n, path: [-1] }, 0)).toThrow(TypeError);
    expect(() => writeWireFault(new WireWriter(), { code: 7, repo: 3n, path: [1.5] }, 0)).toThrow(TypeError);
  });
});
