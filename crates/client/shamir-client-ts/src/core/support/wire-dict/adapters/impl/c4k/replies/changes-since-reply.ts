/**
 * The typed reply family 4 of the C4k `QueryRecord` adapter: the
 * `changes_since` response (`crates/query/shamir-query-types/src/admin/
 * types/changes_since_response/**`, temporal T4).
 *
 * Field tables (declaration-index keyed, verified against the numeric
 * golden of `read/tests/core/query_record_unit_tests.rs`
 * `typed_export_records_use_numeric_golden_envelopes_and_roundtrip`:
 * `81 04 84 00 07 01 90 02 c0 03 08` — the no-skip `events` vec writes the
 * empty array, the plain `gap_at` `Option` writes present-nil `c0`, and the
 * skipped options leave holes when `None`):
 * - `ChangesSinceResponse`: `{0: changes_since, 1: events, 2: gap_at,
 *   3: visible_through?, 4: lineage_id?, 5: history_epoch?}`; positions ride
 *   `u64_wire` (uint, non-negative int or the decimal string of a value above
 *   `i64::MAX`); lineage is exactly 32 lowercase hexadecimal characters;
 * - `ChangesSinceEvent`: `{0: repo, 1: commit_version, 2: tx_id,
 *   3: actor, 4: timestamp_ns, 5: changes}`;
 * - `ChangesSinceRecordChange`: `{0: table, 1: key, 2: op, 3: value}` —
 *   `key` is a MessagePack BIN frame (`serde_bytes_compat`), `value` is
 *   the optional transparent-`Some` BYTE-INTEGER ARRAY (`serde_opt_bytes_
 *   compat`, `None` = `c0`), `op` is the bare `ChangeOpKind` index.
 *
 * The decoded `actor` is the externally tagged `Actor` shape: `'System'`,
 * `{Admin: id}` or `{User: id}` (PascalCase variant names, the named-form
 * strings).
 */

import type { StrictReader } from '../../../../primitives/reader.js';
import type { WireWriter } from '../../../../primitives/writer.js';
import { CHANGES_SINCE_IDENTITY_FIELDS as DICTIONARY_CHANGES_SINCE_IDENTITY_FIELDS } from '../../../../ids/generated/ids.gen.js';
import {
  writeFieldMap, readFieldMap,
  type ReplyField,
} from '../typed-reply-shared.js';

const CHANGE_OP_NAMES: readonly string[] = ['Put', 'Delete'];

const RECORD_CHANGE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'table', kind: 'string', req: true },
  { index: 1, wire: 'key', kind: 'bin', req: true },
  { index: 2, wire: 'op', kind: { bareNames: CHANGE_OP_NAMES }, req: true },
  // `Option<Vec<u8>>` without the skip attr: present-nil (`c0`).
  { index: 3, wire: 'value', kind: 'optBinInts', req: false, nilWhenAbsent: true },
  // Present only when the request set `incarnations`.
  { index: 4, wire: 'incarnation', kind: 'checksum16Skip', req: false },
];

const EVENT_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'repo', kind: 'string', req: true },
  { index: 1, wire: 'commit_version', kind: 'u64Wire', req: true },
  { index: 2, wire: 'tx_id', kind: 'u64Wire', req: true },
  { index: 3, wire: 'actor', kind: 'actor', req: true },
  { index: 4, wire: 'timestamp_ns', kind: 'u64Wire', req: true },
  { index: 5, wire: 'changes', kind: { vec: RECORD_CHANGE_FIELDS }, req: true },
];

const CHANGES_SINCE_IDENTITY_FIELDS: readonly ReplyField[] = DICTIONARY_CHANGES_SINCE_IDENTITY_FIELDS.map((field): ReplyField => ({
  index: field.index,
  wire: field.wire,
  kind: field.type === 'string' ? 'optStrSkip' : 'optU64Big',
  req: false,
  omitWhenAbsent: field.type === 'string',
}));

const CHANGES_SINCE_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'changes_since', kind: 'u64Wire', req: true },
  { index: 1, wire: 'events', kind: { vec: EVENT_FIELDS }, req: true },
  // Plain `Option` (no skip): present-nil `c0`, decoded `null`.
  { index: 2, wire: 'gap_at', kind: 'optU64', req: false, nilWhenAbsent: true },
  // `skip_serializing_if = Option::is_none`: absent hole, decoded `null`.
  { index: 3, wire: 'visible_through', kind: 'optU64', req: false },
  ...CHANGES_SINCE_IDENTITY_FIELDS,
];

/** Read the changes-since payload (reply id 4) after the envelope id was
 * consumed; returns the full `{typedReply: 4, ...members}` record. */
export function readChangesSinceReply(reader: StrictReader, depth: number): Record<string, unknown> {
  // The payload map is the family's own map: it consumes `depth`.
  const payload = readFieldMap(reader, CHANGES_SINCE_FIELDS, 'typed reply 4', depth);
  return { typedReply: 4, ...payload };
}

/** Write the changes-since payload (reply id 4); the envelope header
 * `{4: ...}` is written by the caller. */
export function writeChangesSinceReply(writer: WireWriter, payload: Record<string, unknown>, depth: number): void {
  writeFieldMap(writer, CHANGES_SINCE_FIELDS, payload, depth);
}
