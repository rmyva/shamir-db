/**
 * Hostile property 3: inflated declared lengths and counts of arrays, maps,
 * strings and bins — the maximum representable (u8/u16/u32), one above the
 * bytes available, and 0xffffffff where a 32-bit length field exists — derived from real encoder output and real accept seeds, plus
 * the allocation property: a declared length above the remaining bytes must
 * be rejected BEFORE any allocation proportional to it (thrown kind check and
 * a bounded `process.memoryUsage()` heap-growth window).
 */

import { describe, expect, it } from 'vitest';

import { StrictReader } from '../../primitives/reader.js';
import { WireStrictError } from '../../primitives/errors.js';
import { WireWriter } from '../../primitives/writer.js';
import { accepts, bytesOfHex } from './corpus.js';
import { CASE_TIME_BUDGET_MS, decodeGeneric, diagnostic, hexCapped, metaAt } from './prng.js';

const U16_MAX = 0xffff;
const U32_MAX = 0xffffffff;

/** array16 header (encoder-derived): writeArrayHeader(16) → dc 00 10. */
function array16Header(): Uint8Array {
  const writer = new WireWriter();
  writer.writeArrayHeader(16);
  return writer.finish();
}

/** array32 header (encoder-derived): writeArrayHeader(65536) → dd .. .. .. .. */
function array32Header(): Uint8Array {
  const writer = new WireWriter();
  writer.writeArrayHeader(0x10000);
  return writer.finish();
}

/** map16 header (encoder-derived): writeMapHeader(16) → de 00 10. */
function map16Header(): Uint8Array {
  const writer = new WireWriter();
  writer.writeMapHeader(16);
  return writer.finish();
}

/** map32 header (encoder-derived): writeMapHeader(65536) → df .. .. .. .. */
function map32Header(): Uint8Array {
  const writer = new WireWriter();
  writer.writeMapHeader(0x10000);
  return writer.finish();
}

/** Generic str frame (encoder-derived): writeStr picks str8/16/32 from the payload size. */
function strFrame(payload: Uint8Array): Uint8Array {
  const writer = new WireWriter();
  writer.writeStr(new TextDecoder().decode(payload));
  return writer.finish();
}

/** Generic bin frame (encoder-derived): writeBin picks bin8/16/32 from the payload size. */
function binFrame(payload: Uint8Array): Uint8Array {
  const writer = new WireWriter();
  writer.writeBin(payload);
  return writer.finish();
}

/** Overwrite the big-endian count field starting at `at` with `value` (width bytes). */
function withCount(header: Uint8Array, at: number, width: number, value: number): Uint8Array {
  const out = header.slice();
  for (let i = 0; i < width; i += 1) {
    out[at + i] = (value >>> (8 * (width - 1 - i))) & 0xff;
  }
  return out;
}

const PAYLOAD_64K = new Uint8Array(65536).fill(0x61);
/** Fits str8/bin8 (writer emits the 8-bit length form). */
const PAYLOAD_200 = new Uint8Array(200).fill(0x61);
/** Fits str16/bin16 (writer emits the 16-bit length form). */
const PAYLOAD_40K = new Uint8Array(40000).fill(0x61);

interface LengthCase {
  readonly bytes: Uint8Array;
  readonly name: string;
  readonly offset: number;
  readonly byte: number;
}

