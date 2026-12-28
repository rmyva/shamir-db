/**
 * The typed reply families 0/1/2 of the C4k `QueryRecord` adapter: the
 * online logical-export receipts (`crates/query/shamir-query-types/src/
 * admin/types/ddl/migration_ops.rs`, R3 step 2b).
 *
 * Field tables (declaration-index keyed, verified against the numeric
 * goldens of `read/tests/core/query_record_unit_tests.rs`
 * `typed_export_records_use_numeric_golden_envelopes_and_roundtrip` and
 * `wire_dictionary/step7_leaf_tests/export_*_tests.rs`):
 * - ID 0 `ExportStartReceipt`: `{0: export_id}`;
 * - ID 1 `ExportStatusReceipt`: `{0: export_id, 1: phase, 2: sections,
 *   3: items, 4: bytes, 5: artifact_name?, 6: failure?}` — the two
 *   `Option`s carry `skip_serializing_if = Option::is_none` (absent hole,
 *   decoded `null`), `phase`/`failure` are bare declaration-index enums
 *   (`export_phase_tests.rs` / `export_failure_tests.rs`, snake_case wire
 *   names);
 * - ID 2 `ExportCancelReceipt`: `{0: cancelled}` (a bool).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import type { StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import {
  writeFieldMap, readFieldMap, invalidIdentifier, decodeError, readStrictU8,
  type ReplyField,
} from './typed-reply-shared.js';

export const EXPORT_PHASE_NAMES: readonly string[] = [
  'waiting_for_gate', 'exporting', 'verifying', 'done', 'failed', 'cancelled',
];

export const EXPORT_FAILURE_NAMES: readonly string[] = [
  'timed_out', 'unsupported_content', 'io', 'verification', 'internal',
];

const EXPORT_START_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'export_id', kind: 'string', req: true },
];

const EXPORT_STATUS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'export_id', kind: 'string', req: true },
  { index: 1, wire: 'phase', kind: { bareNames: EXPORT_PHASE_NAMES }, req: true },
  { index: 2, wire: 'sections', kind: 'u64', req: true },
  { index: 3, wire: 'items', kind: 'u64', req: true },
  { index: 4, wire: 'bytes', kind: 'u64', req: true },
  { index: 5, wire: 'artifact_name', kind: 'optStr', req: false },
  { index: 6, wire: 'failure', kind: { bareNames: EXPORT_FAILURE_NAMES }, req: false },
];

const EXPORT_CANCEL_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'cancelled', kind: 'bool', req: true },
];

const EXPORT_FIELDS: Readonly<Record<number, readonly ReplyField[]>> = {
  0: EXPORT_START_FIELDS,
  1: EXPORT_STATUS_FIELDS,
  2: EXPORT_CANCEL_FIELDS,
};

/** Read one export receipt payload (reply id 0/1/2) after the envelope id
 * was consumed; returns the full `{typedReply: id, ...members}` record. */
export function readExportReply(reader: StrictReader, id: number, depth: number): Record<string, unknown> {
  const fields = EXPORT_FIELDS[id];
  if (fields === undefined) {
    throw invalidIdentifier(`no export reply owns this reply_type_id (${String(id)})`);
  }
  // The payload map is the family's own map: it consumes `depth` (the
  // envelope map was charged by the caller, readFieldMap convention).
  const payload = readFieldMap(reader, fields, `typed reply ${id}`, depth);
  return { typedReply: id, ...payload };
}

/** Write one export receipt payload (reply id 0/1/2); the envelope header
 * `{id: ...}` is written by the caller. */
export function writeExportReply(writer: WireWriter, id: number, payload: Record<string, unknown>, depth: number): void {
  const fields = EXPORT_FIELDS[id];
  if (fields === undefined) {
    throw new TypeError(`QueryRecord typed reply value carries no export reply id`);
  }
  writeFieldMap(writer, fields, payload, depth);
}


// ── frozen map-result service receipts (ids 11/12/15/16/17/20/26) ───────────
//
// `docs/dev-artifacts/design/field-id-wire-map-results.md` §8 and the Rust
// DTOs under `read/receipts/service/` are the oracle. Optional members are
// double options: absent outer `None` omits the key, explicit nil `Some(None)`
// decodes `null`, and `Some(Some(v))` decodes the value (`readFieldMap` /
// `writeFieldMap` encode the same distinction). u64 members stay exact
// bigints (`u64Big`).

function readRecordHeader(reader: StrictReader, what: string): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError
      && (error.kind === 'invalid-shape' || error.kind === 'positional-struct')) {
      throw decodeError(`${what} must be a map, not a scalar or array`);
    }
    throw error;
  }
}

// ── ids 11/12: ListSubscriptions / ListPublications ─────────────────────────

const BINDING_DESTINATION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'db', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'string', req: true },
];

