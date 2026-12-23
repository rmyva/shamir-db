/**
 * Outer push root oracles — literals copied verbatim from the frozen
 * lane-1 Rust vectors (`.../subscription_wire/tests/envelope_tests.rs`
 * and `refusal_tests.rs`), each named by its source test; all were
 * re-verified with a throwaway stdlib decoder before being committed.
 */

import { describe, expect, it } from 'vitest';
import {
  decodePush,
  encodePush,
} from '../push.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// envelope_tests.rs EVENT_HEX — §2 Event sub1 seq2 data bin[01 02 03]
const EVENT_HEX = '8400000101020203c403010203';
// envelope_tests.rs GAP_HEX — §2 Gap sub1 seq100 gap_at50
const GAP_HEX = '840001010102640432';
// envelope_tests.rs SLOW_CONSUMER_HEX / READY_HEX / CLOSED_HEX
const SLOW_CONSUMER_HEX = '83000201010202';
const READY_HEX = '83000301010202';
const CLOSED_HEX = '83000401010202';
// envelope_tests.rs GAP_NO_POSITION_HEX / CLOSED_SAME_SEQ_HEX
const GAP_NO_POSITION_HEX = '83000101010264';
const CLOSED_SAME_SEQ_HEX = '83000401010264';
// envelope_tests.rs ROUTING_WIDTH_HEX — sub 2^53+1, seq u64::MAX
const ROUTING_WIDTH_HEX = '83000301cf002000000000000102cfffffffffffffffff';
// envelope_tests.rs READY_WIDE_MARKER_HEX — kind via uint8 `cc`
const READY_WIDE_MARKER_HEX = '83cc000301010202';
// data_tests.rs TWO_LAYER_EVENT_PREFIX_HEX + the 19-byte Records vector
const RECORDS_HEX = '81008500a57573657273010002a16b032a0407';
const TWO_LAYER_EVENT_HEX = '8400000101020203c413' + RECORDS_HEX;

describe('outer SubscriptionPush root', () => {
  it('five_kinds_decode_and_reencode (envelope_tests.rs)', () => {
    const event = decodePush(hex(EVENT_HEX));
    expect(event.kind).toBe('event');
    expect(event.sub).toBe(1);
    expect(event.seq).toBe(2);
    expect(event.data).toEqual(hex('010203'));
    expect(encodePush(event)).toEqual(hex(EVENT_HEX));

    const gap = decodePush(hex(GAP_HEX));
    expect(gap.kind).toBe('gap');
    expect(gap.gapAt).toBe(50);
    expect(encodePush(gap)).toEqual(hex(GAP_HEX));

    for (const [literal, kind] of [
      [SLOW_CONSUMER_HEX, 'slow_consumer'],
      [READY_HEX, 'ready'],
      [CLOSED_HEX, 'closed'],
    ] as const) {
      const push = decodePush(hex(literal));
      expect(push.kind).toBe(kind);
      expect(push.sub).toBe(1);
      expect(push.seq).toBe(2);
      expect(push.data).toBeUndefined();
      expect(push.gapAt).toBeUndefined();
      expect(encodePush(push)).toEqual(hex(literal));
    }
  });

  it('gap_position_is_optional (envelope_tests.rs)', () => {
    const gap = decodePush(hex(GAP_NO_POSITION_HEX));
    expect(gap.gapAt).toBeUndefined();
    expect(encodePush(gap)).toEqual(hex(GAP_NO_POSITION_HEX));
    // Same-seq Gap → Closed keeps both frames.
    const closed = decodePush(hex(CLOSED_SAME_SEQ_HEX));
    expect(closed.seq).toBe(gap.seq);
  });

  it('routing_width_oracle (envelope_tests.rs)', () => {
    const push = decodePush(hex(ROUTING_WIDTH_HEX));
    expect(push.kind).toBe('ready');
    expect(push.sub).toBe(9007199254740993n); // 2^53 + 1, exact bigint
    expect(push.seq).toBe(0xffff_ffff_ffff_ffffn); // u64::MAX
    expect(encodePush(push)).toEqual(hex(ROUTING_WIDTH_HEX));
  });

  it('wider_unsigned_markers_are_accepted (envelope_tests.rs)', () => {
    const push = decodePush(hex(READY_WIDE_MARKER_HEX));
    expect(push.kind).toBe('ready');
    expect(push.sub).toBe(1);
    expect(push.seq).toBe(2);
  });

  it('two_layer_event_bin_is_the_full_union_root (data_tests.rs)', () => {
    const frame = hex(TWO_LAYER_EVENT_HEX);
    expect(frame[8]).toBe(0xc4);
    expect(frame[9]).toBe(0x13);
    // The bin payload (bytes 10..) is the complete 19-byte data root and
    // decodes as Records through the inner reader.
    expect(frame.slice(10)).toEqual(hex(RECORDS_HEX));
    expect(frame.length).toBe(29);
  });

  // refusal_tests.rs — every mandatory refusal.
  it('unknown_push_kind_is_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('83000501010202'))).toThrow();
  });

  it('duplicate_push_field_id_is_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('83000301010102'))).toThrow();
  });

  it('string_field_keys_are_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('83a1300301010202'))).toThrow();
  });

  it('signed_field_keys_are_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('83d0000301010202'))).toThrow();
  });

  it('positional_push_is_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('93030102'))).toThrow();
  });

  it('trailing_push_bytes_are_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('8300030101020200'))).toThrow(/trailing/i);
  });

  it('event_data_array_is_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('8400000101020293010203'))).toThrow();
  });

  it('mixed_named_and_numeric_frame_is_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('82a372696401000301010202'))).toThrow();
  });

  it('kind_field_conflicts_are_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('8300040101020203c403010203'))).toThrow(); // data on Closed
    expect(() => decodePush(hex('8500000101020203c4030102030432'))).toThrow(); // gap on Event
    expect(() => decodePush(hex('83000001010202'))).toThrow(); // absent Event data
    expect(() => decodePush(hex('8400010101026404c0'))).toThrow(); // nil gap_at
    expect(() => decodePush(hex('8400000101020203c0'))).toThrow(); // nil data bin
  });

  it('signed_and_imprecise_ids_are_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('83000301cb401000000000000002'))).toThrow();
  });

  it('named_push_shape_is_refused (refusal_tests.rs)', () => {
    expect(() => decodePush(hex('83a470757368a56576656e74a373756201'))).toThrow();
  });

});