/** All inflated-length cases over encoder-derived frames. */
function lengthCases(): LengthCase[] {
  const a16 = array16Header();
  const a32 = array32Header();
  const m16 = map16Header();
  const m32 = map32Header();
  const s32 = strFrame(PAYLOAD_64K);
  const b32 = binFrame(PAYLOAD_64K);
  const s8 = strFrame(PAYLOAD_200);
  const s16 = strFrame(PAYLOAD_40K);
  const b8 = binFrame(PAYLOAD_200);
  const b16 = binFrame(PAYLOAD_40K);
  const out: LengthCase[] = [];
  const push = (bytes: Uint8Array, name: string, offset: number, byte: number): void => {
    out.push({ bytes, name, offset, byte });
  };
  // Counts: the maximum width value and 0xffffffff, header-only buffers.
  push(withCount(a16, 1, 2, U16_MAX), 'array16-count-u16max-empty', 1, U16_MAX & 0xff);
  push(withCount(a32, 1, 4, U32_MAX), 'array32-count-u32max-empty', 1, 0xff);
  push(withCount(m16, 1, 2, U16_MAX), 'map16-count-u16max-empty', 1, U16_MAX & 0xff);
  push(withCount(m32, 1, 4, U32_MAX), 'map32-count-u32max-empty', 1, 0xff);
  // One above the bytes available: payload of 3 encoder-derived bytes,
  // count 4. The payload is three `writeUnsigned(1)` frames from WireWriter —
  // never hand-typed bytes.
  const body3Writer = new WireWriter();
  for (let i = 0; i < 3; i += 1) {
    body3Writer.writeUnsigned(1);
  }
  const body3 = body3Writer.finish();
  const joined = (header: Uint8Array, body: Uint8Array): Uint8Array => {
    const out2 = new Uint8Array(header.length + body.length);
    out2.set(header, 0);
    out2.set(body, header.length);
    return out2;
  };
  push(withCount(joined(a16, body3), 1, 2, 4), 'array16-count-one-above', 2, 0x04);
  push(withCount(joined(a32, body3), 1, 4, 4), 'array32-count-one-above', 4, 0x04);
  push(withCount(joined(m16, body3), 1, 2, 2), 'map16-count-one-above', 2, 0x02);
  push(withCount(joined(m32, body3), 1, 4, 2), 'map32-count-one-above', 4, 0x02);
  // Strings and bins: declared 0xffff / 0xffffffff over a 256-byte payload.
  push(withCount(s32, 1, 4, U32_MAX), 'str32-len-u32max', 1, 0xff);
  push(withCount(s32, 1, 4, 65537), 'str32-len-one-above', 4, 0x01);
  push(withCount(b32, 1, 4, U32_MAX), 'bin32-len-u32max', 1, 0xff);
  push(withCount(b32, 1, 4, 65537), 'bin32-len-one-above', 4, 0x01);
  // str8 / bin8: declared 255 (the u8 maximum) over the 200-byte payload,
  // and one above the available payload bytes; u32 is not representable here.
  push(withCount(s8, 1, 1, 0xff), 'str8-len-u8max', 1, 0xff);
  push(withCount(s8, 1, 1, 201), 'str8-len-one-above', 1, 0xc9);
  push(withCount(b8, 1, 1, 0xff), 'bin8-len-u8max', 1, 0xff);
  push(withCount(b8, 1, 1, 201), 'bin8-len-one-above', 1, 0xc9);
  // str16 / bin16: declared 65535 (the u16 maximum) over the 40000-byte
  // payload, and one above the available payload bytes; u32 not representable.
  push(withCount(s16, 1, 2, U16_MAX), 'str16-len-u16max', 1, U16_MAX & 0xff);
  push(withCount(s16, 1, 2, 40001), 'str16-len-one-above', 2, 0x01);
  push(withCount(b16, 1, 2, U16_MAX), 'bin16-len-u16max', 1, U16_MAX & 0xff);
  push(withCount(b16, 1, 2, 40001), 'bin16-len-one-above', 2, 0x01);
  return out;
}

/**
 * Failure message when `bytes` is NOT refused with the typed `decode` error
 * inside the per-case time bound; `undefined` when it is (the property).
 */
function decodeRefusalFailure(
  bytes: Uint8Array,
  name: string,
  offset: number | undefined,
  byte: number | undefined,
): string | undefined {
  const meta = metaAt(name, offset, byte);
  const started = Date.now();
  try {
    decodeGeneric(bytes);
  } catch (error) {
    if (Date.now() - started > CASE_TIME_BUDGET_MS) {
      return `${name}: case exceeded ${CASE_TIME_BUDGET_MS}ms; ${diagnostic(meta, bytes)}`;
    }
    if (error instanceof WireStrictError && error.kind === 'decode') return undefined;
    const thrown = error instanceof Error ? `${error.name}: ${error.message}` : String(error);
    return `${name}: expected kind decode, got ${thrown}; ${diagnostic(meta, bytes)}`;
  }
  return `${name}: hostile frame was ACCEPTED; ${diagnostic(meta, bytes)}`;
}

