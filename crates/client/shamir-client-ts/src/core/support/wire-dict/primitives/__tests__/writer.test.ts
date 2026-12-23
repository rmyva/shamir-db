import { describe, expect, it } from 'vitest';

import { StrictReader, type WireValue } from '../reader.js';
import { WireStrictError } from '../errors.js';
import { WireWriter } from '../writer.js';

/** Lowercase hex dump, one space per byte, for hand-derived vectors. */
function hex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join(' ');
}

/** Write with a fresh writer and return the finished buffer. */
function written(write: (writer: WireWriter) => void): Uint8Array {
  const writer = new WireWriter();
  write(writer);
  return writer.finish();
}

/** All writer bytes through the strict reader, then assert it is exhausted. */
function roundTrip(bytes: Uint8Array, read: (reader: StrictReader) => void): void {
  const reader = new StrictReader(bytes);
  read(reader);
  reader.finish();
}

describe('WireWriter: unsigned integers (shortest marker)', () => {
  const cases: ReadonlyArray<{ value: number | bigint; bytes: number[] }> = [
    { value: 0, bytes: [0x00] },
    { value: 127, bytes: [0x7f] },
    { value: 128, bytes: [0xcc, 0x80] },
    { value: 255, bytes: [0xcc, 0xff] },
    { value: 256, bytes: [0xcd, 0x01, 0x00] },
    { value: 65535, bytes: [0xcd, 0xff, 0xff] },
    { value: 65536, bytes: [0xce, 0x00, 0x01, 0x00, 0x00] },
    { value: 4294967295, bytes: [0xce, 0xff, 0xff, 0xff, 0xff] },
    { value: 4294967296, bytes: [0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00] },
    { value: 0xff_ff_ff_ff_ff_ff_ff_ffn, bytes: [0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff] },
    { value: Number.MAX_SAFE_INTEGER, bytes: [0xcf, 0x00, 0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff] },
  ];

  for (const { value, bytes } of cases) {
    it(`writes ${value} as ${hex(new Uint8Array(bytes))}`, () => {
      expect(hex(written((w) => w.writeUnsigned(value)))).toBe(hex(new Uint8Array(bytes)));
    });
    it(`round trips ${value} through readIdentifier`, () => {
      const bytesOut = written((w) => w.writeUnsigned(value));
      roundTrip(bytesOut, (reader) => {
        const expected = typeof value === 'bigint' && value > BigInt(Number.MAX_SAFE_INTEGER) ? value : Number(value);
        expect(reader.readIdentifier()).toBe(expected);
      });
    });
  }
});

describe('WireWriter: signed integers (shortest marker)', () => {
  const cases: ReadonlyArray<{ value: number | bigint; bytes: number[] }> = [
    { value: -1, bytes: [0xff] },
    { value: -32, bytes: [0xe0] },
    { value: -33, bytes: [0xd0, 0xdf] },
    { value: -128, bytes: [0xd0, 0x80] },
    { value: -129, bytes: [0xd1, 0xff, 0x7f] },
    { value: -32768, bytes: [0xd1, 0x80, 0x00] },
    { value: -32769, bytes: [0xd2, 0xff, 0xff, 0x7f, 0xff] },
    { value: -2147483648, bytes: [0xd2, 0x80, 0x00, 0x00, 0x00] },
    { value: -2147483649, bytes: [0xd3, 0xff, 0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff] },
    { value: -0x80_00_00_00_00_00_00_00n, bytes: [0xd3, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00] },
    { value: 5, bytes: [0x05] },
  ];

  for (const { value, bytes } of cases) {
    it(`writes ${value} as ${hex(new Uint8Array(bytes))}`, () => {
      expect(hex(written((w) => w.writeSigned(value)))).toBe(hex(new Uint8Array(bytes)));
    });
    it(`round trips ${value}`, () => {
      const bytesOut = written((w) => w.writeSigned(value));
      if (typeof value === 'number' && value >= 0) {
        // Non-negative signed values use the unsigned markers.
        roundTrip(bytesOut, (reader) => {
          expect(reader.readIdentifier()).toBe(value);
        });
      } else {
        // Negative markers are not wire identifiers: decode via readValue and
        // compare the parsed value (wide integers arrive as bigint).
        roundTrip(bytesOut, (reader) => {
          expect(reader.readValue()).toBe(value);
        });
      }
    });
  }
});

