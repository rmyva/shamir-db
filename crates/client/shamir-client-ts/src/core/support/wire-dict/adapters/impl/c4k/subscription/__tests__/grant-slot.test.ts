/**
 * Request-directed grant slot oracles — every vector fixture is read at
 * runtime from the shared lane-1 Rust vectors
 * (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/
 * vectors/numeric_vectors.json`, the SAME file the Rust
 * `vector_tests.rs` asserts); only the structural Batch/QueryResult
 * carriers are composed programmatically around them. The hook half
 * exercises the subscription context bound into the `BatchResponse`
 * adapter (`c4l/batch-response.ts`); the root half exercises the
 * wrapper `{3: {0: BatchResponse}}` of the Rust wire contract.
 */

import { readFileSync } from 'node:fs';
// Publishing side effect: the c4l `BatchResponse` adapter resolves the root
// slice codec lazily and fails closed without it; this test drives the
// adapter directly, so it imports the wire dictionary root first (the way
// the sibling codec tests do).
import '../../../../../root/index.js';
import { describe, expect, it } from 'vitest';
import { checkGrant, decodeBatchGrantRoot, readGrantResultSlot } from '../grant-slot.js';
import { bindBatchGrantSlots, clearBatchGrantSlots, boundBatchGrantSlots } from '../../../c4l/batch-response.js';
import { BATCH_RESPONSE_ADAPTER } from '../../../c4l/batch-response.js';
import { StrictReader, type WireValue } from '../../../../../primitives/reader.js';
import { WireWriter } from '../../../../../primitives/writer.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

