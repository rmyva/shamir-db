/**
 * The replication ROOT enum adapters (round C4l): `ReplRequest` and
 * `ReplResponse` (`admin_side/repl_request_tests.rs` 50-278 and
 * `admin_side/repl_response_tests.rs` — the Hello/Pull/Error goldens).
 *
 * Both enums are adapter-owned root envelopes (`SLICE_ADAPTERS`, module
 * `root-enum`); their member types (`ReplRepoInfo`, `ReplScope`,
 * `CreatePublicationOp`) stay GENERATED slice table types and resolve
 * through the published slice codec. The variant tables below are the
 * declaration-order snapshot rows (pinned member-for-member by the
 * converted oracles cited above).
 *
 * The `error` variant's `fault_code` keeps its flat NUMERIC named-form API
 * (a `WireFaultCode` id as a number, never the wire name string), but the
 * id is no longer an unrestricted u64: read and write both validate it
 * against the generated sparse id table (`SLICE_SPARSE_ENUMS`, module
 * `ids/generated/nested.gen.ts`), so a retired hole (22, 51-53) or an id
 * beyond the table is refused — the `decode` class on the wire side,
 * `TypeError` on the named-form side.
 */

import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { REQUEST_DEPTH_BUDGET } from '../../../primitives/slice-depth.js';
import { WireStrictError } from '../../../primitives/errors.js';
import type { RootStructField } from '../../../root/common.js';
import type { WireDictAdapter } from '../../adapter.js';
import { SLICE_SPARSE_ENUMS } from '../../../ids/generated/nested.gen.js';
import { createRootEnumAdapter, type RootEnumAdapterSpec } from './root-enum.js';

/**
 * The registered `WireFaultCode` ids of the generated sparse table, as an
 * id set (built lazily from the frozen `[wire, id]` pairs).
 */
let FAULT_CODE_IDS: ReadonlySet<number> | undefined;
function faultCodeIds(): ReadonlySet<number> {
  if (FAULT_CODE_IDS !== undefined) return FAULT_CODE_IDS;
  const rows = SLICE_SPARSE_ENUMS['WireFaultCode'] as unknown as readonly (readonly [string, number])[];
  const ids = new Set<number>();
  for (const [, id] of rows) ids.add(id);
  FAULT_CODE_IDS = ids;
  return FAULT_CODE_IDS;
}

/** The flat numeric id of a named-form `fault_code`, or -1 when it is not
 * a non-negative safe integer or an in-range bigint. */
function faultCodeId(raw: unknown): number {
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0) return raw;
  if (typeof raw === 'bigint' && raw >= 0n && raw <= BigInt(Number.MAX_SAFE_INTEGER)) return Number(raw);
  return -1;
}

/**
 * Validate one `ReplResponse::error` `fault_code` against the registered
 * sparse id table. The wire side (read) reports the `decode` class, the
 * named form (write) `TypeError` — mirroring the split the slice codec's
 * sparse branch uses (`root/nested.ts`).
 */
function validateFaultCode(raw: unknown, side: 'read' | 'write'): void {
  if (faultCodeIds().has(faultCodeId(raw))) return;
  if (side === 'read') {
    throw new WireStrictError('decode', `ReplResponse fault_code ${String(raw)} is not a registered WireFaultCode id`);
  }
  throw new TypeError(`ReplResponse fault_code must be a registered WireFaultCode id, got ${String(raw)}`);
}

function field(
  index: number,
  wire: string,
  type: string,
  extra?: { readonly option?: boolean; readonly vec?: true; readonly len?: number; readonly dv?: unknown; readonly serde?: readonly (readonly [string] | readonly [string, string])[] },
): RootStructField {
  return {
    index,
    wire,
    type,
    option: extra?.option === true,
    ...(extra?.vec === true ? { vec: true as const } : {}),
    ...(extra?.len !== undefined ? { len: extra.len } : {}),
    ...(extra?.dv !== undefined ? { dv: extra.dv } : {}),
    serde: extra?.serde ?? [],
  };
}

const OPTION_SKIP: readonly (readonly [string, string])[] = [['skip_serializing_if', 'Option::is_none']];

