/**
 * Controls for the CLOSED adapter registry (round C4c-2, item 2: the
 * `TableRef` and `RecordId` adapters registered; item 3 adds
 * `DurabilityOverride`; item 4 adds `TransactionInfo`). The interface
 * contract is pinned by a toy adapter.
 */

import { describe, expect, it } from 'vitest';

import { DURABILITY_OVERRIDE_ADAPTER } from '../impl/c4c2/durability-override.js';
import { RECORD_ID_ADAPTER } from '../impl/c4c2/record-id.js';
import { ADAPTERS, getAdapter } from '../registry.js';
import { TABLE_REF_ADAPTER } from '../impl/c4c2/table-ref.js';
import { TRANSACTION_INFO_ADAPTER } from '../impl/c4c2/transaction-info.js';
import type { WireDictAdapter } from '../adapter.js';
import { SLICE_ADAPTERS } from '../../ids/generated/nested.gen.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';
import { isSliceAdapter, SLICE_CODEC } from '../../root/nested.js';

describe('adapter registry (round C4c-2)', () => {
  it('the registry is closed and frozen and holds exactly the implemented adapters', () => {
    // Append-only union: require every current name (same list) while
    // permitting sibling-round additions (e.g. C4f) after manual union.
    expect(Object.keys(ADAPTERS)).toEqual(
      expect.arrayContaining([
        'DurabilityOverride',
        'TableRef',
        'RecordId',
        'TransactionInfo',
        'Filter',
        'FilterValue',
        'ListActivityReq',
        'ListShapeStatsReq',
        'ResetShapeStatsReq',
        // Round C4hi: the raw-bin serde_bytes `ByteBuf` adapter.
        'ByteBuf',
      ]),
    );
    expect(Object.isFrozen(ADAPTERS)).toBe(true);
    expect(getAdapter('DurabilityOverride')).toBe(DURABILITY_OVERRIDE_ADAPTER);
    expect(getAdapter('TableRef')).toBe(TABLE_REF_ADAPTER);
    expect(getAdapter('RecordId')).toBe(RECORD_ID_ADAPTER);
    expect(getAdapter('TransactionInfo')).toBe(TRANSACTION_INFO_ADAPTER);
  });

  it('every SLICE_ADAPTERS family member is registered (item 4 closes the family)', () => {
    // Round C4c-2 item 4 registers the last adapter-owned type, so the
    // runtime registry now equals the generated family exactly.
    expect(Object.keys(SLICE_ADAPTERS).sort()).toEqual(Object.keys(ADAPTERS).sort());
  });

  it('both registered adapters own a generated SLICE_ADAPTERS name dispatched by the codec', () => {
    for (const adapter of [DURABILITY_OVERRIDE_ADAPTER, TABLE_REF_ADAPTER, RECORD_ID_ADAPTER, TRANSACTION_INFO_ADAPTER]) {
      expect(Object.hasOwn(SLICE_ADAPTERS, adapter.typeName), adapter.typeName).toBe(true);
      expect(isSliceAdapter(adapter.typeName), adapter.typeName).toBe(true);
      expect(SLICE_CODEC.owns(adapter.typeName), adapter.typeName).toBe(true);
      // The nested codec resolves the adapter through the registry, so a
      // dispatch no longer throws the fail-closed wiring error.
      expect(getAdapter(adapter.typeName).typeName).toBe(adapter.typeName);
    }
  });

  it('prototype keys belong to neither the registry nor the nested codec', () => {
    for (const name of ['constructor', 'toString', '__proto__']) {
      expect(isSliceAdapter(name), name).toBe(false);
      expect(SLICE_CODEC.owns(name), name).toBe(false);
      expect(() => SLICE_CODEC.read(new StrictReader(new Uint8Array()), name, 1)).toThrowError(/not a slice type/);
      expect(() => SLICE_CODEC.write(new WireWriter(), name, null, 1)).toThrowError(/not a slice type/);
      expect(() => getAdapter(name)).toThrowError(/no adapter registered/);
    }
    expect(() => getAdapter('')).toThrowError(/no adapter registered/);
  });

  it('the adapter interface contract is exercisable by a toy adapter', () => {
    // Compile-time shape check plus a runtime smoke call: the toy adapter
    // mirrors the real adapter duties (read from the strict reader with the
    // remaining budget, write to the writer, carry the type name).
    const toy: WireDictAdapter = {
      typeName: 'Toy',
      read(_reader, budget) {
        expect(budget).toBeGreaterThan(0);
        return budget;
      },
      write(_writer, value, budget) {
        expect(typeof value).toBe('number');
        expect(budget).toBeGreaterThan(0);
      },
    };
    const budget = 1;
    const value = toy.read(new StrictReader(new Uint8Array()), budget);
    expect(value).toBe(budget);
    toy.write(new WireWriter(), value, budget);
    expect(toy.typeName).toBe('Toy');
    expect(Object.hasOwn(ADAPTERS, toy.typeName)).toBe(false);
    expect(() => getAdapter(toy.typeName)).toThrowError(/no adapter registered for "Toy"/);
  });
});
