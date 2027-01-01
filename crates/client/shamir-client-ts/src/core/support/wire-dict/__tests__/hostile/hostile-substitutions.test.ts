/**
 * Hostile property 1+2: every proper prefix of every accept seed, and every
 * single-byte replacement by 00 / ff / 7f / 80 at every offset (stride above
 * 512 bytes), all flowing through the generic `StrictReader` parser.
 *
 * Seeds come only from the shared `numeric_vectors.json` or from the codec's
 * own `WireWriter` — never hand-typed hex.
 */

import { describe, expect, it } from 'vitest';

import { accepts, bytesOfHex, corpusSize, longEncoderSeed, substitutionStride } from './corpus.js';
import { diagnostic, hexCapped, metaAt, runHostileCase, withByteAt } from './prng.js';

const REPLACE_BYTES: readonly number[] = [0x00, 0xff, 0x7f, 0x80];

/** All seeds: shared accept vectors plus the encoder-derived >512-byte seed. */
function seeds(): { name: string; bytes: Uint8Array }[] {
  const fromJson = accepts.map((vector) => ({ name: vector.name, bytes: bytesOfHex(vector.hex) }));
  return [...fromJson, { name: 'encoder-derived-long-bin-600', bytes: longEncoderSeed() }];
}

describe('hostile: every proper prefix of every accept seed', () => {
  it('decodes to a value or a typed WireStrictError, within the time budget', () => {
    const failures: string[] = [];
    let cases = 0;
    let lastName = 'none';
    let lastOffset = 'n/a';
    let lastByte = 'n/a';
    let lastBytes: Uint8Array | undefined;
    for (const seed of seeds()) {
      for (let length = 0; length < seed.bytes.length; length += 1) {
        cases += 1;
        const prefix = seed.bytes.slice(0, length);
        const name = `${seed.name}#prefix[${length}/${seed.bytes.length}]`;
        lastName = name;
        lastOffset = String(length);
        lastByte = prefix.length > 0 ? `0x${prefix[length - 1]!.toString(16).padStart(2, '0')}` : 'n/a';
        lastBytes = prefix;
        try {
          runHostileCase(prefix, metaAt(name, length, prefix.length > 0 ? prefix[length - 1]! : undefined));
        } catch (error) {
          failures.push(error instanceof Error ? error.message : String(error));
        }
      }
    }
    const lastDiagnostic = `case=${lastName} offset=${lastOffset} byte=${lastByte} hex=[${lastBytes !== undefined ? hexCapped(lastBytes) : ''}]`;
    expect(
      cases,
      `expected > 5000 prefix cases, ran ${cases}; ${lastDiagnostic}`,
    ).toBeGreaterThan(5000);
    expect(failures, `${cases} prefix cases; ${lastDiagnostic}`).toEqual([]);
  });
});

describe('hostile: byte substitutions 00/ff/7f/80 at every offset', () => {
  it('decodes to a value or a typed WireStrictError, within the time budget', () => {
    const failures: string[] = [];
    let cases = 0;
    let lastName = 'none';
    let lastOffset = 'n/a';
    let lastByte = 'n/a';
    let lastBytes: Uint8Array | undefined;
    for (const seed of seeds()) {
      const stride = substitutionStride(seed.bytes.length);
      for (let offset = 0; offset < seed.bytes.length; offset += stride) {
        for (const replacement of REPLACE_BYTES) {
          if (seed.bytes[offset] === replacement) continue;
          cases += 1;
          const mutated = withByteAt(seed.bytes, offset, replacement);
          const name = `${seed.name}#subst[off=${offset},to=0x${replacement.toString(16)}]`;
          lastName = name;
          lastOffset = String(offset);
          lastByte = `0x${replacement.toString(16).padStart(2, '0')}`;
          lastBytes = mutated;
          try {
            runHostileCase(mutated, metaAt(name, offset, replacement));
          } catch (error) {
            failures.push(error instanceof Error ? error.message : String(error));
          }
        }
      }
    }
    const lastDiagnostic = `case=${lastName} offset=${lastOffset} byte=${lastByte} hex=[${lastBytes !== undefined ? hexCapped(lastBytes) : ''}]`;
    expect(
      cases,
      `expected > 20000 substitution cases, ran ${cases}; ${lastDiagnostic}`,
    ).toBeGreaterThan(20000);
    expect(failures, `${cases} substitution cases; ${lastDiagnostic}`).toEqual([]);
  });

  it('corpus integrity: the shared JSON loaded with all its accept seeds', () => {
    const first = accepts[0];
    const input = first === undefined ? undefined : bytesOfHex(first.hex);
    const meta = metaAt('corpus-integrity', 0, input?.[0]);
    // Recomputed from the shared Rust JSON/text fixture (the SAME
    // `numeric_vectors.json` the Rust `vector_tests.rs` asserts): the
    // subscription-path merge left the corpus at 681 vectors (468 accept /
    // 213 reject); the replication merge appends 3 `ReplicatedEvent` accepts
    // + 1 reject = 688 total / 474 accept / 214 reject (CI: vectors 681→688,
    // rejects 213→214 — NOT the stale 471/214 claim, which summed to 685);
    // the numeric-fk merge brings the corpus to its current 934 vectors
    // (535 accept / 399 reject; the fkts5 adapter merge adds the three
    // subscription-source accept rows, one over the earlier 883; round
    // numeric-fkts20 appends the 7 CreateIndexOp accepts and the wire-fault
    // rows follow, recomputed from the shared Rust JSON).
    // The integration head merges the qtm5 vector rewrite, the mapack
    // reply-id 16/27 rows and the batch-request-minimal row: 964 vectors
    // (530 accept / 434 reject). The password-change key choice adds one
    // accept and two rejects, the fault codes 60..84 add 25 accepts, and
    // the eight artifact rows moved from reject to accept; with the login-key
    // rows, later reply rows, the fault codes 98..111 and the journal holds
    // the corpus sat at 1063 (629 / 434); lane #2618(b) then flipped 16
    // rows from reject to accept — the 13 `typed-reply-*-unknown-member`
    // rows plus the 3 `queryrecord-reject-{full,projection,result}-unknown-
    // member` rows (canonical re-encode with the unknown member dropped):
    // 1063 (644 / 419). The later lanes brought it to 1088 (658 / 430), the reads
    // of the server itself (#2831) add 16 accepts, and five new accepted root
    // responses bring the current corpus to 1109 (679 / 430).
    expect(
      corpusSize,
      `corpus size mismatch: expected 1109 vectors, got ${corpusSize}; ` +
        `${diagnostic(meta, input)}`,
    ).toBe(1109);
    expect(
      accepts.length,
      `accept seed count mismatch: expected 679, got ${accepts.length}; ` +
        `${diagnostic(meta, input)}`,
    ).toBe(679);
  });
});
