/**
 * Bridge COVERAGE oracle (task #2210, lane A2).
 *
 * The numeric dial bridge resolves every value by its DECLARED type from the
 * generated wire-dictionary tables. These tests pin that closure: each
 * generated family — the 23 DbRequest roots, the 94 live BatchOp variants, the 20
 * externally tagged enums, the 39 unit enums, the 3 newtypes, the 127 slice
 * structs and the 28 adapter-owned types — either has a lowering rule or is
 * an explicit, named refusal. A new generated type, a new adapter or a new
 * BatchOp constructor without a rule fails here FIRST, before any byte
 * assertion can pass by accident.
 */

import { describe, expect, it } from 'vitest';
import {
  BATCH_OP_ENUM_PAYLOADS,
  BATCH_OP_VARIANTS,
} from '../../../../c4m/batch-op.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
} from '../../../../../ids/generated/ids.gen.js';
import {
  EXT_ENUM_NAMED,
  EXTERNAL_NAMED,
  classifyType,
  generatedTypeNames,
} from '../lower-schema.js';
import { BRIDGE_HANDLERS } from '../db-bridge.js';

const UNIT_ENUM = 'unit-enum';
const TERMINAL = 'terminal';
const STRUCT = 'struct';
const EXT_ENUM = 'ext-enum';
const HANDLER = 'handler';
const NEWTYPE = 'newtype';
const ADAPTER = 'adapter-passthrough';

/** Every type the dispatcher can resolve without a handler row. */
const RESOLVABLE: ReadonlySet<string> = new Set([UNIT_ENUM, TERMINAL, STRUCT, EXT_ENUM, NEWTYPE, ADAPTER, HANDLER]);

describe('numeric dial bridge coverage', () => {
  it('every_generated_family_resolves_to_a_rule', () => {
    const names = generatedTypeNames();
    const unresolved: string[] = [];
    for (const type of [...names.unitEnums, ...names.extEnums, ...names.newtypes, ...names.structs, ...names.adapters]) {
      const kind = classifyType(type, BRIDGE_HANDLERS);
      if (!RESOLVABLE.has(kind)) unresolved.push(`${type}: ${kind}`);
    }
    // Actual unresolved types are printed on failure.
    expect(unresolved).toEqual([]);
  });

  it('every_batch_op_variant_has_a_payload_rule_or_the_typed_refusal', () => {
    // `InsertOp` is not in the regenerated wire-dictionary slice (the id-keyed
    // record BIN needs the dictionary lane): `insert_into` stays the ONE
    // typed refusal (`BridgeUnsupportedError` at the lowering site).
    const TYPED_REFUSALS: ReadonlySet<string> = new Set(['insert_into']);
    const unresolved: string[] = [];
    for (const [wire, payload] of BATCH_OP_VARIANTS) {
      const kind = payload === 'SchemaMigrationAdminOp' ? ADAPTER : payload === undefined ? undefined : classifyType(payload, BRIDGE_HANDLERS);
      if (kind === undefined) continue; // genuinely unsupported variant payload
      if (TYPED_REFUSALS.has(wire)) continue;
      if (!RESOLVABLE.has(kind)) unresolved.push(`${wire} -> ${payload}: ${kind}`);
    }
    expect(unresolved).toEqual([]);
    expect(BATCH_OP_VARIANTS).toHaveLength(94);
    expect(TYPED_REFUSALS).toContain('insert_into');
  });

  it('the_enum_payload_convention_covers_exactly_the_enum_payloads', () => {
    // `BATCH_OP_ENUM_PAYLOADS` decides which payloads stay nested under the
    // discriminator key instead of merging their members; it must equal the
    // set of BatchOp payloads that are generated ENUMS.
    const enumPayloads = BATCH_OP_VARIANTS
      .map(([, payload]) => payload)
      .filter((payload): payload is string => payload !== undefined
        && (payload === 'SchemaMigrationAdminOp' || classifyType(payload, BRIDGE_HANDLERS) === EXT_ENUM));
    expect([...BATCH_OP_ENUM_PAYLOADS].sort()).toEqual(enumPayloads.sort());
  });

  it('every_externally_tagged_enum_has_a_named_form_rule', () => {
    const missing = generatedTypeNames().extEnums.filter(
      (type) => EXT_ENUM_NAMED[type] === undefined && !EXTERNAL_NAMED.has(type),
    );
    expect(missing).toEqual([]);
  });

  it('adapter_owned_types_are_handled_or_explicitly_forwarded', () => {
    const unsupported = generatedTypeNames().adapters.filter(
      (type) => classifyType(type, BRIDGE_HANDLERS) === 'unsupported',
    );
    expect(unsupported).toEqual([]);
  });

  it('every_request_root_has_a_payload_rule', () => {
    // The scope fence is forwarded as given (`lowerDbRequest`); its bytes are
    // written by `root/request.ts`.
    const FORWARDED: ReadonlySet<string> = new Set(['ScopeTable']);
    const fields = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly { readonly type: string }[]>>;
    const enums = DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;
    const roots = DB_REQUEST_IDS as unknown as Readonly<Record<string, { readonly unit: boolean }>>;
    const unresolved: string[] = [];
    for (const [op, entry] of Object.entries(roots)) {
      if (entry.unit) continue;
      const payloadEnum = enums[op];
      if (payloadEnum !== undefined) {
        const kind = classifyType(payloadEnum, BRIDGE_HANDLERS);
        if (!RESOLVABLE.has(kind)) unresolved.push(`${op} -> ${payloadEnum}: ${kind}`);
        continue;
      }
      const table = fields[op];
      if (table === undefined) {
        unresolved.push(`${op}: no payload table`);
        continue;
      }
      for (const field of table) {
        if (FORWARDED.has(field.type)) continue;
        const kind = classifyType(field.type, BRIDGE_HANDLERS);
        if (!RESOLVABLE.has(kind)) unresolved.push(`${op}.${field.type}: ${kind}`);
      }
    }
    expect(unresolved).toEqual([]);
  });
});
