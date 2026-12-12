/**
 * The `root-enum` adapter factory (round C4l): a generic externally tagged
 * enum adapter for the replication ROOT enums (`ReplRequest` /
 * `ReplResponse`, `repl_request_tests.rs` / `repl_response_tests.rs`).
 *
 * The read/write semantics are the EXACT mirror of the generated slice
 * table path (`root/nested.ts` `readSliceValue`/`writeSliceValue`
 * `EXT_ENUMS` branches): a unit variant is the bare declaration index, a
 * struct variant is the one-entry map `{id: payload}` decoded through
 * `readStructPayload`, and the named-form value carries the `variant`
 * discriminator string. Members resolve through the published slice codec
 * (`sliceCodec()`), so the replication boundary structs
 * (`ReplRepoInfo`/`ReplScope`/`CreatePublicationOp`) stay GENERATED table
 * types — the adapter owns ONLY the two root enum envelopes.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { readExternalEnum, type ExternalEnumVariant, type StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { readFieldValue, readStructPayload, writeStructPayload, type SliceCodec } from '../../../root/payload.js';
import type { RootStructField } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';

export type RootEnumVariantValue = { readonly variant: string } & Readonly<Record<string, unknown>>;

export interface RootEnumAdapterSpec {
  readonly typeName: string;
  readonly variants: readonly {
    readonly index: number;
    readonly wire: string;
    readonly unit: boolean;
    readonly newtype: boolean;
    readonly fields: readonly RootStructField[];
  }[];
  readonly deny: boolean;
  readonly plain?: true;
}

export function createRootEnumAdapter(spec: RootEnumAdapterSpec, _codec?: SliceCodec) {
  // The codec resolves LAZILY (the `slice-codec` holder): this module body
  // runs before `root/nested.ts` publishes the codec, so an eager
  // `sliceCodec()` here would throw at import time.
  void _codec;
  return {
    typeName: spec.typeName,
    read(reader: StrictReader, budget: number): RootEnumVariantValue | string {
      const variants: ExternalEnumVariant<Record<string, unknown>>[] = spec.variants.map((variant) => {
        if (variant.unit) return { id: variant.index, unit: true };
        if (variant.newtype) {
          const field = variant.fields[0]!;
          return {
            id: variant.index,
            unit: false,
            readPayload: (payloadReader: StrictReader) => {
              const decoded = readFieldValue(payloadReader, field, sliceCodec(), budget - 1);
              const value = decoded;
              return { [field.wire]: value };
            },
          };
        }
        return {
          id: variant.index,
          unit: false,
          readPayload: (payloadReader: StrictReader) => {
            const payload = readStructPayload(payloadReader, variant.fields, sliceCodec(), budget - 1, spec.deny, spec.typeName);
            return payload;
          },
        };
      });
      const decoded = readExternalEnum(reader, variants, spec.typeName, spec.plain === true ? { unknownUnsignedIdentifier: 'decode' } : undefined);
      const variant = spec.variants.find((candidate) => candidate.index === decoded.id);
      if (variant === undefined) {
        throw new WireStrictError('decode', `${spec.typeName} variant id ${decoded.id} outside the declaration order`);
      }
      if (variant.unit) return variant.wire;
      return { variant: variant.wire, ...(decoded.value ?? {}) };
    },
    write(writer: WireWriter, value: unknown, budget: number): void {
      if (typeof value === 'string') {
        const unit = spec.variants.find((candidate) => candidate.unit && candidate.wire === value);
        if (unit === undefined) {
          throw new TypeError(`${spec.typeName} requires a unit variant wire name or a "variant"-discriminated object`);
        }
        writer.writeUnsigned(unit.index);
        return;
      }
      if (typeof value !== 'object' || value === null || Array.isArray(value)) {
        throw new TypeError(`${spec.typeName} requires a unit variant wire name or a "variant"-discriminated object`);
      }
      const record = value as Record<string, unknown>;
      if (typeof record['variant'] !== 'string') {
        throw new TypeError(`${spec.typeName} value must carry the "variant" discriminator as a string`);
      }
      const variantName = record['variant'];
      const row = spec.variants.find((candidate) => !candidate.unit && candidate.wire === variantName);
      if (row === undefined) {
        throw new TypeError(`${spec.typeName} requires the "variant" discriminator to name a supported payload variant`);
      }
      const payload: Record<string, unknown> = { ...record };
      delete payload['variant'];
      const declaredFields = new Set(row.fields.map((field) => field.wire));
      for (const key of Object.keys(payload)) {
        if (!declaredFields.has(key)) {
          throw new TypeError(`${spec.typeName} variant "${row.wire}" has undeclared field "${key}"`);
        }
      }
      for (const field of row.fields) {
        const raw = payload[field.wire];
        if (typeof raw === 'number' && field.type.startsWith('u') && (!Number.isSafeInteger(raw) || raw < 0)) {
          throw new TypeError(`${spec.typeName} field "${field.wire}" requires a non-negative safe integer or bigint`);
        }
        if (typeof raw === 'bigint' && field.type.startsWith('u') && (raw < 0n || raw > 0xffff_ffff_ffff_ffffn)) {
          throw new TypeError(`${spec.typeName} field "${field.wire}" must fit an unsigned 64-bit integer`);
        }
      }
      for (const field of row.fields) {
        if (payload[field.wire] === undefined && field.dv === undefined && !field.option) {
          throw new TypeError(`${spec.typeName} variant "${row.wire}" requires member "${field.wire}"`);
        }
      }
      if (row.newtype) {
        const field = row.fields[0]!;
        const raw = payload[field.wire];
        sliceCodec().write(writer, field.type, raw, budget - 1);
        return;
      }
      writer.writeMapHeader(1);
      writer.writeUnsigned(row.index);
      writeStructPayload(writer, row.fields, payload, sliceCodec(), budget - 1);
    },
  };
}
