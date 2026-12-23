/**
 * The `DeliverMode` adapter (round C4m, task #2030): the `SubscribeOp.deliver`
 * member (`crates/query/shamir-query-types/src/ops/subscribe/deliver_mode.rs`),
 * pinned by the converted oracle `converted/roots_side/write_ops/
 * deliver_mode_tests.rs` (`deliver_mode_variants_have_exact_numeric_bytes`
 * 81-133: unit ids 0/1 bare; Batch = `81 02 81 00` + the batch subframe;
 * `deliver_mode_call_has_exact_numeric_and_named_bytes` 182-283: Call =
 * `81 03` + the `CallOp` indexed map; the derived decode classes at
 * 144-171).
 *
 * Numeric wire rule — the PLAIN derived externally tagged enum: a unit
 * variant is the bare declaration id, a NEWTYPE variant is the one-entry
 * map `{id: payload}` (`Records` 0, `Keys` 1, `Batch` 2 over `SubBatchOp`,
 * `Call` 3 over `CallOp`). Because `DeliverMode` is plain Serde (no
 * `WireCodec` derive), an unknown UNSIGNED variant identifier AND the
 * enum-site shape mismatches (empty map, bare payload-variant id, multi-entry
 * map, wrong payload type) are the `decode` class, while a STRING or SIGNED
 * identifier stays `invalid-identifier` — exactly `readExternalEnum`'s
 * `plain` option. The recursion bound is the shared slice depth budget,
 * decremented at the `Batch` payload (the `SubBatchOp` adapter decrements
 * again at its own `batch` back edge).
 *
 * Named-form TS value: a unit variant is the wire string (`'records'` /
 * `'keys'`); a newtype variant is `{ variant, 0: payload }` (the snapshot
 * newtype field wire `0`, the same convention as the generated ext enums).
 */

import { type StrictReader } from '../../../primitives/reader.js';
import { readExternalEnum, type ExternalEnumVariant } from '../../../primitives/reader.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `DeliverMode: ${message}`);
}

interface PayloadVariant {
  readonly id: number;
  readonly wire: string;
  readonly payloadType: string;
}

const PAYLOAD_VARIANTS: readonly PayloadVariant[] = [
  { id: 2, wire: 'batch', payloadType: 'SubBatchOp' },
  { id: 3, wire: 'call', payloadType: 'CallOp' },
];

export const DELIVER_MODE_ADAPTER: WireDictAdapter = {
  typeName: 'DeliverMode',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const variants: ExternalEnumVariant<Record<string, unknown>>[] = [
      { id: 0, unit: true as const },
      { id: 1, unit: true as const },
      ...PAYLOAD_VARIANTS.map((variant) => ({
        id: variant.id,
        unit: false as const,
        readPayload: (payloadReader: StrictReader): Record<string, unknown> => ({
          0: sliceCodec().read(payloadReader, variant.payloadType, budget - 1),
        }),
      })),
    ];
    const decoded = readExternalEnum(reader, variants, 'DeliverMode', { unknownUnsignedIdentifier: 'decode' });
    const unit = decoded.id === 0 ? 'records' : decoded.id === 1 ? 'keys' : undefined;
    if (unit !== undefined) return unit;
    const row = PAYLOAD_VARIANTS.find((candidate) => candidate.id === decoded.id)!;
    return { variant: row.wire, 0: (decoded.value as Record<string, unknown>)['0'] };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (value === 'records') {
      writer.writeUnsigned(0);
      return;
    }
    if (value === 'keys') {
      writer.writeUnsigned(1);
      return;
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError(`DeliverMode requires the wire string 'records'/'keys' or a "variant"-discriminated object`);
    }
    const record = value as Record<string, unknown>;
    const variantName = record['variant'];
    if (typeof variantName !== 'string') {
      throw new TypeError('DeliverMode newtype value must carry the "variant" discriminator as a string');
    }
    const row = PAYLOAD_VARIANTS.find((candidate) => candidate.wire === variantName);
    if (row === undefined) {
      throw new TypeError('DeliverMode requires the "variant" discriminator to name the payload variant "batch" or "call"');
    }
    const payload = record['0'];
    if (payload === undefined) {
      throw new TypeError(`DeliverMode variant "${row.wire}" requires the payload beside the discriminator at key "0"`);
    }
    writer.writeMapHeader(1);
    writer.writeUnsigned(row.id);
    sliceCodec().write(writer, row.payloadType, payload, budget - 1);
  },
};
