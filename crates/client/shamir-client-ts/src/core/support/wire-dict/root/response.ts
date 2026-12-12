import { DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_ENUMS, DB_RESPONSE_PAYLOAD_FIELDS } from '../ids/generated/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';
import {
  type RootPayloadEncoders,
  type RootPayloadReaders,
  payloadEncodersFromTables,
  payloadEnumEncodersFromTables,
  payloadEnumReadersFromTables,
  payloadReadersFromTables,
} from './payload.js';
import { SLICE_CODEC } from './nested.js';
import { SLICE_DEPTH_BUDGET } from '../primitives/reader.js';

const TABLE: RootVariantTable = DB_RESPONSE_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_RESPONSE_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;
// Round C4l: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value; see `payloadEnumReadersFromTables`) — the
// generated `DB_RESPONSE_PAYLOAD_ENUMS` carries `repl: 'ReplResponse'`.
const PAYLOAD_ENUM_TABLES = DB_RESPONSE_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS: RootPayloadReaders = {
  ...payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumReadersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
};
const PAYLOAD_ENCODERS: RootPayloadEncoders = {
  ...payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumEncodersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
};

export type DbResponseValue = { readonly kind: string } & Readonly<Record<string, unknown>>;

export function encodeDbResponse(value: DbResponseValue): Uint8Array {
  return encodeRootValue('DbResponse', TABLE, PAYLOAD_ENCODERS, 'kind', value);
}

export function decodeDbResponse(bytes: Uint8Array): DbResponseValue {
  return decodeRootValue('DbResponse', TABLE, PAYLOAD_READERS, 'kind', bytes) as DbResponseValue;
}