describe('WireWriter: floats', () => {
  it('writes float64 1.5 as cb 3f f8 00 00 00 00 00 00', () => {
    expect(hex(written((w) => w.writeF64(1.5)))).toBe('cb 3f f8 00 00 00 00 00 00');
  });

  it('round trips float64 1.5', () => {
    const bytes = written((w) => w.writeF64(1.5));
    roundTrip(bytes, (reader) => {
      expect(reader.readF64()).toBe(1.5);
    });
  });

  it('writes explicit float32 1.5 as ca 3f c0 00 00', () => {
    expect(hex(written((w) => w.writeF32(1.5)))).toBe('ca 3f c0 00 00');
  });

  it('round trips float32 via readF32', () => {
    const bytes = written((w) => w.writeF32(1.5));
    roundTrip(bytes, (reader) => {
      expect(reader.readF32()).toBe(Math.fround(1.5));
    });
  });

  it('writes inexact float32 0.1 as ca 3d cc cc cd', () => {
    // 0.1f32: exponent 123 (unbiased -4) → 0x3d800000; the 23-bit fraction is
    // the nearest-even rounding of the repeating 1.1001100110011…₂ × 2⁻⁴
    // mantissa pattern: the raw fraction 5,033,164.8 rounds up to 5,033,165 =
    // 0x4ccccd — total 0x3dcccccd. The bytes are hand-derived, not read back
    // from Math.fround.
    const bytes = written((w) => w.writeF32(0.1));
    expect(hex(bytes)).toBe('ca 3d cc cc cd');
    roundTrip(bytes, (reader) => {
      expect(reader.readF32()).toBe(Math.fround(0.1));
    });
    // float64 stays float64-only: readF64 rejects the float32 marker with a
    // marker-specific message. A fresh reader is used so the rejection is the
    // marker check, not exhausted input.
    const f64Reader = new StrictReader(bytes);
    expect(() => f64Reader.readF64()).toThrowError(
      new WireStrictError('decode', 'float32 is not accepted on the strict wire reader'),
    );
    // Control: a complete float64 value (marker 0xcb + eight payload bytes)
    // decodes fine, proving the rejection above is specific to marker 0xca.
    const f64Control = new StrictReader(written((w) => w.writeF64(0.1)));
    expect(f64Control.readF64()).toBe(0.1);
    f64Control.finish();
  });
});

describe('WireWriter: bool and nil', () => {
  it('writes true, false and nil', () => {
    const bytes = written((w) => {
      w.writeBool(true);
      w.writeBool(false);
      w.writeNil();
    });
    expect(hex(bytes)).toBe('c3 c2 c0');
    roundTrip(bytes, (reader) => {
      expect(reader.readBool()).toBe(true);
      expect(reader.readBool()).toBe(false);
      reader.readNil();
    });
  });
});