const SEED_IDENTITY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'lineage_id', kind: 'checksum16', req: true },
  { index: 1, wire: 'history_epoch', kind: 'u64Big', req: true },
];

const SEED_RECEIPT_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'artifact_digest', kind: 'string', req: true },
  { index: 1, wire: 'source_db', kind: 'string', req: true },
  { index: 2, wire: 'source_repo', kind: 'string', req: true },
  { index: 3, wire: 'source_identity', kind: { struct: SEED_IDENTITY_FIELDS }, req: true },
  { index: 4, wire: 'schema_digest', kind: 'string', req: true },
  { index: 5, wire: 'source_version', kind: 'u64Big', req: true },
  { index: 6, wire: 'local_baseline', kind: 'u64Big', req: true },
];

const SUBSCRIPTION_ROW_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'upstream', kind: 'string', req: true },
  { index: 2, wire: 'publication', kind: 'string', req: true },
  { index: 3, wire: 'profile', kind: 'string', req: true },
  { index: 4, wire: 'binding_version', kind: 'u64Big', req: true },
  { index: 5, wire: 'binding_generation', kind: 'u64Big', req: true },
  { index: 6, wire: 'binding_destinations', kind: { vec: BINDING_DESTINATION_FIELDS }, req: true, requirePresent: true },
  { index: 7, wire: 'state', kind: 'string', req: true },
  { index: 8, wire: 'seed_receipt', kind: { doubleStruct: SEED_RECEIPT_FIELDS }, req: false },
  { index: 9, wire: 'resync_from_receipt', kind: { doubleStruct: SEED_RECEIPT_FIELDS }, req: false },
  { index: 10, wire: 'quarantined', kind: 'doubleBool', req: false },
  { index: 11, wire: 'last_terminal_reason', kind: 'doubleStr', req: false },
  { index: 12, wire: 'status_message', kind: 'doubleStr', req: false },
  { index: 13, wire: 'seed_resume_validated', kind: 'doubleBool', req: false },
];

const LIST_SUBSCRIPTIONS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'subscriptions', kind: { vec: SUBSCRIPTION_ROW_FIELDS }, req: true, requirePresent: true },
];

const PUBLICATION_SCOPE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'db', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'doubleStr', req: false },
  { index: 2, wire: 'table', kind: 'doubleStr', req: false },
];

const PUBLICATION_ROW_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'scopes', kind: { vec: PUBLICATION_SCOPE_FIELDS }, req: true, requirePresent: true },
];

const LIST_PUBLICATIONS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'publications', kind: { vec: PUBLICATION_ROW_FIELDS }, req: true, requirePresent: true },
];

/** Read reply 11 (`ListSubscriptionsReceipt`) after the envelope id. */
export function readListSubscriptionsReply(reader: StrictReader, depth: number): Record<string, unknown> {
  const payload = readFieldMap(reader, LIST_SUBSCRIPTIONS_FIELDS, 'typed reply 11', depth);
  return { typedReply: 11, ...payload };
}

/** Write reply 11; the envelope header `{11: ...}` is the caller's. */
export function writeListSubscriptionsReply(writer: WireWriter, payload: Record<string, unknown>, depth: number): void {
  writeFieldMap(writer, LIST_SUBSCRIPTIONS_FIELDS, payload, depth);
}

/** Read reply 12 (`ListPublicationsReceipt`) after the envelope id. */
export function readListPublicationsReply(reader: StrictReader, depth: number): Record<string, unknown> {
  const payload = readFieldMap(reader, LIST_PUBLICATIONS_FIELDS, 'typed reply 12', depth);
  return { typedReply: 12, ...payload };
}

/** Write reply 12; the envelope header `{12: ...}` is the caller's. */
export function writeListPublicationsReply(writer: WireWriter, payload: Record<string, unknown>, depth: number): void {
  writeFieldMap(writer, LIST_PUBLICATIONS_FIELDS, payload, depth);
}

// ── the op-kind envelope of ids 15 and 17 ──────────────────────────────
//
// The op-kind receipt map `{0: op_kind, 1: payload}` is a physical
// container: it consumes `depth`, and the op-kind payload map sits one
// level under it (`depth - 1`).

interface OpKindPayload {
  readonly tag: string;
  readonly read: (reader: StrictReader, depth: number) => Record<string, unknown>;
  readonly write: (writer: WireWriter, payload: Record<string, unknown>, depth: number) => void;
}

