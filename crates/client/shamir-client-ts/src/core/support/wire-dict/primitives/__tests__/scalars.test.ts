import { describe, expect, it } from 'vitest';

import { StrictReader } from '../reader.js';
import { WireStrictError } from '../errors.js';
import { WireWriter } from '../writer.js';
import { writeScalar, type ScalarType } from '../scalars.js';

/** Encode exactly one scalar and return its canonical bytes. */
function encode(type: ScalarType, value: number | bigint | boolean): Uint8Array {
  const writer = new WireWriter();
  writeScalar(writer, type, value);
  return writer.finish();
}

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join(' ');
}

describe('writeScalar: canonical width bytes for every declared type', () => {
  it('u8 — small values are the bare positive fixint, large use uint8', () => {
    expect(hex(encode('u8', 0))).toBe('00');
    expect(hex(encode('u8', 127))).toBe('7f');
    expect(hex(encode('u8', 128))).toBe('cc 80');
    expect(hex(encode('u8', 255))).toBe('cc ff');
    expect(hex(encode('u8', 255n))).toBe('cc ff');
  });

  it('u16 — values above u8 use uint16 even when the declared width is wider', () => {
    expect(hex(encode('u16', 255))).toBe('cc ff');
    expect(hex(encode('u16', 256))).toBe('cd 01 00');
    expect(hex(encode('u16', 65535))).toBe('cd ff ff');
    expect(hex(encode('u16', 65535n))).toBe('cd ff ff');
  });

  it('u32 — uint16-width values stay short, larger use uint32', () => {
    expect(hex(encode('u32', 65535))).toBe('cd ff ff');
    expect(hex(encode('u32', 65536))).toBe('ce 00 01 00 00');
    expect(hex(encode('u32', 4294967295))).toBe('ce ff ff ff ff');
    expect(hex(encode('u32', 4294967295n))).toBe('ce ff ff ff ff');
  });

  it('u64 — a small value is the single fixint byte; 2^63 and the maximum are nine bytes', () => {
    expect(hex(encode('u64', 5))).toBe('05');
    expect(hex(encode('u64', 5n))).toBe('05');
    // 2n ** 63n = 0x8000000000000000
    expect(hex(encode('u64', 2n ** 63n))).toBe('cf 80 00 00 00 00 00 00 00');
    // u64 maximum = 0xffffffffffffffff
    expect(hex(encode('u64', 2n ** 64n - 1n))).toBe('cf ff ff ff ff ff ff ff ff');
  });

  it('i8 — negative fixint for -32..-1, int8 below', () => {
    expect(hex(encode('i8', -1))).toBe('ff');
    expect(hex(encode('i8', -32))).toBe('e0');
    expect(hex(encode('i8', -33))).toBe('d0 df');
    expect(hex(encode('i8', -128))).toBe('d0 80');
    expect(hex(encode('i8', 127))).toBe('7f');
    expect(hex(encode('i8', -128n))).toBe('d0 80');
  });

  it('i16 — int16 below int8 range, shortest form above', () => {
    expect(hex(encode('i16', -128))).toBe('d0 80');
    expect(hex(encode('i16', -129))).toBe('d1 ff 7f');
    expect(hex(encode('i16', -32768))).toBe('d1 80 00');
    expect(hex(encode('i16', 32767))).toBe('cd 7f ff');
    expect(hex(encode('i16', -32768n))).toBe('d1 80 00');
  });

  it('i32 — int32 below int16 range, shortest form above', () => {
    expect(hex(encode('i32', -32768))).toBe('d1 80 00');
    expect(hex(encode('i32', -32769))).toBe('d2 ff ff 7f ff');
    expect(hex(encode('i32', -2147483648))).toBe('d2 80 00 00 00');
    expect(hex(encode('i32', 2147483647))).toBe('ce 7f ff ff ff');
    expect(hex(encode('i32', -2147483648n))).toBe('d2 80 00 00 00');
  });

  it('i64 — a small negative is the single negative-fixint byte; the minimum and maximum are nine bytes', () => {
    expect(hex(encode('i64', -1))).toBe('ff');
    expect(hex(encode('i64', -1n))).toBe('ff');
    expect(hex(encode('i64', 42))).toBe('2a');
    // i64 minimum = -0x8000000000000000
    expect(hex(encode('i64', -(2n ** 63n)))).toBe('d3 80 00 00 00 00 00 00 00');
    // i64 maximum = 0x7fffffffffffffff is nonnegative, so it uses the unsigned shortest form: uint64 marker + eight payload bytes
    expect(hex(encode('i64', 2n ** 63n - 1n))).toBe('cf 7f ff ff ff ff ff ff ff');
  });

  it('f32 — the explicit float32 form: 0xca plus four big-endian bytes', () => {
    // 1.5f32 = 0x3fc00000
    expect(hex(encode('f32', 1.5))).toBe('ca 3f c0 00 00');
    expect(hex(encode('f32', 2))).toBe('ca 40 00 00 00');
    // Inexact case: 0.1f32 rounds nearest-even to 0x3dcccccd (exponent field
    // 123 for 2^-4; repeating 1001100 fraction pattern: raw fraction
    // 5,033,164.8 rounds up to 5,033,165 = 0x4ccccd).
    expect(hex(encode('f32', 0.1))).toBe('ca 3d cc cc cd');
  });

  it('f64 — ALWAYS the nine-byte float64 form, even for whole numbers', () => {
    // 1 = 0x3ff0000000000000
    expect(hex(encode('f64', 1))).toBe('cb 3f f0 00 00 00 00 00 00');
    // 1.5 = 0x3ff8000000000000
    expect(hex(encode('f64', 1.5))).toBe('cb 3f f8 00 00 00 00 00 00');
    expect(hex(encode('f64', 0))).toBe('cb 00 00 00 00 00 00 00 00');
  });

  it('bool — the exact true/false markers', () => {
    expect(hex(encode('bool', true))).toBe('c3');
    expect(hex(encode('bool', false))).toBe('c2');
  });
});