describe('WireWriter: strings', () => {
  const cases: ReadonlyArray<{ length: number; header: number[]; total: number }> = [
    { length: 0, header: [0xa0], total: 1 },
    { length: 31, header: [0xbf], total: 32 },
    { length: 32, header: [0xd9, 0x20], total: 34 },
    { length: 255, header: [0xd9, 0xff], total: 257 },
    { length: 256, header: [0xda, 0x01, 0x00], total: 259 },
  ];

  for (const { length, header, total } of cases) {
    it(`writes a ${length}-byte string with header ${hex(new Uint8Array(header))}`, () => {
      const bytes = written((w) => w.writeStr('a'.repeat(length)));
      expect(bytes.length).toBe(total);
      expect(Array.from(bytes.slice(0, header.length))).toEqual(header);
    });
    it(`round trips a ${length}-byte string`, () => {
      const value = 'a'.repeat(length);
      const bytes = written((w) => w.writeStr(value));
      roundTrip(bytes, (reader) => {
        expect(reader.readStr()).toBe(value);
      });
    });
  }

  it('round trips a string beginning with U+FEFF exactly (no BOM stripping)', () => {
    const value = '\uFEFFlead';
    const bytes = written((w) => w.writeStr(value));
    roundTrip(bytes, (reader) => {
      expect(reader.readStr()).toBe(value);
    });
  });

  it('measures the UTF-8 byte length, not the code-point count', () => {
    const bytes = written((w) => w.writeStr('é'));
    expect(hex(bytes)).toBe('a2 c3 a9');
    roundTrip(bytes, (reader) => {
      expect(reader.readStr()).toBe('é');
    });
  });
});

describe('WireWriter: bin', () => {
  const cases: ReadonlyArray<{ length: number; header: number[]; total: number }> = [
    { length: 0, header: [0xc4, 0x00], total: 2 },
    { length: 255, header: [0xc4, 0xff], total: 257 },
    { length: 256, header: [0xc5, 0x01, 0x00], total: 259 },
  ];

  for (const { length, header, total } of cases) {
    it(`writes ${length} bin bytes with header ${hex(new Uint8Array(header))}`, () => {
      const payload = new Uint8Array(length).fill(0xab);
      const bytes = written((w) => w.writeBin(payload));
      expect(bytes.length).toBe(total);
      expect(Array.from(bytes.slice(0, header.length))).toEqual(header);
    });
    it(`round trips ${length} bin bytes`, () => {
      const payload = new Uint8Array(length).fill(0xab);
      const bytes = written((w) => w.writeBin(payload));
      roundTrip(bytes, (reader) => {
        expect(reader.readBin()).toEqual(payload);
      });
    });
  }
});

describe('WireWriter: map and array headers', () => {
  const mapCases: ReadonlyArray<{ count: number; bytes: number[] }> = [
    { count: 15, bytes: [0x8f] },
    { count: 16, bytes: [0xde, 0x00, 0x10] },
    { count: 65535, bytes: [0xde, 0xff, 0xff] },
    { count: 65536, bytes: [0xdf, 0x00, 0x01, 0x00, 0x00] },
  ];
  const arrayCases: ReadonlyArray<{ count: number; bytes: number[] }> = [
    { count: 15, bytes: [0x9f] },
    { count: 16, bytes: [0xdc, 0x00, 0x10] },
    { count: 65535, bytes: [0xdc, 0xff, 0xff] },
    { count: 65536, bytes: [0xdd, 0x00, 0x01, 0x00, 0x00] },
  ];

  for (const { count, bytes } of mapCases) {
    it(`writes map header ${count} as ${hex(new Uint8Array(bytes))}`, () => {
      expect(hex(written((w) => w.writeMapHeader(count)))).toBe(hex(new Uint8Array(bytes)));
    });
    it(`round trips map header ${count}`, () => {
      const out = written((w) => w.writeMapHeader(count));
      roundTrip(out, (reader) => {
        expect(reader.readMapHeader()).toBe(count);
      });
    });
  }

  for (const { count, bytes } of arrayCases) {
    it(`writes array header ${count} as ${hex(new Uint8Array(bytes))}`, () => {
      expect(hex(written((w) => w.writeArrayHeader(count)))).toBe(hex(new Uint8Array(bytes)));
    });
    it(`round trips array header ${count}`, () => {
      const out = written((w) => w.writeArrayHeader(count));
      roundTrip(out, (reader) => {
        expect(reader.readArrayHeader()).toBe(count);
      });
    });
  }
});