function readOpKindRecord(
  reader: StrictReader,
  what: string,
  opKinds: readonly OpKindPayload[],
  depth: number,
): { readonly op_kind: string; readonly payload: Record<string, unknown> } {
  const count = readRecordHeader(reader, what);
  let opKind: number | undefined;
  let payload: Record<string, unknown> | undefined;
  // Lane #2618(b): a success reply may gain optional members within one
  // query-version major — an unknown member id is SKIPPED (every value
  // nested inside it with it); a duplicated id, known or unknown, stays the
  // `decode` refusal (readFieldMap semantics).
  const unknownSeen = new Set<number>();
  for (let i = 0; i < count; i += 1) {
    const member = readStrictU8(reader, `${what} member id`);
    if (member === 0) {
      if (opKind !== undefined) throw decodeError(`${what} duplicate member 0`);
      const tag = readStrictU8(reader, `${what} op_kind`);
      if (opKinds[tag] === undefined) throw decodeError(`${what} unknown op-kind ${tag}`);
      opKind = tag;
    } else if (member === 1) {
      if (payload !== undefined) throw decodeError(`${what} duplicate member 1`);
      if (opKind === undefined) throw decodeError(`${what} op-kind must precede payload`);
      // The receipt map consumed `depth`; the payload map sits one level
      // under it (`depth - 1`).
      payload = (opKinds[opKind] as OpKindPayload).read(reader, depth - 1);
    } else {
      if (unknownSeen.has(member)) throw decodeError(`${what} duplicate member ${member}`);
      unknownSeen.add(member);
      reader.skipUnknownValue(what);
    }
  }
  if (opKind === undefined || payload === undefined) throw decodeError(`${what} incomplete`);
  return { op_kind: (opKinds[opKind] as OpKindPayload).tag, payload };
}

function writeOpKindRecord(
  writer: WireWriter,
  what: string,
  value: Record<string, unknown>,
  opKinds: readonly OpKindPayload[],
  depth: number,
): void {
  const kind = value['op_kind'];
  const payload = value['payload'];
  if (typeof kind !== 'string' || payload === null || typeof payload !== 'object' || Array.isArray(payload)) {
    throw new TypeError(`QueryRecord ${what} requires op_kind and payload`);
  }
  const index = opKinds.findIndex((spec) => spec.tag === kind);
  if (index < 0) {
    throw new TypeError(`QueryRecord ${what} requires one of ${opKinds.map((spec) => spec.tag).join(', ')}`);
  }
  writer.writeMapHeader(2);
  writer.writeUnsigned(0);
  writer.writeUnsigned(index);
  writer.writeUnsigned(1);
  // Mirror of the read side: the receipt map consumes `depth`, the payload
  // map `depth - 1`.
  (opKinds[index] as OpKindPayload).write(writer, payload as Record<string, unknown>, depth - 1);
}

// ── id 15: DescribeRepo / AlterRepoDurability ───────────────────────────────

const REPO_WAL_COMMIT_NAMES: readonly string[] = ['buffered', 'synced'];
const REPO_RETENTION_OVERFLOW_NAMES: readonly string[] = ['refuse_writes', 'declare_gap'];
const REPO_REPLICATION_SERVE_NAMES: readonly string[] = ['durable', 'completed_reseed'];

const REPO_DURABILITY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'wal_commit', kind: { doubleEnum: REPO_WAL_COMMIT_NAMES }, req: false },
  { index: 1, wire: 'wal_retention_max_bytes', kind: 'doubleU64', req: false },
  { index: 2, wire: 'on_wal_retention_exceeded', kind: { doubleEnum: REPO_RETENTION_OVERFLOW_NAMES }, req: false },
  { index: 3, wire: 'replication_serve', kind: { doubleEnum: REPO_REPLICATION_SERVE_NAMES }, req: false },
  { index: 4, wire: 'changelog_retention_max_age_secs', kind: 'doubleU64', req: false },
  { index: 5, wire: 'changelog_retention_max_bytes', kind: 'doubleU64', req: false },
];

const DESCRIBE_REPO_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'describe_repo', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'string', req: true },
  { index: 2, wire: 'engine', kind: 'string', req: true },
  { index: 3, wire: 'path', kind: 'doubleStr', req: false },
  { index: 4, wire: 'durability', kind: { struct: REPO_DURABILITY_FIELDS }, req: true },
  { index: 5, wire: 'durability_override', kind: { doubleStruct: REPO_DURABILITY_FIELDS }, req: false },
  { index: 6, wire: 'lineage_id', kind: 'doubleStr', req: false },
  { index: 7, wire: 'history_epoch', kind: 'doubleU64', req: false },
];

const ALTER_REPO_DURABILITY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'altered_repo', kind: 'string', req: true },
  { index: 1, wire: 'altered', kind: 'bool', req: true },
  { index: 2, wire: 'durability', kind: { struct: REPO_DURABILITY_FIELDS }, req: true },
];