/** One record of `numeric_vectors.json`. */
interface VectorRecord {
  readonly name: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function vectorHex(name: string): string {
  const found = vectors.find((v) => v.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found`);
  return found.hex;
}

/** A shared vector parsed into the generic integer-keyed wire value. */
function vectorValue(name: string): WireValue {
  return new StrictReader(hex(vectorHex(name))).readValue();
}

// The data lookalike `{"sub":7}` from context_tests.rs
// data_lookalike_never_registers (not a shared vector — a Rust-test
// literal, quoted verbatim).
const LOOKALIKE_HEX = '81a373756207';

/** Numeric-slot QueryResult carrier: records [], `value` = the grant union. */
function grantSlotValue(value: WireValue): WireValue {
  return {
    entries: [
      { key: 1, value: [] },
      { key: 4, value },
    ],
  };
}

function bytesOfValue(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

/**
 * Numeric BatchResponse body: id 7, results `{0: grantSlot}` (results are
 * keyed by NUMERIC OpSlots — the demux maps slots back to public aliases),
 * plan [], time 5. Fields 3/5/6 are the skipped holes of the Rust goldens.
 */
const GRANT_SLOT = 0;

function batchBodyWithGrantSlot(value: WireValue): WireValue {
  return {
    entries: [
      { key: 0, value: 7 },
      { key: 1, value: { entries: [{ key: GRANT_SLOT, value: grantSlotValue(value) }] } },
      { key: 2, value: [] },
      { key: 4, value: 5 },
    ],
  };
}

/**
 * The full DB root of the Rust contract: `{3: {0: BatchResponse}}`
 * (`81 03 81 00 <batch>`), or a deliberately wrong shape when asked.
 */
function dbRoot(payload: WireValue, variant = 3): Uint8Array {
  return bytesOfValue({
    entries: [{ key: variant, value: { entries: [{ key: 0, value: payload }] } }],
  });
}

/** The bare batch body WITHOUT the field-0 wrapper (the refusal fixture). */
function bareBatchRoot(payload: WireValue, variant = 3): Uint8Array {
  return bytesOfValue({ entries: [{ key: variant, value: payload }] });
}

/** Concatenate byte arrays (hostile frames the canonical encoder never emits). */
function concatBytes(...parts: readonly Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

/** One unknown BatchResponse member on the wire: key 9 + nil value. */
const UNKNOWN_MEMBER_FIXINT = Uint8Array.from([0x09, 0xc0]);
/** The SAME member id 9 encoded at uint16 width (`cd 00 09`). */
const UNKNOWN_MEMBER_U16 = Uint8Array.from([0xcd, 0x00, 0x09, 0xc0]);
/** An unknown member whose id (2^53) is past the safe integers: key uint64 + nil. */
const UNKNOWN_MEMBER_U64 = Uint8Array.from([0xcf, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0]);

/**
 * Wrap a canonical batch body's bytes with `extra` unknown members: the
 * body's own single-byte map header is widened to fit them. Exercises the
 * duplicate/width paths the canonical encoder cannot produce.
 */
function bodyWithUnknownMembers(bodyBytes: Uint8Array, extra: readonly Uint8Array[]): Uint8Array {
  const header = bodyBytes[0]!;
  if ((header & 0xf0) !== 0x80 || (header & 0x0f) + extra.length > 15) {
    throw new Error('fixture expects a single-byte fixmap header with room for extras');
  }
  return concatBytes(
    Uint8Array.from([(header & 0xf0) | ((header & 0x0f) + extra.length)]),
    bodyBytes.slice(1),
    ...extra,
  );
}

describe('grant slot reader (context_tests.rs)', () => {
  it('granted_subscribe_slot_passes', () => {
    const checked = readGrantResultSlot(
      new StrictReader(bytesOfValue(grantSlotValue(vectorValue('subresultvalue-grant-active')))),
      { type: 'subscribe', sourcesCount: 1 },
    );
    expect(checked.kind).toBe('subscribe');
    if (checked.kind === 'subscribe') {
      expect(checked.grant.sourcesCount).toBe(1n);
      expect(checked.sub).toBe(7);
    }
  });

  it('refused_subscribe_slot_passes_without_id', () => {
    const checked = readGrantResultSlot(
      new StrictReader(bytesOfValue(grantSlotValue(vectorValue('subresultvalue-grant-cap-refusal')))),
      { type: 'subscribe' },
    );
    if (checked.kind !== 'subscribe') throw new Error('expected subscribe');
    expect(checked.sub).toBeUndefined();
    // The typed refusal carries the NUMERIC WireFault {0: code 10} (grant_tests.rs).
    expect(checked.grant.error).toEqual({ code: 10 });
  });

  it('unsubscribe_slot_echoes_the_original_id', () => {
    const checked = readGrantResultSlot(
      new StrictReader(bytesOfValue(grantSlotValue(vectorValue('subresultvalue-unsubscribe-seven')))),
      { type: 'unsubscribe', subId: 7 },
    );
    expect(checked).toEqual({ kind: 'unsubscribe', subId: 7 });
    const max = readGrantResultSlot(
      new StrictReader(bytesOfValue(grantSlotValue(vectorValue('subresultvalue-unsubscribe-max')))),
      { type: 'unsubscribe', subId: 0xffff_ffff_ffff_ffffn },
    );
    expect(max).toEqual({ kind: 'unsubscribe', subId: 0xffff_ffff_ffff_ffffn });
  });

  it('sources_count_mismatch_is_refused', () => {
    expect(() =>
      readGrantResultSlot(
        new StrictReader(bytesOfValue(grantSlotValue(vectorValue('subresultvalue-grant-active')))),
        { type: 'subscribe', sourcesCount: 3 },
      ),
    ).toThrow(/mismatch/i);
  });

  it('kind_and_id_mismatches_are_refused', () => {
    expect(() =>
      checkGrant({ type: 'subscribe' }, { tag: 10, grant: { unsubscribeGrant: true, subId: 0xffff_ffff_ffff_ffffn } }),
    ).toThrow(/mismatch/i);
    expect(() =>
      checkGrant({ type: 'unsubscribe', subId: 7 }, { tag: 9, grant: { subscriptionGrant: true, sourcesCount: 1n, sub: 7 } }),
    ).toThrow(/mismatch/i);
    expect(() =>
      checkGrant({ type: 'unsubscribe', subId: 9 }, { tag: 10, grant: { unsubscribeGrant: true, subId: 7 } }),
    ).toThrow(/mismatch/i);
  });

  it('data lookalike at a designated slot is refused, never registered', () => {
    expect(() =>
      readGrantResultSlot(
        new StrictReader(bytesOfValue(grantSlotValue(vectorValue('subresultvalue-reject-named-substitute')))),
        { type: 'subscribe' },
      ),
    ).toThrow();
    expect(() =>
      readGrantResultSlot(
        new StrictReader(bytesOfValue(grantSlotValue(new StrictReader(hex(LOOKALIKE_HEX)).readValue()))),
        { type: 'unsubscribe', subId: 7 },
      ),
    ).toThrow(/mismatch/i);
  });

  it('missing value member is refused', () => {
    expect(() =>
      readGrantResultSlot(new StrictReader(hex('810190')), { type: 'subscribe' }),
    ).toThrow();
  });
});

describe('numeric DB root with designated grant slots (wrapper {3: {0: body}})', () => {
  it('decodes the full wrapped root and returns only the checked grants', () => {
    const root = dbRoot(batchBodyWithGrantSlot(vectorValue('subresultvalue-grant-active')));
    const checked = decodeBatchGrantRoot(root, new Map([['0', { type: 'subscribe', sourcesCount: 1 }]]));
    expect(checked.get('0')).toBeDefined();
    const grant = checked.get('0');
    if (grant?.kind === 'subscribe') {
      expect(grant.sub).toBe(7);
    }
  });

  it('refuses a count mismatch at the DB-root boundary', () => {
    const root = dbRoot(batchBodyWithGrantSlot(vectorValue('subresultvalue-grant-active')));
    expect(() =>
      decodeBatchGrantRoot(root, new Map([['0', { type: 'subscribe', sourcesCount: 3 }]])),
    ).toThrow();
  });

  it('refuses the bare batch without the field-0 wrapper', () => {
    const root = bareBatchRoot(batchBodyWithGrantSlot(vectorValue('subresultvalue-grant-active')));
    expect(() =>
      decodeBatchGrantRoot(root, new Map([['0', { type: 'subscribe', sourcesCount: 1 }]])),
    ).toThrow(/wrapper/i);
  });

  it('refuses an absent (scalar) wrapper payload', () => {
    // `{3: 7}`: the scalar sits where the field-0 wrapper map belongs.
    expect(() =>
      decodeBatchGrantRoot(bareBatchRoot(7), new Map([['0', { type: 'subscribe' }]])),
    ).toThrow(/wrapper/i);
  });

  it('refuses wrapper extra members and a wrong wrapper field id', () => {
    const decoded = batchBodyWithGrantSlot(vectorValue('subresultvalue-grant-active'));
    // The fixtures ARE the wrapper map (`{0: body, 1: 0}` / `{1: body}`),
    // so they ride the bare root (no extra field-0 wrap on top).
    expect(() =>
      decodeBatchGrantRoot(bareBatchRoot({ entries: [{ key: 0, value: decoded }, { key: 1, value: 0 }] }), new Map()),
    ).toThrow(/wrapper/i);
    expect(() =>
      decodeBatchGrantRoot(bareBatchRoot({ entries: [{ key: 1, value: decoded }] }), new Map()),
    ).toThrow(/field 0/i);
  });

  it('refuses non-Batch roots and trailing bytes', () => {
    const wrapped = batchBodyWithGrantSlot(vectorValue('subresultvalue-grant-active'));
    expect(() => decodeBatchGrantRoot(dbRoot(wrapped, 4), new Map())).toThrow();
    const root = dbRoot(wrapped);
    const trailing = new Uint8Array([...root, 0x00]);
    expect(() => decodeBatchGrantRoot(trailing, new Map())).toThrow(/trailing/i);
  });
});

describe('BatchResponse adapter hook (c4l) — the demux receive path', () => {
  it('a designated alias decodes its value slot through the grant reader', () => {
    const body = bytesOfValue(batchBodyWithGrantSlot(vectorValue('subresultvalue-grant-active')));
    bindBatchGrantSlots(new Map([[String(GRANT_SLOT), { type: 'subscribe', sourcesCount: 1 }]]));
    try {
      const reader = new StrictReader(body);
      const decoded = BATCH_RESPONSE_ADAPTER.read(reader, 16) as { results: Record<string, unknown> };
      const slot = decoded.results['0'] as { kind?: string } | undefined;
      expect(slot?.kind).toBe('subscribe');
      reader.finish();
    } finally {
      clearBatchGrantSlots();
    }
    expect(boundBatchGrantSlots().size).toBe(0);
    // Without the binding the value slot rides the generic path: the
    // QueryResult `value` member IS a `QueryValue` (integer-keyed maps
    // decode as plain data), so the raw grant union decodes uninterpreted —
    // the grant grammar is the bound hook's business only.
    const unbound = BATCH_RESPONSE_ADAPTER.read(new StrictReader(body), 16) as { results: Record<string, unknown> };
    expect(Object.keys(unbound.results)).toEqual(['0']);
  });

  it('an unbound lookalike slot stays on the generic path (no format bleed)', () => {
    // A plain QueryValue at the value slot rides the generic QueryResult
    // path when unbound and is refused by the grant reader when the slot is
    // bound (the union tag is not 9/10). The old `{"sub":7}` lookalike is
    // not a QueryResult at all — Rust refuses it on BOTH paths.
    const body = bytesOfValue(batchBodyWithGrantSlot(7));
    const reader = new StrictReader(body);
    expect(() => BATCH_RESPONSE_ADAPTER.read(reader, 16)).not.toThrow();
    bindBatchGrantSlots(new Map([[String(GRANT_SLOT), { type: 'subscribe' }]]));
    try {
      expect(() => BATCH_RESPONSE_ADAPTER.read(new StrictReader(body), 16)).toThrow();
    } finally {
      clearBatchGrantSlots();
    }
  });
});

describe('repeated unknown members are refused before the skip (#2618 finding 10)', () => {
  const activeGrant = () => vectorValue('subresultvalue-grant-active');

  it('BatchResponse adapter: one unknown member still decodes', () => {
    const body = bodyWithUnknownMembers(bytesOfValue(batchBodyWithGrantSlot(activeGrant())), [UNKNOWN_MEMBER_FIXINT]);
    bindBatchGrantSlots(new Map([[String(GRANT_SLOT), { type: 'subscribe', sourcesCount: 1 }]]));
    try {
      const reader = new StrictReader(body);
      const decoded = BATCH_RESPONSE_ADAPTER.read(reader, 16) as { results: Record<string, unknown> };
      expect((decoded.results['0'] as { kind?: string }).kind).toBe('subscribe');
      reader.finish();
    } finally {
      clearBatchGrantSlots();
    }
  });

  it('BatchResponse adapter: a repeated unknown member is refused', () => {
    const body = bodyWithUnknownMembers(bytesOfValue(batchBodyWithGrantSlot(activeGrant())), [
      UNKNOWN_MEMBER_FIXINT,
      UNKNOWN_MEMBER_FIXINT,
    ]);
    expect(() => BATCH_RESPONSE_ADAPTER.read(new StrictReader(body), 16))
      .toThrow(/duplicate member index/);
  });

  it('BatchResponse adapter: the same unknown id at two integer widths is refused', () => {
    // `readIdentifier` normalizes widths, so `09` and `cd 00 09` are ONE id.
    const body = bodyWithUnknownMembers(bytesOfValue(batchBodyWithGrantSlot(activeGrant())), [
      UNKNOWN_MEMBER_FIXINT,
      UNKNOWN_MEMBER_U16,
    ]);
    expect(() => BATCH_RESPONSE_ADAPTER.read(new StrictReader(body), 16))
      .toThrow(/duplicate member index/);
  });

  it('grant DB-root reader: one unknown member decodes, a repeated one is refused', () => {
    const base = bytesOfValue({ entries: [{ key: 1, value: { entries: [{ key: 0, value: grantSlotValue(activeGrant()) }] } }] });
    const rootBytes = (payload: Uint8Array): Uint8Array => {
      const writer = new WireWriter();
      writer.writeMapHeader(1);
      writer.writeUnsigned(3);
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      return concatBytes(writer.finish(), payload);
    };
    const oneUnknown = rootBytes(bodyWithUnknownMembers(base, [UNKNOWN_MEMBER_FIXINT]));
    expect(decodeBatchGrantRoot(oneUnknown, new Map([['0', { type: 'subscribe', sourcesCount: 1 }]])).get('0'))
      .toBeDefined();
    const repeated = rootBytes(bodyWithUnknownMembers(base, [UNKNOWN_MEMBER_FIXINT, UNKNOWN_MEMBER_U16]));
    expect(() => decodeBatchGrantRoot(repeated, new Map())).toThrow(/duplicate BatchResponse member id/);
  });

  it('grant slot reader: an unknown id past the safe integers is skipped once, refused twice', () => {
    const carrier = bytesOfValue(grantSlotValue(activeGrant()));
    const one = bodyWithUnknownMembers(carrier, [UNKNOWN_MEMBER_U64]);
    expect(() => readGrantResultSlot(new StrictReader(one), { type: 'subscribe', sourcesCount: 1 }))
      .not.toThrow();
    const twice = bodyWithUnknownMembers(carrier, [UNKNOWN_MEMBER_U64, UNKNOWN_MEMBER_U64]);
    expect(() => readGrantResultSlot(new StrictReader(twice), { type: 'subscribe', sourcesCount: 1 }))
      .toThrow(/duplicate QueryResult member id/);
  });

  it('grant slot reader: repeated unknown QueryResult members are refused at mixed widths', () => {
    const carrier = bytesOfValue(grantSlotValue(activeGrant()));
    // QueryResult carrier {1: [], 4: union} plus unknown 9 twice, widths mixed.
    const mixed = bodyWithUnknownMembers(carrier, [UNKNOWN_MEMBER_FIXINT, UNKNOWN_MEMBER_U16]);
    expect(() => readGrantResultSlot(new StrictReader(mixed), { type: 'subscribe', sourcesCount: 1 }))
      .toThrow(/duplicate QueryResult member id/);
  });
});