describe('writeScalar: range and type enforcement', () => {
  it('rejects values above the declared range', () => {
    expect(() => encode('u8', 256)).toThrow(RangeError);
    expect(() => encode('u8', -1)).toThrow(RangeError);
    expect(() => encode('i8', 128)).toThrow(RangeError);
    expect(() => encode('i8', -129)).toThrow(RangeError);
    expect(() => encode('u16', 65536)).toThrow(RangeError);
    expect(() => encode('i16', 32768)).toThrow(RangeError);
    expect(() => encode('i16', -32769)).toThrow(RangeError);
    expect(() => encode('u32', 4294967296)).toThrow(RangeError);
    expect(() => encode('i32', 2147483648)).toThrow(RangeError);
    expect(() => encode('i32', -2147483649)).toThrow(RangeError);
    expect(() => encode('u64', 2n ** 64n)).toThrow(RangeError);
    expect(() => encode('u64', -1n)).toThrow(RangeError);
    expect(() => encode('i64', 2n ** 63n)).toThrow(RangeError);
    expect(() => encode('i64', -(2n ** 63n) - 1n)).toThrow(RangeError);
  });

  it('rejects a number beyond the safe-integer range — it must be a bigint', () => {
    expect(() => encode('u64', 2 ** 53)).toThrow(RangeError);
    expect(() => encode('u64', Number.MAX_SAFE_INTEGER + 1)).toThrow(RangeError);
    expect(() => encode('i64', Number.MIN_SAFE_INTEGER - 1)).toThrow(RangeError);
  });

  it('accepts safe-integers at the exact safe boundaries and bigints within range', () => {
    expect(hex(encode('u64', Number.MAX_SAFE_INTEGER))).toBe('cf 00 1f ff ff ff ff ff ff');
    expect(hex(encode('u64', Number.MAX_SAFE_INTEGER))).toBe(
      hex(encode('u64', BigInt(Number.MAX_SAFE_INTEGER))),
    );
    expect(hex(encode('i64', Number.MIN_SAFE_INTEGER))).toBe('d3 ff e0 00 00 00 00 00 01');
  });

  it('rejects non-integer and non-finite numbers for integer types', () => {
    expect(() => encode('u8', 1.5)).toThrow(TypeError);
    expect(() => encode('i64', Number.NaN)).toThrow(TypeError);
    expect(() => encode('u32', Number.POSITIVE_INFINITY)).toThrow(TypeError);
  });

  it('rejects wrong JavaScript types — never coerces silently', () => {
    expect(() => encode('u8', '5' as unknown as number)).toThrow(TypeError);
    expect(() => encode('bool', 1 as unknown as boolean)).toThrow(TypeError);
    expect(() => encode('bool', 'true' as unknown as boolean)).toThrow(TypeError);
    expect(() => encode('f64', 1n as unknown as number)).toThrow(TypeError);
    expect(() => encode('f32', true as unknown as number)).toThrow(TypeError);
  });

  it('rejects an unknown scalar type', () => {
    const writer = new WireWriter();
    expect(() => writeScalar(writer, 'str' as unknown as ScalarType, 5)).toThrow(TypeError);
  });
});