const REPO_RECEIPT_OP_KINDS: readonly OpKindPayload[] = [
  {
    tag: 'describe_repo',
    read: (reader, depth) => readFieldMap(reader, DESCRIBE_REPO_FIELDS, 'describe repo receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, DESCRIBE_REPO_FIELDS, payload, depth),
  },
  {
    tag: 'alter_repo_durability',
    read: (reader, depth) => readFieldMap(reader, ALTER_REPO_DURABILITY_FIELDS, 'alter repo durability receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, ALTER_REPO_DURABILITY_FIELDS, payload, depth),
  },
];

/** Read reply 15 (`RepoReceiptDto`) after the envelope id. */
export function readRepoReceiptReply(reader: StrictReader, depth: number): Record<string, unknown> {
  // The receipt map itself consumes the level (`depth`).
  const record = readOpKindRecord(reader, 'repo receipt', REPO_RECEIPT_OP_KINDS, depth);
  return { typedReply: 15, ...record };
}

/** Write reply 15; the envelope header `{15: ...}` is the caller's. */
export function writeRepoReceiptReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  writeOpKindRecord(writer, 'repo receipt', value, REPO_RECEIPT_OP_KINDS, depth);
}

// ── id 16: AccessReceiptDto (op-kind envelope) ──────────────────────────────
//
// Rust `read/receipts/service/access_tree.rs` (task #2377): the payload is
// the keyed op-kind envelope `{0: op_kind, 1: payload}` — op-kind 0 the
// access tree, 1 chmod ack, 2 chown ack, 3 chgrp ack. Unknown envelope
// member ids are skipped within the depth budget (lane #2618b);
// `ResourceRef` rides the published slice codec;
// the chgrp group member is a present-nil `Option<u64>`.

const ACCESS_PRINCIPAL_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'u64Big', req: true },
  { index: 1, wire: 'name', kind: 'string', req: true },
];

const ACCESS_GROUP_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'u64Big', req: true },
  { index: 1, wire: 'name', kind: 'string', req: true },
  { index: 2, wire: 'members', kind: { vec: ACCESS_PRINCIPAL_FIELDS }, req: true, requirePresent: true },
];

const ACCESS_PRINCIPALS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'users', kind: { vec: ACCESS_PRINCIPAL_FIELDS }, req: true, requirePresent: true },
  { index: 1, wire: 'groups', kind: { vec: ACCESS_GROUP_FIELDS }, req: true, requirePresent: true },
];

const ACCESS_TREE_NODE_FIELDS: ReplyField[] = [];
ACCESS_TREE_NODE_FIELDS.push(
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'kind', kind: 'string', req: true },
  { index: 2, wire: 'owner', kind: 'u64Big', req: true },
  { index: 3, wire: 'owner_name', kind: 'doubleStr', req: false },
  { index: 4, wire: 'group', kind: 'doubleU64', req: false },
  { index: 5, wire: 'group_name', kind: 'doubleStr', req: false },
  { index: 6, wire: 'mode', kind: 'u32', req: true },
  { index: 7, wire: 'setuid', kind: 'bool', req: true },
  { index: 8, wire: 'children', kind: { doubleVecStruct: ACCESS_TREE_NODE_FIELDS }, req: false },
  { index: 9, wire: 'builtin', kind: 'doubleBool', req: false },
);

const ACCESS_TREE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'resources', kind: { struct: ACCESS_TREE_NODE_FIELDS }, req: true },
  { index: 1, wire: 'functions', kind: { vec: ACCESS_TREE_NODE_FIELDS }, req: true, requirePresent: true },
  { index: 2, wire: 'principals', kind: { struct: ACCESS_PRINCIPALS_FIELDS }, req: true },
];

const ACCESS_CHMOD_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'resource', kind: { sliceReply: 'ResourceRef' }, req: true },
  { index: 1, wire: 'mode', kind: 'u16', req: true },
];

const ACCESS_CHOWN_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'resource', kind: { sliceReply: 'ResourceRef' }, req: true },
  { index: 1, wire: 'owner', kind: 'u64Big', req: true },
];

const ACCESS_CHGRP_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'resource', kind: { sliceReply: 'ResourceRef' }, req: true },
  { index: 1, wire: 'group', kind: 'doubleU64', req: false },
];

