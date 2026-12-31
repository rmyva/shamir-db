/**
 * Round numeric-fkts16d (task #2353, chunk 3): the `InternerDumpOp` /
 * `InternerTouchOp` payloads through the `BatchOp` adapter (op-60/61),
 * byte-exact against the Rust goldens `batch_op_tests.rs` 831-851:
 * - op 60 dump repo "main" since=5 Inc=16 zero bytes =
 *   `81 3c 83 00 a4 6d 61 69 6e 01 05 02 c4 10` + 16×00;
 * - op 61 touch repo "main" names ["age","name"] Inc=16 zero bytes =
 *   `81 3d 83 00 a4 6d 61 69 6e 01 92 a3 61 67 65 a4 6e 61 6d 65 02 c4 10` + 16×00.
 *
 * Also pinned: the transport's payload form (`wireDictionaryTransport`,
 * dictionary-execute.ts) encodes through the same tables, the Rust
 * duplicate/unknown member refusals (interner_ops.rs visitors), and the
 * touch Inc fence refuses missing/15/17-byte incarnations.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../wire-dict/primitives/errors.js';
import { StrictReader } from '../wire-dict/primitives/reader.js';
import { WireWriter } from '../wire-dict/primitives/writer.js';
import { readSliceValue, writeSliceValue, sliceDepthBudget } from '../wire-dict/root/nested.js';
import { migrationFloat as float } from '../../builders/admin/schema-migration/model/float.js';
import { insert } from '../../builders/write/write.js';
import { collectFieldNames, wireDictionaryTransport } from '../dictionary/dictionary-execute.js';
import { lowerDbRequest } from '../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';

/** The all-zero 16-byte incarnation fence of the goldens. */
const INC = new Uint8Array(16);

const INC16 = [0xc4, 0x10, ...new Array<number>(16).fill(0)];

/** batch_op_tests.rs 831-841: the op-60 dump golden (full form). */
const DUMP_GOLDEN = [0x81, 0x3c, 0x83, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x01, 0x05, 0x02, ...INC16];

/** batch_op_tests.rs 842-851: the op-61 touch golden. */
const TOUCH_GOLDEN = [
  0x81, 0x3d, 0x83, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x01, 0x92, 0xa3, 0x61, 0x67, 0x65,
  0xa4, 0x6e, 0x61, 0x6d, 0x65, 0x02, ...INC16,
];

function bytes(array: readonly number[]): Uint8Array {
  return new Uint8Array(array);
}

function hexOf(value: Uint8Array): string {
  return Array.from(value).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function readSlice(array: readonly number[], type: string): unknown {
  const reader = new StrictReader(bytes(array));
  const value = readSliceValue(reader, type, sliceDepthBudget());
  reader.finish();
  return value;
}

function writeSlice(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, sliceDepthBudget());
  return hexOf(writer.finish());
}

