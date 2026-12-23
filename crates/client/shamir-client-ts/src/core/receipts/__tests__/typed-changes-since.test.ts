/**
 * Task #454 consumer check: the typed changes-since reply (reply ID 4) is
 * decodable END TO END — the shared Rust envelope golden is decoded through
 * the deployed `QueryRecord` adapter (`changes-since-reply.ts`) and fed to
 * the public reader (`decodeChangesSince`), which must return the same
 * public result as the legacy named projection of the same payload.
 *
 * The golden bytes are parsed straight out of the Rust source
 * (`crates/query/shamir-query-types/src/read/tests/core/
 * query_record_unit_tests.rs`,
 * `typed_export_records_use_numeric_golden_envelopes_and_roundtrip`) —
 * never hand-copied.
 */

import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import { decodeChangesSince } from '../changes-since.js';
import { QUERY_RECORD_ADAPTER } from '../../support/wire-dict/adapters/impl/c4k/query-record.js';
import { StrictReader } from '../../support/wire-dict/primitives/reader.js';
import { WireWriter } from '../../support/wire-dict/primitives/writer.js';

const GOLDEN_URL = new URL(
  '../../../../../../query/shamir-query-types/src/read/tests/core/results/query_record_unit_tests.rs',
  import.meta.url,
);

function changesSinceGolden(): Uint8Array {
  const source = readFileSync(GOLDEN_URL, 'utf8');
  const hits = [...source.matchAll(/vec!\[([^\]]*)\]/g)]
    .map((match) => match[1]!)
    // The Rust goldens are multi-line with trailing commas: drop the
    // empty tail token before the all-hex check.
    .map((body) => body.split(',').map((token) => token.trim()).filter((token) => token.length > 0))
    .filter((tokens) => tokens.every((token) => /^\s*0x[0-9a-fA-F]{1,2}\s*$/.test(token)))
    .map((tokens) => tokens.map((token) => Number.parseInt(token.trim().slice(2), 16)))
    .filter((bytes) => bytes[0] === 0x81 && bytes[1] === 0x04);
  if (hits.length !== 1) {
    throw new Error(`expected exactly one id-4 envelope golden, got ${hits.length}`);
  }
  return Uint8Array.from(hits[0]!);
}

function adapterRead(bytes: Uint8Array): unknown {
  const reader = new StrictReader(bytes);
  const value = QUERY_RECORD_ADAPTER.read(reader, 5);
  reader.finish();
  return value;
}

describe('the typed changes-since reply through the public reader', () => {
  it('the Rust envelope golden decodes through the adapter and re-encodes byte for byte', () => {
    const golden = changesSinceGolden();
    const reader = new StrictReader(golden);
    const typed = QUERY_RECORD_ADAPTER.read(reader, 5);
    reader.finish();
    const writer = new WireWriter();
    QUERY_RECORD_ADAPTER.write(writer, typed, 5);
    expect(Array.from(writer.finish())).toEqual(Array.from(golden));
  });

  it('the typed record and the named projection produce the SAME public result', () => {
    // The golden payload (Rust literal): {changes_since: 7, events: [],
    // gap_at: None, visible_through: Some(8)} — the typed envelope decodes
    // gap_at to the present-nil `null` and visible_through to `8`.
    const golden = changesSinceGolden();
    const typed = adapterRead(golden) as Record<string, unknown>;
    expect(typed['typedReply']).toBe(4);
    const fromTyped = decodeChangesSince(typed);
    const named = {
      changes_since: 7,
      events: [],
      gap_at: null,
      visible_through: 8,
    };
    const fromNamed = decodeChangesSince(named);
    expect(fromTyped).toEqual(fromNamed);
    expect(fromTyped).toEqual({
      changes_since: 7n,
      events: [],
      gap_at: null,
      visible_through: 8n,
    });
  });

  it('a typed record of a WRONG reply kind fails the reader, never a guess', () => {
    // An ID 8 status record offered to the changes-since reader.
    expect(() =>
      decodeChangesSince({ typedReply: 8, subscriptions: [] }),
    ).toThrowError('malformed changes_since payload');
    expect(() => decodeChangesSince({ typedReply: 5 })).toThrowError(
      'malformed changes_since payload',
    );
  });
});

describe('the table incarnation in a changes-since reply', () => {
  const reply = (incarnation?: Uint8Array) => ({
    typedReply: 4,
    changes_since: 0,
    events: [{
      repo: 'main',
      commit_version: 1,
      tx_id: 1,
      actor: 'System',
      timestamp_ns: 0,
      changes: [{
        table: 'users',
        key: Uint8Array.of(1),
        op: 'Delete',
        value: null,
        ...(incarnation === undefined ? {} : { incarnation }),
      }],
    }],
    gap_at: null,
  });

  it('survives the adapter and reaches the public result, and only when sent', () => {
    for (const incarnation of [undefined, new Uint8Array(16).fill(7)]) {
      const writer = new WireWriter();
      QUERY_RECORD_ADAPTER.write(writer, reply(incarnation), 8);
      const typed = QUERY_RECORD_ADAPTER.read(new StrictReader(writer.finish()), 8);
      const change = decodeChangesSince(typed).events[0]!.changes[0]!;
      expect(change.incarnation).toEqual(incarnation);
      expect('incarnation' in change).toBe(incarnation !== undefined);
    }
  });
});