const ACCESS_RECEIPT_OP_KINDS: readonly OpKindPayload[] = [
  {
    tag: 'access_tree',
    read: (reader, depth) => readFieldMap(reader, ACCESS_TREE_FIELDS, 'access tree receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, ACCESS_TREE_FIELDS, payload, depth),
  },
  {
    tag: 'chmod',
    read: (reader, depth) => readFieldMap(reader, ACCESS_CHMOD_FIELDS, 'chmod ack receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, ACCESS_CHMOD_FIELDS, payload, depth),
  },
  {
    tag: 'chown',
    read: (reader, depth) => readFieldMap(reader, ACCESS_CHOWN_FIELDS, 'chown ack receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, ACCESS_CHOWN_FIELDS, payload, depth),
  },
  {
    tag: 'chgrp',
    read: (reader, depth) => readFieldMap(reader, ACCESS_CHGRP_FIELDS, 'chgrp ack receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, ACCESS_CHGRP_FIELDS, payload, depth),
  },
];

/** Read reply 16 (`AccessReceiptDto`) after the envelope id. */
export function readAccessTreeReply(reader: StrictReader, depth: number): Record<string, unknown> {
  // The receipt map itself consumes the level (`depth`).
  const record = readOpKindRecord(reader, 'access receipt', ACCESS_RECEIPT_OP_KINDS, depth);
  return { typedReply: 16, ...record };
}

/** Write reply 16; the envelope header `{16: ...}` is the caller's. */
export function writeAccessTreeReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  writeOpKindRecord(writer, 'access receipt', value, ACCESS_RECEIPT_OP_KINDS, depth);
}

// ── id 17: DescribeFunction / ListValidators ────────────────────────────────

const FUNCTION_TIER_KIND_NAMES: readonly string[] = ['fast', 'optimized'];
const FUNCTION_TIER_MODE_NAMES: readonly string[] = ['auto', 'now', 'never'];
const FUNCTION_UPGRADE_STATE_NAMES: readonly string[] = ['idle', 'scheduled', 'failed', 'done', 'exhausted'];

const DESCRIBE_FUNCTION_TIER_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'tier', kind: { bareNames: FUNCTION_TIER_KIND_NAMES }, req: true },
  { index: 1, wire: 'mode', kind: { bareNames: FUNCTION_TIER_MODE_NAMES }, req: true },
  { index: 2, wire: 'calls_observed', kind: 'u64Big', req: true },
  { index: 3, wire: 'upgrade_state', kind: { bareNames: FUNCTION_UPGRADE_STATE_NAMES }, req: true },
];

function readDescribeFunctionState(reader: StrictReader, what: string, depth: number): Record<string, unknown> {
  const count = readRecordHeader(reader, what);
  let kind: number | undefined;
  let first: string | undefined;
  let second: string | undefined;
  // Lane #2618(b): unknown member ids are skipped (duplicate ids refused);
  // the loaded/unloadable/corrupt shape checks below stay strict.
  const unknownSeen = new Set<number>();
  for (let i = 0; i < count; i += 1) {
    const member = readStrictU8(reader, `${what} member id`);
    if (member === 0) {
      if (kind !== undefined) throw decodeError(`${what} duplicate member 0`);
      kind = readStrictU8(reader, `${what} kind`);
    } else if (member === 1) {
      if (first !== undefined) throw decodeError(`${what} duplicate member 1`);
      first = reader.readStr();
    } else if (member === 2) {
      if (second !== undefined) throw decodeError(`${what} duplicate member 2`);
      second = reader.readStr();
    } else {
      if (unknownSeen.has(member)) throw decodeError(`${what} duplicate member ${member}`);
      unknownSeen.add(member);
      reader.skipUnknownValue(what);
    }
  }
  if (kind === 0 && first === undefined && second === undefined) return { kind: 'loaded' };
  if (kind === 1 && first !== undefined && second === undefined) return { kind: 'unloadable', reason: first };
  if (kind === 2 && first !== undefined && second !== undefined) {
    return { kind: 'corrupt', expected: first, actual: second };
  }
  throw decodeError(`${what} incomplete or mismatched`);
}

function writeDescribeFunctionState(writer: WireWriter, value: unknown, what: string): void {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError(`QueryRecord member "${what}" requires a describe-function state object`);
  }
  const state = value as Record<string, unknown>;
  const kind = state['kind'];
  if (kind === 'loaded') {
    writer.writeMapHeader(1);
    writer.writeUnsigned(0);
    writer.writeUnsigned(0);
    return;
  }
  if (kind === 'unloadable') {
    if (typeof state['reason'] !== 'string') {
      throw new TypeError(`QueryRecord member "${what}" unloadable state requires a reason`);
    }
    writer.writeMapHeader(2);
    writer.writeUnsigned(0);
    writer.writeUnsigned(1);
    writer.writeUnsigned(1);
    writer.writeStr(state['reason']);
    return;
  }
  if (kind === 'corrupt') {
    if (typeof state['expected'] !== 'string' || typeof state['actual'] !== 'string') {
      throw new TypeError(`QueryRecord member "${what}" corrupt state requires expected and actual hashes`);
    }
    writer.writeMapHeader(3);
    writer.writeUnsigned(0);
    writer.writeUnsigned(2);
    writer.writeUnsigned(1);
    writer.writeStr(state['expected']);
    writer.writeUnsigned(2);
    writer.writeStr(state['actual']);
    return;
  }
  throw new TypeError(`QueryRecord member "${what}" requires state kind loaded | unloadable | corrupt`);
}

