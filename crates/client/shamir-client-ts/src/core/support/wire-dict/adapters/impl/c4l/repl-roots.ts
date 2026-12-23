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
 */

import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { REQUEST_DEPTH_BUDGET } from '../../../primitives/slice-depth.js';
import type { RootStructField } from '../../../root/common.js';
import type { WireDictAdapter } from '../../adapter.js';
import { createRootEnumAdapter, type RootEnumAdapterSpec } from './root-enum.js';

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
    return REPL_RESPONSE.read(reader, budget);
  },
  write(writer: WireWriter, value: unknown, budget: number): void {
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