describe('WireWriter: ext', () => {
  it('writes a 1-byte payload as fixext1', () => {
    const data = new Uint8Array([0xab]);
    const bytes = written((w) => w.writeExt(5, data));
    expect(hex(bytes)).toBe('d4 05 ab');
    roundTrip(bytes, (reader) => {
      const ext = reader.readExt(new Set([5]));
      expect(ext.extType).toBe(5);
      expect(Array.from(ext.data)).toEqual([0xab]);
    });
  });

  it('writes a 3-byte payload as ext8', () => {
    const data = new Uint8Array([0x01, 0x02, 0x03]);
    const bytes = written((w) => w.writeExt(5, data));
    expect(bytes.length).toBe(6);
    expect(hex(bytes)).toBe('c7 03 05 01 02 03');
    roundTrip(bytes, (reader) => {
      const ext = reader.readExt(new Set([5]));
      expect(ext.extType).toBe(5);
      expect(ext.data).toEqual(data);
    });
  });

  it('writes a 16-byte payload as fixext16', () => {
    const data = new Uint8Array(16).fill(0x77);
    const bytes = written((w) => w.writeExt(-1, data));
    expect(bytes.length).toBe(18);
    expect(hex(bytes.slice(0, 2))).toBe('d8 ff');
    roundTrip(bytes, (reader) => {
      const ext = reader.readExt(new Set([-1]));
      expect(ext.extType).toBe(-1);
      expect(ext.data).toEqual(data);
    });
  });
});

describe('WireWriter: ext type zero is legal at any payload length', () => {
  it('writes ext type 0 with a 3-byte payload as ext8', () => {
    const bytes = written((w) => w.writeExt(0, new Uint8Array([0x01, 0x02, 0x03])));
    expect(hex(bytes)).toBe('c7 03 00 01 02 03');
    roundTrip(bytes, (reader) => {
      const ext = reader.readExt(new Set([0]));
      expect(ext.extType).toBe(0);
      expect(Array.from(ext.data)).toEqual([1, 2, 3]);
    });
  });
});

describe('WireWriter: integer-key oracle', () => {
  it('writes {0: "a"} with an integer key, not a string key', () => {
    const bytes = written((w) => {
      w.writeMapHeader(1);
      w.writeUnsigned(0);
      w.writeStr('a');
    });
    expect(hex(bytes)).toBe('81 00 a1 61');
    roundTrip(bytes, (reader) => {
      expect(reader.readMapHeader()).toBe(1);
      expect(reader.readIdentifier()).toBe(0);
      expect(reader.readStr()).toBe('a');
    });
  });
});

describe('WireWriter: finish concatenates chunks', () => {
  it('returns one buffer across many writes and resets for reuse', () => {
    const writer = new WireWriter();
    writer.writeUnsigned(1);
    writer.writeStr('ab');
    writer.writeSigned(-1);
    const bytes = writer.finish();
    expect(Array.from(bytes)).toEqual([0x01, 0xa2, 0x61, 0x62, 0xff]);
    expect(writer.finish().length).toBe(0);
    writer.writeBool(true);
    expect(Array.from(writer.finish())).toEqual([0xc3]);
  });
});