const DESCRIBE_FUNCTION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'lang', kind: 'string', req: true },
  { index: 2, wire: 'origin', kind: 'doubleStr', req: false },
  { index: 3, wire: 'abi', kind: 'doubleU32', req: false },
  { index: 4, wire: 'hash', kind: 'doubleStr', req: false },
  { index: 5, wire: 'size', kind: 'doubleU64', req: false },
  { index: 6, wire: 'optimize', kind: { bareNames: FUNCTION_TIER_MODE_NAMES }, req: true },
  { index: 7, wire: 'tier', kind: { doubleStruct: DESCRIBE_FUNCTION_TIER_FIELDS }, req: false },
  {
    index: 8,
    wire: 'state',
    kind: { custom: { read: readDescribeFunctionState, write: writeDescribeFunctionState } },
    req: true,
  },
  // Member 9 is optional: absent for rows compiled before the language
  // version was recorded and for non-shamir artifacts.
  { index: 9, wire: 'lang_version', kind: 'doubleU32', req: false },
];

const VALIDATOR_BINDING_ROW_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'validator_id', kind: 'string', req: true },
  { index: 1, wire: 'priority', kind: 'u16', req: true },
];

const LIST_VALIDATORS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'validators', kind: { vec: VALIDATOR_BINDING_ROW_FIELDS }, req: true, requirePresent: true },
  { index: 1, wire: 'table', kind: 'string', req: true },
];

const FUNCTION_VALIDATOR_OP_KINDS: readonly OpKindPayload[] = [
  {
    tag: 'describe_function',
    read: (reader, depth) => readFieldMap(reader, DESCRIBE_FUNCTION_FIELDS, 'describe function receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, DESCRIBE_FUNCTION_FIELDS, payload, depth),
  },
  {
    tag: 'list_validators',
    read: (reader, depth) => readFieldMap(reader, LIST_VALIDATORS_FIELDS, 'list validators receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, LIST_VALIDATORS_FIELDS, payload, depth),
  },
];

/** Read reply 17 (`FunctionValidatorReceiptDto`) after the envelope id. */
export function readFunctionValidatorReply(reader: StrictReader, depth: number): Record<string, unknown> {
  // The receipt map itself consumes the level (`depth`).
  const record = readOpKindRecord(reader, 'function validator receipt', FUNCTION_VALIDATOR_OP_KINDS, depth);
  return { typedReply: 17, ...record };
}

/** Write reply 17; the envelope header `{17: ...}` is the caller's. */
export function writeFunctionValidatorReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  writeOpKindRecord(writer, 'function validator receipt', value, FUNCTION_VALIDATOR_OP_KINDS, depth);
}

// ── id 20: BufferConfig ─────────────────────────────────────────────────────

const BUFFER_CONFIG_OP_KIND_NAMES: readonly string[] = ['get', 'set', 'alter'];

export const BUFFER_CONFIG_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'max_bytes', kind: 'u64Big', req: true },
  { index: 1, wire: 'max_entries', kind: 'u64Big', req: true },
  { index: 2, wire: 'ttl_ms', kind: 'optU64Big', req: false },
  // Member ids 3/4 are RETIRED (the removed inert `flush_*` knobs): under
  // the lane #2618 reply contract `readFieldMap` SKIPS such an unknown id
  // (value drained with the depth budget) and refuses a repeated one.
];

const BUFFER_CONFIG_RECEIPT_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'config', kind: { doubleStruct: BUFFER_CONFIG_FIELDS }, req: false },
  { index: 1, wire: 'op_kind', kind: { bareNames: BUFFER_CONFIG_OP_KIND_NAMES }, req: true },
  { index: 2, wire: 'table', kind: 'string', req: true },
  { index: 3, wire: 'repo', kind: 'string', req: true },
];

/** Read reply 20 (`BufferConfigReceipt`) after the envelope id. */
export function readBufferConfigReply(reader: StrictReader, depth: number): Record<string, unknown> {
  const payload = readFieldMap(reader, BUFFER_CONFIG_RECEIPT_FIELDS, 'typed reply 20', depth);
  return { typedReply: 20, ...payload };
}

/** Write reply 20; the envelope header `{20: ...}` is the caller's. */
export function writeBufferConfigReply(writer: WireWriter, payload: Record<string, unknown>, depth: number): void {
  writeFieldMap(writer, BUFFER_CONFIG_RECEIPT_FIELDS, payload, depth);
}

// ── id 26: ListDirectory ────────────────────────────────────────────────────

const USER_DIRECTORY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'principal64', kind: 'u64Big', req: true },
  { index: 2, wire: 'superuser', kind: 'bool', req: true },
  { index: 3, wire: 'database', kind: 'doubleStr', req: false },
];

const FUNCTION_DIRECTORY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'name', kind: 'string', req: true },
  { index: 1, wire: 'kind', kind: 'string', req: true },
];

const VALIDATOR_DIRECTORY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'name', kind: 'string', req: true },
  { index: 2, wire: 'kind', kind: 'string', req: true },
  { index: 3, wire: 'bound_in', kind: 'strVec', req: true },
];

const LIST_DIRECTORY_TARGETS: readonly { readonly tag: number; readonly name: string }[] = [
  { tag: 4, name: 'users' },
  { tag: 5, name: 'functions' },
  { tag: 6, name: 'validators' },
  { tag: 7, name: 'function_folders' },
];

