/**
 * Round C4j2 (task #2140, TS codec round C4j-2) controls: the reject
 * classes the converted oracles pin that are NOT contract-shaped (so they
 * stay out of the shared JSON), the per-type wrong-shape tests, the
 * positional-payload classes, and the D1 `QueryValue` decoder parity
 * (accept an `f32` marker and a valid-UTF-8 bin map key, reject invalid
 * UTF-8, never encode either — `query_value_parity_tests.rs`).
 */

import { describe, expect, it } from 'vitest';

import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';

const DEPTH = sliceDepthBudget();

function read(hex: string, type: string): unknown {
  const reader = new StrictReader(
    new Uint8Array((hex.match(/../g) ?? []).map((byte) => Number.parseInt(byte, 16))),
  );
  const value = readSliceValue(reader, type, DEPTH);
  reader.finish();
  return value;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function write(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, DEPTH);
  return hexOf(writer.finish());
}

function rejects(hex: string, type: string, kind: string): void {
  expect(() => read(hex, type), `${type} ${hex}`).toThrowError(expect.objectContaining({ kind }));
}

describe('round C4j2: the Pagination controls', () => {
  it('the oracle reject and positional classes hold (pagination_tests.rs 311-380)', () => {
    // Unknown After member id 3 (known ids 0,1,2) is `decode` (line 315).
    rejects('810282009003c0', 'Pagination', 'decode');
    // The positional array payload is `positional-struct` (lines 319-322).
    rejects('81029290c0', 'Pagination', 'positional-struct');
    // Unknown Page member id 2 is `decode` (lines 371-374).
    rejects('8101830000010002c0', 'Pagination', 'decode');
  });

  // Intentionally no unpinned-Page-missing-page_size (`8101810000`) or
  // After-limit-wrong-type (`810282009001a178`) assertions: no exact Rust
  // golden pins those frames, so only Rust-oracle-pinned reject cases are
  // kept. The oracle-backed shared vector
  // `reject-pagination-page-wrong-type-string` (`8101a178`) stays in the
  // shared-vector suite.

  it('the scalar struct site class follows the readExternalEnum plainness', () => {
    // The scalar struct site (`c0`) class differs by mechanism: the generated
    // `Pagination`/`SelectItem` external-enum tables have NO `plain: true`, so
    // `readExternalEnum`'s non-plain wrong-shape path classifies the scalar as
    // `invalid-shape`; the plain STRUCTS `ConstraintsDto` and `CreateIndexOp`
    // take `readStructPayload`'s scalar → `decode` conversion. The external
    // enum decode is via `readSliceValue` (nested.ts), the plain-struct decode
    // via `payload.ts` (same dispatch, different error classes).
    for (const type of ['Pagination', 'SelectItem']) {
      rejects('c0', type, 'invalid-shape');
    }
    for (const type of ['ConstraintsDto', 'CreateIndexOp']) {
      rejects('c0', type, 'decode');
    }
  });
});