describe('writeScalar: StrictReader roundtrip', () => {
  /** Roundtrip where the reader has a direct matching method. */
  function roundtripDirect<T>(type: ScalarType, value: number | bigint | boolean, read: (reader: StrictReader) => T): T {
    const bytes = encode(type, value);
    const reader = new StrictReader(bytes);
    const result = read(reader);
    reader.finish();
    return result;
  }

  it('unsigned types decode via readU64', () => {
    expect(roundtripDirect('u8', 0, (r) => r.readU64())).toBe(0n);
    expect(roundtripDirect('u8', 255, (r) => r.readU64())).toBe(255n);
    expect(roundtripDirect('u16', 65535, (r) => r.readU64())).toBe(65535n);
    expect(roundtripDirect('u32', 4294967295, (r) => r.readU64())).toBe(4294967295n);
    expect(roundtripDirect('u64', 5n, (r) => r.readU64())).toBe(5n);
    expect(roundtripDirect('u64', 2n ** 63n, (r) => r.readU64())).toBe(2n ** 63n);
    expect(roundtripDirect('u64', 2n ** 64n - 1n, (r) => r.readU64())).toBe(2n ** 64n - 1n);
  });

  it('bool decodes via readBool', () => {
    expect(roundtripDirect('bool', true, (r) => r.readBool())).toBe(true);
    expect(roundtripDirect('bool', false, (r) => r.readBool())).toBe(false);
  });

  it('f64 decodes via readF64, including integral values', () => {
    expect(roundtripDirect('f64', 1.5, (r) => r.readF64())).toBe(1.5);
    expect(roundtripDirect('f64', 1, (r) => r.readF64())).toBe(1);
    expect(roundtripDirect('f64', -0.25, (r) => r.readF64())).toBe(-0.25);
  });

  it('signed values decode via readValue and float32 via readF32', () => {
    const signedCases: ReadonlyArray<readonly [ScalarType, number | bigint]> = [
      ['i8', -1],
      ['i8', -128],
      ['i16', -32768],
      ['i16', 32767],
      ['i32', -2147483648],
      ['i64', -1],
      ['i64', -(2n ** 63n)],
      ['i64', 2n ** 63n - 1n],
    ];
    for (const [type, value] of signedCases) {
      const bytes = encode(type, value);
      const reader = new StrictReader(bytes);
      // readValue returns integers within the safe range as number (even when
      // the input was a bigint) and wider integers as bigint.
      const expected =
        typeof value === 'bigint' &&
        value >= BigInt(Number.MIN_SAFE_INTEGER) &&
        value <= BigInt(Number.MAX_SAFE_INTEGER)
          ? Number(value)
          : value;
      expect(reader.readValue()).toBe(expected);
      reader.finish();
    }
    const f32Bytes = encode('f32', 1.5);
    const f32Reader = new StrictReader(f32Bytes);
    expect(f32Reader.readF32()).toBe(Math.fround(1.5));
    f32Reader.finish();
    // Inexact f32 roundtrip: the writer stores the binary32 rounding of 0.1
    // (0x3dcccccd); readF32 recovers exactly Math.fround(0.1), readF64 rejects
    // with the marker-specific float32 message.
    const inexactReader = new StrictReader(encode('f32', 0.1));
    expect(inexactReader.readF32()).toBe(Math.fround(0.1));
    inexactReader.finish();
    const inexactF64Reader = new StrictReader(encode('f32', 0.1));
    expect(() => inexactF64Reader.readF64()).toThrowError(
      new WireStrictError('decode', 'float32 is not accepted on the strict wire reader'),
    );
    // float64 remains float64-only: readF64 rejects float32 with the same
    // marker-specific message.
    const f64ReaderOfF32 = new StrictReader(encode('f32', 1.5));
    expect(() => f64ReaderOfF32.readF64()).toThrowError(
      new WireStrictError('decode', 'float32 is not accepted on the strict wire reader'),
    );
    // Control: a complete float64 value (marker 0xcb + eight payload bytes)
    // decodes fine, proving the rejections above are specific to marker 0xca.
    const f64Control = new StrictReader(encode('f64', 0.1));
    expect(f64Control.readF64()).toBe(0.1);
    f64Control.finish();
  });
});