/** Read reply 26 (`ListDirectoryReceipt`) after the envelope id. */
export function readListDirectoryReply(reader: StrictReader, depth: number): Record<string, unknown> {
  const count = readRecordHeader(reader, 'list directory receipt');
  let tag: number | undefined;
  let entries: unknown[] | undefined;
  // Lane #2618(b): unknown member ids are skipped (duplicate ids refused);
  // the target/entries shape checks stay strict.
  const unknownSeen = new Set<number>();
  for (let i = 0; i < count; i += 1) {
    const member = readStrictU8(reader, 'list directory receipt member id');
    if (member === 0) {
      if (tag !== undefined) throw decodeError('list directory receipt duplicate member 0');
      tag = readStrictU8(reader, 'list directory receipt target');
      if (LIST_DIRECTORY_TARGETS.find((row) => row.tag === tag) === undefined) {
        throw decodeError('list directory receipt unknown target');
      }
    } else if (member === 1) {
      if (entries !== undefined) throw decodeError('list directory receipt duplicate member 1');
      if (tag === undefined) throw decodeError('list directory receipt target must precede entries');
      const itemCount = reader.readArrayHeader();
      const items: unknown[] = [];
      // The entries array consumes `depth - 1`; each entry map sits at
      // `depth - 2`.
      for (let e = 0; e < itemCount; e += 1) {
        if (tag === 4) items.push(readFieldMap(reader, USER_DIRECTORY_FIELDS, 'user directory entry', depth - 2));
        else if (tag === 5) items.push(readFieldMap(reader, FUNCTION_DIRECTORY_FIELDS, 'function directory entry', depth - 2));
        else if (tag === 6) items.push(readFieldMap(reader, VALIDATOR_DIRECTORY_FIELDS, 'validator directory entry', depth - 2));
        else items.push(reader.readStr());
      }
      entries = items;
    } else {
      if (unknownSeen.has(member)) throw decodeError(`list directory receipt duplicate member ${member}`);
      unknownSeen.add(member);
      reader.skipUnknownValue('list directory receipt');
    }
  }
  if (tag === undefined || entries === undefined) throw decodeError('incomplete list directory receipt');
  const target = (LIST_DIRECTORY_TARGETS.find((row) => row.tag === tag) as { readonly name: string }).name;
  return { typedReply: 26, target, entries };
}

/** Write reply 26; the envelope header `{26: ...}` is the caller's. */
export function writeListDirectoryReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  const targetValue = value['target'];
  if (typeof targetValue !== 'string') {
    throw new TypeError('QueryRecord list directory receipt requires a target display name');
  }
  const target = LIST_DIRECTORY_TARGETS.find((row) => row.name === targetValue);
  if (target === undefined) {
    throw new TypeError('QueryRecord list directory receipt requires a known target');
  }
  const entries = value['entries'];
  if (!Array.isArray(entries)) {
    throw new TypeError('QueryRecord list directory receipt requires an entries array');
  }
  writer.writeMapHeader(2);
  writer.writeUnsigned(0);
  writer.writeUnsigned(target.tag);
  writer.writeUnsigned(1);
  writer.writeArrayHeader(entries.length);
  // Mirror of the read side: the entries array consumes `depth - 1`, each
  // entry map sits at `depth - 2`.
  for (const entry of entries) {
    if (target.tag === 4) writeFieldMap(writer, USER_DIRECTORY_FIELDS, entry, depth - 2);
    else if (target.tag === 5) writeFieldMap(writer, FUNCTION_DIRECTORY_FIELDS, entry, depth - 2);
    else if (target.tag === 6) writeFieldMap(writer, VALIDATOR_DIRECTORY_FIELDS, entry, depth - 2);
    else {
      if (typeof entry !== 'string') {
        throw new TypeError('QueryRecord function folder directory entry must be a string');
      }
      writer.writeStr(entry);
    }
  }
}

// ── id 27: BackupReceiptDto (op-kind envelope) ──────────────────────────────
//
// Rust `read/receipts/base/backup_receipt.rs` (task #2377): the keyed
// op-kind envelope `{0: op_kind, 1: payload}` — op-kind 0 start, 1 status,
// 2 cancel. Optional members are double options (absent, explicit nil and
// present value stay distinct); `started_at_unix_ns` is a string.

const BACKUP_START_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'backup_id', kind: 'string', req: true },
  { index: 1, wire: 'destination', kind: 'string', req: true },
];

const BACKUP_REPO_PROGRESS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'repo', kind: 'string', req: true },
  { index: 1, wire: 'bytes_hashed', kind: 'u64Big', req: true },
  { index: 2, wire: 'files_hashed', kind: 'u64Big', req: true },
];