describe('round C4j2: the SelectItem controls', () => {
  it('the oracle positional classes hold (select_item_tests.rs 258-272, 563-591)', () => {
    // Positional array payloads for Field, Aggregate, AggregateFn, Function
    // (lines 267-271 and 582-590).
    rejects('81019290c0', 'SelectItem', 'positional-struct');
    for (const variant of ['02', '04', '05']) {
      rejects(`81${variant}9200c0`, 'SelectItem', 'positional-struct');
    }
  });

  it('ConstraintsDto refuses the unknown member id 18 (deny_unknown_fields, constraints_dto_wire_tests.rs)', () => {
    // The regenerated struct carries `deny_unknown_fields` (the snapshot
    // serde facts): `{18: nil}` is the `decode` class. Positional
    // arrays stay `positional-struct`.
    rejects('8112c0', 'ConstraintsDto', 'decode');
    rejects('92c3c2', 'ConstraintsDto', 'positional-struct');
  });

  it('CreateIndexOp rejects the positional payload (create_index_op_tests.rs 296-301)', () => {
    rejects('92a26978a174', 'CreateIndexOp', 'positional-struct');
  });

  it('CreateIndexOp rejects an unknown fts_tokenizer at decode time (create_index_op_rejects_unknown_tokenizer, oracle lines 269-282)', () => {
    // The `deserialize_fts_tokenizer` value validator (index_ops.rs 147-161):
    // the oracle frame 85 + minimal members + {07: "bogus"} is `decode` —
    // round numeric-fkts20: retyped to the NUMERIC golden skeleton (the
    // `fields` member is the u64 IdPath `[[1]]`, per `create_index_op_tests.rs`
    // MINIMAL_NUMERIC), so the validator — not the member grammar — is what
    // rejects. Serialization has no validator, so the accepted tokenizer forms
    // of the shared vectors still re-encode byte for byte.
    rejects('8500a2697801a1740291910105a46d61696e07a5626f677573', 'CreateIndexOp', 'decode');
  });

  it('CreateIndexOp custom-validator accept/reject controls hold (index_ops.rs 98-197, hand-derived frames)', () => {
    // Every frame below reuses the numeric golden frame skeleton of
    // `create_index_op_tests.rs` MINIMAL_NUMERIC (round numeric-fkts20: the
    // `fields` member is the u64 IdPath `[[1]]`, NOT a string path):
    // fixmap5 {0:"ix", 1:"t", 2:[[1]], 5:"main"} =
    // 85 00 a2 69 78 01 a1 74 02 91 91 01 05 a4 6d 61 69 6e, plus ONE
    // validator member. All substituted strings are pure ASCII, so the byte
    // derivation from the numeric golden frame is exact (no executed project code).
    const base = '8500a2697801a1740291910105a46d61696e';
    // fts_tokenizer (member 7): the closed literals, a positive `ngram`
    // width (Rust `parse::<u8>` admits ONE optional leading `+`, so
    // `ngram+4` is valid too) and a stemmed snowball language are accepted
    // (`valid_fts_tokenizer`, index_ops.rs 98-146); `ngram4` and
    // `stemmed_fr` decode. `ngram0` (parse::<u8> == 0) and a non-language
    // `stemmed_xx` are rejected as `decode` — serde `custom` error.
    const decodes = (hex: string): void => {
      const reader = new StrictReader(
        new Uint8Array((hex.match(/../g) ?? []).map((byte) => Number.parseInt(byte, 16))),
      );
      readSliceValue(reader, 'CreateIndexOp', DEPTH);
      reader.finish();
    };
    decodes(`${base}07a66e6772616d34`); // {07: "ngram4"}
    decodes(`${base}07a76e6772616d2b34`); // {07: "ngram+4"} — Rust `parse::<u8>` accepts a single leading `+`; the TS `validFtsTokenizer` now matches (value 4, in 1..=255)
    decodes(`${base}07aa7374656d6d65645f6672`); // {07: "stemmed_fr"}
    rejects(`${base}07a66e6772616d30`, 'CreateIndexOp', 'decode'); // {07: "ngram0"}
    rejects(`${base}07aa7374656d6d65645f7878`, 'CreateIndexOp', 'decode'); // {07: "stemmed_xx"}
    // vector_metric (member 12, index_ops.rs 163-178): exactly l2/dot/cosine.
    decodes(`${base}0ca26c32`); // {12: "l2"}
    decodes(`${base}0ca3646f74`); // {12: "dot"}
    decodes(`${base}0ca6636f73696e65`); // {12: "cosine"}
    rejects(`${base}0ca26c31`, 'CreateIndexOp', 'decode'); // {12: "l1"}
    // vector_quantization (member 13, index_ops.rs 180-197): Rust
    // `eq_ignore_ascii_case("sq8")` folds ONLY ASCII letter case, so all
    // four case spellings sq8/SQ8/sQ8/Sq8 decode; a disallowed value does not.
    decodes(`${base}0da3737138`); // {13: "sq8"}
    decodes(`${base}0da3535138`); // {13: "SQ8"}
    decodes(`${base}0da3735138`); // {13: "sQ8"}
    decodes(`${base}0da3537138`); // {13: "Sq8"}
    rejects(`${base}0da3737134`, 'CreateIndexOp', 'decode'); // {13: "sq4"}
    // Manually checked Rust divergence, RESOLVED (round C4j2 correction):
    // `valid_fts_tokenizer` uses `strip_prefix("ngram")` + `parse::<u8>`, and
    // Rust `parse::<u8>` ACCEPTS a leading `+` (so Rust admits `ngram+4`);
    // the TS `validFtsTokenizer` now accepts exactly one optional leading
    // `+` before ASCII digits (asserted above), while still rejecting `-`,
    // whitespace, an empty suffix, `ngram0`/overflow and non-numeric
    // suffixes. Every other named form matches.
  });
});

describe('round C4j2: the QueryValue D1 decoder parity (query_value_parity_tests.rs)', () => {
  it('an f32 marker decodes as the F64 named form (query_value_decodes_f32_marker_as_f64)', () => {
    // f32 1.5 = ca 3f c0 00 00 (5 bytes) decodes to `{ f64: 1.5 }`; inside
    // the Pagination After slot the same widening holds (lines 37-41).
    expect(read('ca3fc00000', 'QueryValue')).toEqual({ f64: 1.5 });
    expect(read('8102810091ca3fc00000', 'Pagination')).toEqual({
      variant: 'After', key: [{ f64: 1.5 }], limit: null, after_id: null,
    });
    // The encoder NEVER emits f32: the canonical re-encode is the cb float64.
    expect(write('QueryValue', { f64: 1.5 })).toBe('cb3ff8000000000000');
  });

  it('a valid-UTF-8 bin map key becomes the string key (query_value_accepts_bin_marker_as_map_key)', () => {
    // {bin("ab"): 1} (6 bytes) decodes to the string-keyed map; the
    // canonical re-encode writes the key as a STRING (the Rust encoder
    // never emits a bin key), so the frame is non-canonical by design.
    const decoded = read('81c402616207', 'QueryValue') as { entries: { key: string; value: unknown }[] };
    expect(decoded.entries).toEqual([{ key: 'ab', value: 7 }]);
    expect(write('QueryValue', decoded)).toBe('81a2616207');
    // A leading UTF-8 BOM (ef bb bf) is member text, never stripped — the
    // decoder is `ignoreBOM: true`, the same rule as `StrictReader.readStr`
    // (reader.ts 486): {bin(U+FEFF): 7} keeps the U+FEFF key character.
    const bom = read('81c403efbbbf07', 'QueryValue') as { entries: { key: string; value: unknown }[] };
    expect(bom.entries).toEqual([{ key: '\uFEFF', value: 7 }]);
    expect(write('QueryValue', bom)).toBe('81a3efbbbf07');
  });

  it('invalid UTF-8 in a bin map key is rejected (line 55)', () => {
    // c4 02 ff fe is not a string: `decode`.
    rejects('81c402fffe07', 'QueryValue', 'decode');
    // The writer still refuses a non-string map key (the form never enters
    // the named tree, so the named-form rule keeps the string-key shape).
    expect(() => write('QueryValue', { entries: [{ key: 1, value: 2 }] })).toThrowError(TypeError);
  });
});