describe('numeric-fkts16d: the interner dump/touch BatchOp payloads', () => {
  it('the op-60 dump golden encodes byte-exactly and decodes back', () => {
    expect(writeSlice('BatchOp', {
      variant: 'interner_dump',
      interner_dump: 'main',
      since: 5,
      incarnation: INC,
    })).toBe(hexOf(bytes(DUMP_GOLDEN)));
    const decoded = readSlice(DUMP_GOLDEN, 'BatchOp') as Record<string, unknown>;
    expect(decoded['variant']).toBe('interner_dump');
    expect(decoded['interner_dump']).toBe('main');
    expect(decoded['since']).toBe(5);
    expect(decoded['incarnation']).toEqual(INC);
    expect(writeSlice('BatchOp', decoded)).toBe(hexOf(bytes(DUMP_GOLDEN)));
  });

  it('the op-61 touch golden encodes byte-exactly and decodes back', () => {
    expect(writeSlice('BatchOp', {
      variant: 'interner_touch',
      interner_touch: 'main',
      names: ['age', 'name'],
      incarnation: INC,
    })).toBe(hexOf(bytes(TOUCH_GOLDEN)));
    const decoded = readSlice(TOUCH_GOLDEN, 'BatchOp') as Record<string, unknown>;
    expect(decoded['variant']).toBe('interner_touch');
    expect(decoded['interner_touch']).toBe('main');
    expect(decoded['names']).toEqual(['age', 'name']);
    expect(decoded['incarnation']).toEqual(INC);
    expect(writeSlice('BatchOp', decoded)).toBe(hexOf(bytes(TOUCH_GOLDEN)));
  });

  it('touch refuses a missing, 15-byte or 17-byte Inc fence', () => {
    // Missing (required member): the Rust `missing field` path — invalid-shape.
    try {
      writeSlice('BatchOp', { variant: 'interner_touch', interner_touch: 'main', names: ['age'] });
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('invalid-shape');
    }
    // Wrong length: the bin16 terminal refuses before any byte is written.
    for (const length of [15, 17]) {
      expect(() => writeSlice('BatchOp', {
        variant: 'interner_touch',
        interner_touch: 'main',
        names: ['age'],
        incarnation: new Uint8Array(length),
      })).toThrowError(/exactly 16 bytes/);
    }
  });

  it('dump decodes the full form (no members 1/2), since-only and the delta form', () => {
    // Full form: both option members absent -> the Rust None (null) named form.
    const full = [0x81, 0x3c, 0x81, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e];
    const fullDecoded = readSlice(full, 'BatchOp') as Record<string, unknown>;
    expect(fullDecoded).toEqual({
      variant: 'interner_dump',
      interner_dump: 'main',
      since: null,
      incarnation: null,
    });
    expect(writeSlice('BatchOp', fullDecoded)).toBe(hexOf(bytes(full)));
    // Since-only: member 1 present, member 2 absent.
    const sinceOnly = [0x81, 0x3c, 0x82, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x01, 0x05];
    const sinceDecoded = readSlice(sinceOnly, 'BatchOp') as Record<string, unknown>;
    expect(sinceDecoded['since']).toBe(5);
    expect(sinceDecoded['incarnation']).toBeNull();
    expect(writeSlice('BatchOp', sinceDecoded)).toBe(hexOf(bytes(sinceOnly)));
    // Delta form is the golden full form itself (both members present).
    expect((readSlice(DUMP_GOLDEN, 'BatchOp') as Record<string, unknown>)['incarnation']).toEqual(INC);
  });

  it('duplicate and unknown member ids are refused for both ops (decode class)', () => {
    // Duplicate repo member (0 twice), touch.
    const touchDuplicate = [0x81, 0x3d, 0x84, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x00, 0xa4,
      0x6d, 0x61, 0x69, 0x6e, 0x01, 0x92, 0xa3, 0x61, 0x67, 0x65, 0x02, ...INC16];
    try {
      readSlice(touchDuplicate, 'BatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Unknown member 3, touch (deny_unknown_fields tables).
    const touchUnknown = [0x81, 0x3d, 0x84, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x01, 0x92,
      0xa3, 0x61, 0x67, 0x65, 0x02, ...INC16, 0x03, 0xc0];
    try {
      readSlice(touchUnknown, 'BatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Duplicate `since` member (1 twice), dump.
    const dumpDuplicate = [0x81, 0x3c, 0x84, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x01, 0x05,
      0x01, 0x06, 0x02, ...INC16];
    try {
      readSlice(dumpDuplicate, 'BatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Unknown member 3, dump.
    const dumpUnknown = [0x81, 0x3c, 0x84, 0x00, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0x01, 0x05,
      0x02, ...INC16, 0x03, 0xc0];
    try {
      readSlice(dumpUnknown, 'BatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });

  it('wireDictionaryTransport builds payloads that encode to the golden bytes and parses the receipts', async () => {
    /** batch_op_tests.rs record-21 kind-61 receipt: {0:61, 1:Inc, 2:high, 3:[7,9]}. */
    const receipt61 = { 0: 61n, 1: INC, 2: 9n, 3: [7n, 9n] };
    /** batch_op_tests.rs record-21 kind-60 receipt: {0:60, 1:Inc, 2:W, 3:[[F,name]]}. */
    const receipt60 = { 0: 60n, 1: INC, 2: 7n, 3: [[7n, 'age']] };
    const transport = wireDictionaryTransport(async (_db, batch) => {
      const queries = (batch as Record<string, Record<string, Record<string, unknown>>>)['queries'];
      const touchEntry = queries['_dict_touch'];
      if (touchEntry !== undefined) {
        // The payload the transport builds encodes to the op-61 golden bytes.
        expect(writeSlice('BatchOp', {
          variant: 'interner_touch',
          ...touchEntry,
        })).toBe(hexOf(bytes(TOUCH_GOLDEN)));
      }
      const dumpEntry = queries['_dict_dump'];
      if (dumpEntry !== undefined) {
        // A full dump carries only the repo: op 60, ONE member (no since, no Inc).
        expect(writeSlice('BatchOp', {
          variant: 'interner_dump',
          ...dumpEntry,
        })).toBe('813c8100a46d61696e');
      }
      return {
        results: {
          _dict_touch: { records: [receipt61] },
          _dict_dump: { records: [receipt60] },
        },
      } as never;
    });
    // The transport touches with the exact names (minted ids in order) and
    // dumps back a snapshot with the receipt's identity filled in.
    await expect(transport.touch('db0', 'main', ['age', 'name'], INC)).resolves.toEqual([7n, 9n]);
    await expect(transport.dump('db0', 'main')).resolves.toMatchObject({
      database: 'db0', repo: 'main', watermark: 7n, complete: true, entries: [[7n, 'age']],
    });
  });
});

describe('the dial bridge lowers the op-61 touch with its Inc fence', () => {
  const request = (incarnation: unknown) => ({
    op: 'execute',
    query_version: 4,
    db: 'app',
    batch: { id: 1, queries: { _dict_touch: { interner_touch: 'main', names: ['age'], incarnation } } },
  });

  it('accepts a 16-byte Inc and refuses any other width', () => {
    expect(() => lowerDbRequest(request(INC))).not.toThrow();
    expect(() => lowerDbRequest(request(new Uint8Array(15)))).toThrow(/bin16/);
    expect(() => lowerDbRequest(request(new Uint8Array(17)))).toThrow(/bin16/);
  });
});

describe('the field names of a record', () => {
  it('are those of its maps, not of its floats and bytes', () => {
    const names = new Map<string, string[]>();
    const row = { score: float(5), body: new Uint8Array([1, 2]) as never, address: { zip: 1 } };
    collectFieldNames({ ...insert('users', row) }, names);
    expect(names).toEqual(new Map([['main', ['score', 'body', 'address', 'zip']]]));
  });
});