const BACKUP_PROGRESS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'stage', kind: 'string', req: true },
  { index: 1, wire: 'failed_stage', kind: 'doubleStr', req: false },
  { index: 2, wire: 'started_at_unix_ns', kind: 'string', req: true },
  { index: 3, wire: 'per_repo', kind: { vec: BACKUP_REPO_PROGRESS_FIELDS }, req: true, requirePresent: true },
  { index: 4, wire: 'last_error', kind: 'doubleStr', req: false },
];

const BACKUP_SCHEDULE_RUNS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'scheduled_started', kind: 'u64Big', req: true },
  { index: 1, wire: 'scheduled_skipped_busy', kind: 'u64Big', req: true },
  { index: 2, wire: 'scheduled_skipped_window', kind: 'u64Big', req: true },
  { index: 3, wire: 'scheduled_failed', kind: 'u64Big', req: true },
  { index: 4, wire: 'scheduled_completed', kind: 'u64Big', req: true },
  { index: 5, wire: 'failure_streak', kind: 'u64Big', req: true },
  { index: 6, wire: 'retention_deleted', kind: 'u64Big', req: true },
  { index: 7, wire: 'retention_failed', kind: 'u64Big', req: true },
];

const BACKUP_SCHEDULE_LAST_RUN_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'started_at_unix_ns', kind: 'string', req: true },
  { index: 1, wire: 'result', kind: 'string', req: true },
  { index: 2, wire: 'stage', kind: 'string', req: true },
  { index: 3, wire: 'reason', kind: 'doubleStr', req: false },
];

const BACKUP_SCHEDULE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'enabled', kind: 'bool', req: true },
  { index: 1, wire: 'interval_seconds', kind: 'u64Big', req: true },
  { index: 2, wire: 'window', kind: 'doubleStr', req: false },
  { index: 3, wire: 'keep_last', kind: 'u64Big', req: true },
  { index: 4, wire: 'run_on_start', kind: 'bool', req: true },
  { index: 5, wire: 'next_run_unix_ns', kind: 'doubleStr', req: false },
  { index: 6, wire: 'last_run', kind: { doubleStruct: BACKUP_SCHEDULE_LAST_RUN_FIELDS }, req: false },
  { index: 7, wire: 'runs', kind: { struct: BACKUP_SCHEDULE_RUNS_FIELDS }, req: true },
];

const BACKUP_STATUS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'backup_id', kind: 'string', req: true },
  { index: 1, wire: 'destination', kind: 'string', req: true },
  { index: 2, wire: 'dest_dir', kind: 'doubleStr', req: false },
  { index: 3, wire: 'started_at_unix_ns', kind: 'string', req: true },
  { index: 4, wire: 'running', kind: 'bool', req: true },
  { index: 5, wire: 'cancel_requested', kind: 'bool', req: true },
  { index: 6, wire: 'stage', kind: 'string', req: true },
  { index: 7, wire: 'progress', kind: { struct: BACKUP_PROGRESS_FIELDS }, req: true },
  { index: 8, wire: 'excluded_repos', kind: 'strVec', req: true },
  { index: 9, wire: 'repos_in_snapshot', kind: 'u64Big', req: true },
  { index: 10, wire: 'repos_created_during', kind: 'u64Big', req: true },
  { index: 11, wire: 'last_error', kind: 'doubleStr', req: false },
  { index: 12, wire: 'schedule', kind: { doubleStruct: BACKUP_SCHEDULE_FIELDS }, req: false },
];

const BACKUP_CANCEL_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'cancelled', kind: 'bool', req: true },
];

const BACKUP_RECEIPT_OP_KINDS: readonly OpKindPayload[] = [
  {
    tag: 'start',
    read: (reader, depth) => readFieldMap(reader, BACKUP_START_FIELDS, 'start backup receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, BACKUP_START_FIELDS, payload, depth),
  },
  {
    tag: 'status',
    read: (reader, depth) => readFieldMap(reader, BACKUP_STATUS_FIELDS, 'backup status receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, BACKUP_STATUS_FIELDS, payload, depth),
  },
  {
    tag: 'cancel',
    read: (reader, depth) => readFieldMap(reader, BACKUP_CANCEL_FIELDS, 'cancel backup receipt', depth),
    write: (writer, payload, depth) => writeFieldMap(writer, BACKUP_CANCEL_FIELDS, payload, depth),
  },
];

/** Read reply 27 (`BackupReceiptDto`) after the envelope id. */
export function readBackupReceiptReply(reader: StrictReader, depth: number): Record<string, unknown> {
  // The receipt map itself consumes the level (`depth`).
  const record = readOpKindRecord(reader, 'backup receipt', BACKUP_RECEIPT_OP_KINDS, depth);
  return { typedReply: 27, ...record };
}

/** Write reply 27; the envelope header `{27: ...}` is the caller's. */
export function writeBackupReceiptReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  writeOpKindRecord(writer, 'backup receipt', value, BACKUP_RECEIPT_OP_KINDS, depth);
}