describe('WireWriter: range rejections (RangeError, never a wrap)', () => {
  const rejections: ReadonlyArray<{ name: string; write: (w: WireWriter) => void }> = [
    { name: 'writeUnsigned(-1)', write: (w) => w.writeUnsigned(-1) },
    { name: 'writeUnsigned(2**64)', write: (w) => w.writeUnsigned(0x1_00_00_00_00_00_00_00_00n) },
    { name: 'writeUnsigned(2**53 as number)', write: (w) => w.writeUnsigned(2 ** 53) },
    { name: 'writeUnsigned(1.5)', write: (w) => w.writeUnsigned(1.5) },
    { name: 'writeUnsigned(NaN)', write: (w) => w.writeUnsigned(Number.NaN) },
    { name: 'writeUnsigned(Infinity)', write: (w) => w.writeUnsigned(Number.POSITIVE_INFINITY) },
    { name: 'writeSigned(i64 min - 1)', write: (w) => w.writeSigned(-0x80_00_00_00_00_00_00_00n - 1n) },
    { name: 'writeSigned(2**63)', write: (w) => w.writeSigned(0x80_00_00_00_00_00_00_00n) },
    { name: 'writeSigned(i64 max + 1)', write: (w) => w.writeSigned(0x7f_ff_ff_ff_ff_ff_ff_ffn + 1n) },
    { name: 'writeSigned(Number.MIN_SAFE_INTEGER - 1)', write: (w) => w.writeSigned(Number.MIN_SAFE_INTEGER - 1) },
    { name: 'writeSigned(1.5)', write: (w) => w.writeSigned(1.5) },
    { name: 'writeF64(NaN)', write: (w) => w.writeF64(Number.NaN) },
    { name: 'writeF64(Infinity)', write: (w) => w.writeF64(Number.POSITIVE_INFINITY) },
    { name: 'writeF32(Infinity)', write: (w) => w.writeF32(Number.NEGATIVE_INFINITY) },
    { name: 'writeF32(Number.MAX_VALUE) overflow', write: (w) => w.writeF32(Number.MAX_VALUE) },
    { name: 'writeF32(-Number.MAX_VALUE) overflow', write: (w) => w.writeF32(-Number.MAX_VALUE) },
    { name: 'writeMapHeader(-1)', write: (w) => w.writeMapHeader(-1) },
    { name: 'writeMapHeader(1.5)', write: (w) => w.writeMapHeader(1.5) },
    { name: 'writeMapHeader(2**32)', write: (w) => w.writeMapHeader(2 ** 32) },
    { name: 'writeArrayHeader(-1)', write: (w) => w.writeArrayHeader(-1) },
    { name: 'writeArrayHeader(2**32)', write: (w) => w.writeArrayHeader(2 ** 32) },
    { name: 'writeExt(128, 1 byte)', write: (w) => w.writeExt(128, new Uint8Array(1)) },
    { name: 'writeExt(-129, 1 byte)', write: (w) => w.writeExt(-129, new Uint8Array(1)) },
  ];

  for (const { name, write } of rejections) {
    it(`rejects ${name} with a RangeError`, () => {
      expect(() => write(new WireWriter())).toThrow(RangeError);
    });
  }
});

// ── generic WireValue tree re-encoding ───────────────────────────────────────