const REPL_REQUEST_SPEC: RootEnumAdapterSpec = {
  typeName: 'ReplRequest',
  deny: false,
  variants: [
    {
      index: 0,
      wire: 'hello',
      unit: false,
      newtype: false,
      fields: [
        field(0, 'proto_ver', 'u32'),
        field(1, 'node_id', 'string'),
        field(2, 'capabilities', 'string-array', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
      ],
    },
    {
      index: 1,
      wire: 'pull',
      unit: false,
      newtype: false,
      fields: [
        field(0, 'db', 'string'),
        field(1, 'repo', 'string'),
        field(2, 'from_version', 'u64'),
        field(3, 'limit', 'u32'),
        field(4, 'wait_ms', 'u32', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
        field(5, 'capabilities', 'string-array', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
      ],
    },
  ],
};

const REPL_RESPONSE_SPEC: RootEnumAdapterSpec = {
  typeName: 'ReplResponse',
  deny: false,
  variants: [
    {
      index: 0,
      wire: 'hello',
      unit: false,
      newtype: false,
      fields: [
        field(0, 'leader_epoch', 'u64'),
        field(1, 'repos', 'ReplRepoInfo', { vec: true }),
      ],
    },
    {
      index: 1,
      wire: 'pull',
      unit: false,
      newtype: false,
      fields: [
        field(0, 'leader_epoch', 'u64'),
        field(1, 'events', 'bytes', { serde: [['with', 'serde_bytes']] }),
        field(2, 'gap_at', 'u64', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
        field(3, 'current_version', 'u64'),
        field(4, 'repo_lineage_id', 'byte-array', { len: 16, option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
        field(5, 'history_epoch', 'u64', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
        field(6, 'gap_first', 'u64', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
        field(7, 'gap_through', 'u64', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
        field(8, 'schema_digest', 'string', { option: true, dv: null, serde: [['default'], ...OPTION_SKIP] }),
      ],
    },
    {
      index: 2,
      wire: 'error',
      unit: false,
      newtype: false,
      fields: [
        field(0, 'leader_epoch', 'u64'),
        // The flat numeric WireFaultCode; no prose message member exists.
        field(1, 'fault_code', 'u64'),
      ],
    },
  ],
};

const REPL_REQUEST = createRootEnumAdapter(REPL_REQUEST_SPEC);
const REPL_RESPONSE = createRootEnumAdapter(REPL_RESPONSE_SPEC);

export const REPL_REQUEST_ADAPTER: WireDictAdapter = {
  typeName: REPL_REQUEST.typeName,
  read(reader: StrictReader, budget: number) {
    return REPL_REQUEST.read(reader, budget);
  },
  write(writer: WireWriter, value: unknown, budget: number): void {
    REPL_REQUEST.write(writer, value, budget);
  },
};

export const REPL_RESPONSE_ADAPTER: WireDictAdapter = {
  typeName: REPL_RESPONSE.typeName,
  read(reader: StrictReader, budget: number) {
    const decoded = REPL_RESPONSE.read(reader, budget) as Record<string, unknown>;
    // The error frame's flat fault id must be REGISTERED (registered/retired
    // holes/beyond-table regressions in `adapters/__tests__/c4l`).
    if (decoded['variant'] === 'error') {
      validateFaultCode(decoded['fault_code'], 'read');
    }
    return decoded;
  },
  write(writer: WireWriter, value: unknown, budget: number): void {
    if (typeof value === 'object' && value !== null && !Array.isArray(value) && (value as Record<string, unknown>)['variant'] === 'error') {
      validateFaultCode((value as Record<string, unknown>)['fault_code'], 'write');
    }
    REPL_RESPONSE.write(writer, value, budget);
  },
};

/** The numeric bytes of one bare `ReplRequest` (`{variant: "hello" | "pull", ...}`). */
export function encodeReplRequest(request: object): Uint8Array {
  const writer = new WireWriter();
  REPL_REQUEST_ADAPTER.write(writer, request, REQUEST_DEPTH_BUDGET);
  return writer.finish();
}

/** One bare numeric `ReplResponse`; trailing bytes are refused. */
export function decodeReplResponse(bytes: Uint8Array): Record<string, unknown> {
  const reader = new StrictReader(bytes);
  const response = REPL_RESPONSE_ADAPTER.read(reader, REQUEST_DEPTH_BUDGET) as Record<string, unknown>;
  reader.finish();
  return response;
}
