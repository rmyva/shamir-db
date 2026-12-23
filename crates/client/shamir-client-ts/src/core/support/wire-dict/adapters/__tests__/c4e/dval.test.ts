/**
 * C4e DVal adapter scalar tests: JS floats encode as `DVal` Float, integers
 * as Int, and bigints above i64::MAX as unsigned Uint.
 */

import { describe, expect, it } from 'vitest';

import { WireWriter } from '../../../primitives/writer.js';
import {
  DVAL_ADAPTER,
  writeDVal,
  writeWriteDVal,
  writeGeneralDVal,
} from '../../impl/c4e/dval.js';

function hexOf(bytes: Uint8Array): string {
  return [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

type WriteFn = (writer: WireWriter, value: unknown, what: string) => void;

const WRITERS: readonly [string, WriteFn][] = [
  ['writeDVal', writeDVal],
  ['writeWriteDVal', writeWriteDVal],
  ['writeGeneralDVal', writeGeneralDVal],
];

function encode(write: WriteFn, value: unknown): string {
  const writer = new WireWriter();
  write(writer, value, 'DVal');
  return hexOf(writer.finish());
}

describe('DVal adapter scalars (C4e)', () => {
  it('floats, integers and bigints above i64::MAX encode as Float, Int and Uint', () => {
    for (const [name, write] of WRITERS) {
      expect(encode(write, 1.5), name).toBe('cb3ff8000000000000');
      expect(encode(write, 7), name).toBe('07');
      expect(encode(write, 18446744073709551615n), name).toBe(`cf${'f'.repeat(16)}`);
    }
  });

  it('the DVal adapter writes 1.5 as the f64 marker plus eight big-endian bytes', () => {
    const writer = new WireWriter();
    DVAL_ADAPTER.write(writer, 1.5, 64);
    const bytes = writer.finish();
    expect(bytes).toHaveLength(9);
    expect(hexOf(bytes)).toBe('cb3ff8000000000000');
  });
});