/** Read one value with the generic reader, then re-encode it with writeValue. */
function reEncode(bytes: Uint8Array): Uint8Array {
  const reader = new StrictReader(bytes);
  const value = reader.readValue();
  reader.finish();
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

describe('WireWriter: writeValue round trips (byte-exact)', () => {
  it('preserves a mixed tree: array, integer/string keys, bin vs str, ext', () => {
    // [ {0: bin(2), "k": "v"}, ext(5, 1 byte), -1, true, nil ]
    const bytes = written((w) => {
      w.writeArrayHeader(5);
      w.writeMapHeader(2);
      w.writeUnsigned(0);
      w.writeBin(new Uint8Array([0x01, 0x02]));
      w.writeStr('k');
      w.writeStr('v');
      w.writeExt(5, new Uint8Array([0xab]));
      w.writeSigned(-1);
      w.writeBool(true);
      w.writeNil();
    });
    expect(hex(reEncode(bytes))).toBe(hex(bytes));
  });

  it('distinguishes {0: "a"} (integer key) from {"0": "a"} (string key)', () => {
    const integerKey = written((w) => {
      w.writeMapHeader(1);
      w.writeUnsigned(0);
      w.writeStr('a');
    });
    const stringKey = written((w) => {
      w.writeMapHeader(1);
      w.writeStr('0');
      w.writeStr('a');
    });
    expect(hex(integerKey)).toBe('81 00 a1 61');
    expect(hex(stringKey)).toBe('81 a1 30 a1 61');
    expect(hex(reEncode(integerKey))).toBe(hex(integerKey));
    expect(hex(reEncode(stringKey))).toBe(hex(stringKey));
  });

  it('preserves wire map entry order', () => {
    // {2: "b", 1: "a"} — deliberately not key-sorted.
    const bytes = written((w) => {
      w.writeMapHeader(2);
      w.writeUnsigned(2);
      w.writeStr('b');
      w.writeUnsigned(1);
      w.writeStr('a');
    });
    const roundTripped = reEncode(bytes);
    expect(hex(roundTripped)).toBe(hex(bytes));
    const reader = new StrictReader(roundTripped);
    expect(reader.readValue()).toEqual({
      entries: [
        { key: 2, value: 'b' },
        { key: 1, value: 'a' },
      ],
    });
    reader.finish();
  });

  it('keeps integers on the shortest marker through a round trip', () => {
    // [uint16 256, negative fixint -1, uint64 max]
    const bytes = written((w) => {
      w.writeArrayHeader(3);
      w.writeUnsigned(256);
      w.writeSigned(-1);
      w.writeUnsigned(0xff_ff_ff_ff_ff_ff_ff_ffn);
    });
    expect(hex(reEncode(bytes))).toBe('93 cd 01 00 ff cf ff ff ff ff ff ff ff ff');
  });

  it('keeps the float32 marker and the float64 marker apart', () => {
    const f32 = written((w) => w.writeF32(1.5));
    const f64 = written((w) => w.writeF64(1));
    expect(hex(f32)).toBe('ca 3f c0 00 00');
    expect(hex(f64)).toBe('cb 3f f0 00 00 00 00 00 00');
    expect(hex(reEncode(f32))).toBe(hex(f32));
    expect(hex(reEncode(f64))).toBe(hex(f64));
  });

  it('encodes a plain non-integer number as float64 and an integer as fixint', () => {
    const writer = new WireWriter();
    writer.writeValue(1.5 satisfies WireValue);
    writer.writeValue(7 satisfies WireValue);
    expect(hex(writer.finish())).toBe('cb 3f f8 00 00 00 00 00 00 07');
  });

  it('routes nonnegative bigint through writeUnsigned (u64 max shortest bytes)', () => {
    const writer = new WireWriter();
    writer.writeValue(0xff_ff_ff_ff_ff_ff_ff_ffn satisfies WireValue);
    const bytes = writer.finish();
    expect(hex(bytes)).toBe('cf ff ff ff ff ff ff ff ff');
    roundTrip(bytes, (reader) => {
      expect(reader.readValue()).toBe(0xff_ff_ff_ff_ff_ff_ff_ffn);
    });
  });

  it('routes negative bigint through writeSigned', () => {
    const writer = new WireWriter();
    writer.writeValue(-33n satisfies WireValue);
    const bytes = writer.finish();
    expect(hex(bytes)).toBe('d0 df');
    roundTrip(bytes, (reader) => {
      // the generic reader returns a safe-range negative as a plain number
      expect(reader.readValue()).toBe(-33);
    });
  });

  it('re-encodes a map with a u64-max integer key byte-exactly', () => {
    const bytes = written((w) => {
      w.writeMapHeader(1);
      w.writeUnsigned(0xff_ff_ff_ff_ff_ff_ff_ffn);
      w.writeStr('v');
    });
    expect(hex(bytes)).toBe('81 cf ff ff ff ff ff ff ff ff a1 76');
    expect(hex(reEncode(bytes))).toBe(hex(bytes));
  });

  it('rejects a value it cannot encode with a TypeError', () => {
    // A symbol is not part of the WireValue union; the terminal branch throws.
    const bogus = { toString: 42 } as unknown as WireValue;
    expect(() => new WireWriter().writeValue(bogus)).toThrow(TypeError);
  });
});