describe('hostile: inflated declared lengths and counts', () => {
  it('rejects every inflated frame with the typed decode error', () => {
    const failures: string[] = [];
    const cases = lengthCases();
    const lastCase = cases[cases.length - 1];
    const lastDiagnostic =
      lastCase === undefined
        ? 'case=n/a offset=n/a byte=n/a hex=[]'
        : diagnostic(metaAt(lastCase.name, lastCase.offset, lastCase.byte), lastCase.bytes);
    for (const lengthCase of cases) {
      const failure = decodeRefusalFailure(lengthCase.bytes, lengthCase.name, lengthCase.offset, lengthCase.byte);
      if (failure !== undefined) failures.push(failure);
    }
    expect(
      failures,
      `${cases.length} inflated-length cases; ${lastDiagnostic}`,
    ).toEqual([]);
  });

  it('every accept seed rewritten to a map32 declaring 0xffffffff entries throws kind decode', () => {
    const failures: string[] = [];
    let cases = 0;
    let lastName = 'none';
    let lastBytes: Uint8Array | undefined;
    for (const vector of accepts) {
      const seed = bytesOfHex(vector.hex);
      // Encoder-derived map32 header, count field patched to 0xffffffff —
      // never hand-typed marker/count bytes.
      const header = withCount(map32Header(), 1, 4, U32_MAX);
      const rewritten = new Uint8Array(header.length + seed.length - 1);
      rewritten.set(header, 0);
      rewritten.set(seed.slice(1), header.length);
      cases += 1;
      lastName = `${vector.name}#map32-u32max`;
      lastBytes = rewritten;
      const failure = decodeRefusalFailure(rewritten, `${vector.name}#map32-u32max`, 1, 0xff);
      if (failure !== undefined) failures.push(failure);
    }
    const lastDiagnostic =
      `case=${lastName} offset=1 byte=0xff hex=[${lastBytes !== undefined ? hexCapped(lastBytes) : ''}]`;
    expect(
      cases,
      `expected ${accepts.length} map32-inflation cases, ran ${cases}; ${lastDiagnostic}`,
    ).toBe(accepts.length);
    expect(
      failures,
      `${cases} seed map32-inflation cases; ${lastDiagnostic}`,
    ).toEqual([]);
  });

  it('allocation: 0xffffffff declarations over short buffers do not allocate proportionally', () => {
    // All maximal-declaration frames in one heap window; a proportional
    // allocation (4 GiB of entries/slots) would blow this bound by orders of
    // magnitude. The thrown kind must be the typed `decode`.
    const frames = lengthCases().filter((lengthCase) => lengthCase.name.includes('u32max') || lengthCase.name.includes('u16max'));
    const before = process.memoryUsage().heapUsed;
    let rejected = 0;
    for (const lengthCase of frames) {
      try {
        decodeGeneric(lengthCase.bytes);
        throw new Error(`${lengthCase.name}: accepted`);
      } catch (error) {
        if (!(error instanceof WireStrictError)) {
          throw new Error(
            `${lengthCase.name}: non-typed error ${String(error)}; ` +
              diagnostic(metaAt(lengthCase.name, lengthCase.offset, lengthCase.byte), lengthCase.bytes),
          );
        }
        if (error.kind !== 'decode') {
          throw new Error(
            `${lengthCase.name}: expected kind decode, got ${String(error.kind)}; ` +
              diagnostic(metaAt(lengthCase.name, lengthCase.offset, lengthCase.byte), lengthCase.bytes),
          );
        }
        rejected += 1;
      }
    }
    const growth = process.memoryUsage().heapUsed - before;
    expect(
      rejected,
      `${frames.length} u32max/u16max frames, ${rejected} rejected`,
    ).toBe(frames.length);
    expect(
      growth,
      `heap growth ${growth} bytes exceeded 16 MiB window over ${frames.length} frames`,
    ).toBeLessThan(16 * 1024 * 1024);
    // Spot assertion: the decoder never touches the declared length as a
    // count before bounds-checking — a single-header buffer rejects fast.
    const spotBytes = withCount(array32Header(), 1, 4, U32_MAX);
    const spotMeta = metaAt('allocation-spot-array32-u32max', 1, 0xff);
    const started = Date.now();
    try {
      decodeGeneric(spotBytes);
      throw new Error(
        `allocation spot-check: u32max array32 frame was ACCEPTED; ${diagnostic(spotMeta, spotBytes)}`,
      );
    } catch (error) {
      if (!(error instanceof WireStrictError)) {
        throw new Error(
          `allocation spot-check: expected WireStrictError, got ${String(error)}; ` +
            diagnostic(spotMeta, spotBytes),
        );
      }
      if (error.kind !== 'decode') {
        throw new Error(
          `allocation spot-check: expected kind decode, got ${String(error.kind)}; ` +
            diagnostic(spotMeta, spotBytes),
        );
      }
    }
    expect(
      Date.now() - started,
      `allocation spot-check exceeded budget; ${diagnostic(spotMeta, spotBytes)}`,
    ).toBeLessThan(2_000);
  });
});
