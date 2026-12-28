/**
 * Round fk-fault (blocking finding 2) regressions: the slice codec must carry
 * `WireFaultCode` by its EXPLICIT SPARSE numeric ids, never by declaration
 * order. The retired ids 22 and 51-53 are holes in the generated
 * `SLICE_SPARSE_ENUMS` table: the reader refuses them (the `decode` class,
 * never a silent shift onto a neighbor variant), and the writer emits the
 * exact explicit id (`CallInTxNotSupported` = 23, the renamed
 * `TableRenameInProgress` = 113, `query/shamir-query-types/src/wire/scalars/
 * wire_fault.rs`).
 */

import { describe, expect, it } from 'vitest';

import { SLICE_CODEC } from '../../root/nested.js';
import { WireStrictError } from '../../primitives/errors.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

function writeFault(value: unknown): Uint8Array {
  const writer = new WireWriter();
  SLICE_CODEC.write(writer, 'WireFaultCode', value, 8);
  return writer.finish();
}

function readFault(bytes: Uint8Array): unknown {
  const reader = new StrictReader(bytes);
  const value = SLICE_CODEC.read(reader, 'WireFaultCode', 8);
  reader.finish();
  return value;
}

describe('the sparse WireFaultCode id table', () => {
  it('is owned by the slice codec', () => {
    expect(SLICE_CODEC.owns('WireFaultCode')).toBe(true);
  });

  it('writes the explicit ids, not declaration indices', () => {
    // `Cancelled` = 21, `CallInTxNotSupported` = 23 (the hole 22 is skipped):
    // both are single-byte positive-fixnum u64s.
    expect(writeFault('Cancelled')).toEqual(new Uint8Array([0x15]));
    expect(writeFault('CallInTxNotSupported')).toEqual(new Uint8Array([0x17]));
    // The 51-53 holes: 50 and 54 are adjacent explicit ids.
    expect(writeFault('BackupUnavailable')).toEqual(new Uint8Array([0x32]));
    expect(writeFault('ReplicationDestinationBound')).toEqual(new Uint8Array([0x36]));
    // The renamed tail id 113.
    expect(writeFault('TableRenameInProgress')).toEqual(new Uint8Array([0x71]));
  });

  it('reads the explicit ids back to the wire names', () => {
    expect(readFault(new Uint8Array([0x15]))).toBe('Cancelled');
    expect(readFault(new Uint8Array([0x17]))).toBe('CallInTxNotSupported');
    expect(readFault(new Uint8Array([0x71]))).toBe('TableRenameInProgress');
  });

  it('round-trips every non-retired id', () => {
    for (let id = 0; id <= 113; id += 1) {
      if (id === 22 || id === 51 || id === 52 || id === 53) continue;
      const bytes = new Uint8Array([id]);
      const wire = readFault(bytes) as string;
      expect(typeof wire).toBe('string');
      expect(writeFault(wire)).toEqual(bytes);
    }
  });

  it.each([22, 51, 52, 53])('refuses the retired hole id %i with the decode class', (retired) => {
    expect(() => readFault(new Uint8Array([retired]))).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('refuses ids beyond the table with the decode class', () => {
    expect(() => readFault(new Uint8Array([114]))).toThrowError(WireStrictError);
  });

  it('refuses an unknown wire variant name on write', () => {
    expect(() => writeFault('NotAWireFaultCode')).toThrowError(TypeError);
    expect(() => writeFault(42)).toThrowError(TypeError);
  });
});
