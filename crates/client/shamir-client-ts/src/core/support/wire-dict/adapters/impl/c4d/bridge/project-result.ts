/**
 * The result projection of the numeric dial bridge (lane A2).
 *
 * The wire-dictionary decoders produce the NUMERIC named forms: a data map
 * is `{entries:[{key,value},…]}`, a float is the boxed `{f64}`, a record
 * slot may be a typed-reply envelope, and every absent `Option` member is a
 * synthesized `null`. The public API never sees those shapes — it sees what
 * the legacy NAMED encoder produced: plain objects for user data, plain
 * numbers for floats, `records` as `[{field: value}]`, and members whose
 * Rust serde SKIPS them simply ABSENT.
 *
 * So the projection is the named-shape inverse, driven by the same
 * generated tables: for `QueryResult` an absent `Option` member (`dv` null +
 * `skip_serializing_if = "Option::is_none"`) is DROPPED, user data inside
 * `records`/`value` is expanded from `{entries}` to a plain object (an
 * explicit user nil stays `null`, a user field literally named `entries`
 * stays a field), and a typed reply envelope (`{typedReply: id, …}`) is
 * service-owned and passes through. Bin values stay `Uint8Array`.
 *
 * Enum members that the public API reads by their SERDE tag are inverted
 * too: `VisibilityState` (`{variant:"pending",…}` → `{state:"pending",…}`,
 * the shape `validateTransactionVisibility` requires), `ActivityRow`
 * (`kind`), and the externally tagged `DdlOpKind`/`DdlOpState`/`MetricValue`
 * (`{variant,…}` → `{variant:{…}}`). A user DATA map is never walked by
 * these rules — only declared service-owned members are.
 */

import { wireFaultLabel } from '../../../../primitives/fault-codes.js';
import { WireStrictError } from '../../../../primitives/errors.js';
import { StrictReader } from '../../../../primitives/reader.js';
import { setNamed } from '../../../../../dictionary/field-map.js';
import { fieldFaults } from '../../../../../errors.js';
import { structTable } from './lower-schema.js';
import { keepBigInt, pendingPositions, position } from '../../../../../../visibility/positions.js';

const DICTIONARY_FENCE_REPO = Symbol.for('shamir.dictionaryFenceRepo');

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

interface MapEntry {
  readonly key: string;
  readonly value: unknown;
}

/** True for the decoder's ordered QueryValue map form `{entries:[{key,value}]}`. */
function mapEntries(value: Record<string, unknown>): readonly MapEntry[] | undefined {
  const entries = value['entries'];
  if (!Array.isArray(entries)) return undefined;
  for (const entry of entries) {
    if (!isRecord(entry) || typeof entry['key'] !== 'string' || !('value' in entry)) return undefined;
  }
  return entries as readonly MapEntry[];
}

/**
 * Project one DECODED `QueryValue` tree into its public JS form: a map
 * becomes a plain object (insertion order), a boxed float a number, an
 * array element-wise; everything else (bin, string, integer, bigint,
 * boolean, nil) is unchanged.
 */
export function projectData(value: unknown): unknown {
  if (Array.isArray(value)) return value.map((item) => projectData(item));
  if (!isRecord(value)) return value;
  if ('f64' in value && typeof value['f64'] === 'number' && Object.keys(value).length === 1) {
    return value['f64'];
  }
  const entries = mapEntries(value);
  if (entries === undefined) return value;
  const out: Record<string, unknown> = {};
  for (const entry of entries) out[entry.key] = projectData(entry.value);
  return out;
}

/**
 * Inverse of the EXTERNALLY tagged named rule (`At`, `SubAction`,
 * `DdlOpKind`, `DdlOpState`, `PurgeScope`, `MetricValue`): a unit variant is already the
 * wire string, a newtype variant `{variant, 0: payload}` becomes
 * `{variant: payload}`, a struct variant `{variant, …members}` becomes
 * `{variant: {…members}}`.
 */
export function projectExternalEnum(value: unknown): unknown {
  if (typeof value === 'string') return value;
  if (!isRecord(value) || typeof value['variant'] !== 'string') return value;
  const members: Record<string, unknown> = {};
  for (const [key, item] of Object.entries(value)) {
    if (key !== 'variant') members[key] = item;
  }
  const keys = Object.keys(members);
  if (keys.length === 1 && keys[0] === '0') {
    return { [value['variant']]: members['0'] };
  }
  return { [value['variant']]: members };
}

/**
 * Inverse of the INTERNALLY tagged named rule (`SelectItem`/`Pagination`/
 * `Temporal`/`VisibilityState`/`VisibilityWait`/`ListOp`/`ActivityRow`):
 * `{variant, …members}` becomes `{<tag>: variant, …members}`; a unit variant
 * (decoded as the bare wire string) becomes `{<tag>: value}`.
 */
export function projectTaggedEnum(tag: string, value: unknown): unknown {
  if (typeof value === 'string') return { [tag]: value };
  if (!isRecord(value) || typeof value['variant'] !== 'string') return value;
  const out: Record<string, unknown> = { [tag]: value['variant'] };
  for (const [key, item] of Object.entries(value)) {
    if (key !== 'variant') out[key] = item;
  }
  return out;
}

/** A `VisibilityState`: its positions are `bigint`. */
function projectVisibility(value: unknown): unknown {
  const state = projectTaggedEnum('state', value);
  if (!isRecord(state) || state['state'] !== 'pending') return state;
  return pendingPositions(state, position(state['visible_through']), position(state['blocking_version']));
}

/**
 * The Rust `Option` members of `TransactionInfo`
 * (`transaction_info.rs`): serde `skip_serializing_if = "Option::is_none"`
 * omits them on the named side, but the numeric adapter's decoder
 * synthesizes `null` for every absent member — a null must be DROPPED,
 * not passed through, or `validateTransactionVisibility` treats it as a
 * present-but-malformed value on valid aborted/indeterminate outcomes.
 * `tx_id`/`status`/`materialized` are required (never null).
 */
const TRANSACTION_INFO_OPTIONS: ReadonlySet<string> = new Set([
  'reason', 'abort_code', 'error', 'snapshot_version', 'commit_version', 'visibility',
]);

/** `abort_code` is a small code: a `number`, anything wider is a malformed reply. */
function abortCodeNumber(value: unknown): number {
  const code = typeof value === 'bigint' || typeof value === 'number' ? Number(value) : NaN;
  if (!Number.isSafeInteger(code) || code < 0) {
    throw new WireStrictError('decode', 'TransactionInfo: abort_code is not a safe unsigned integer');
  }
  return code;
}

/**
 * Project the `TransactionInfo` adapter form (`visibility` is tagged):
 * `tx_id` and the versions are `bigint`, `abort_code` a `number`.
 */
export function projectTransactionInfo(value: unknown): unknown {
  if (!isRecord(value)) return value;
  const out: Record<string, unknown> = {};
  for (const [key, item] of Object.entries(value)) {
    if (item === null && TRANSACTION_INFO_OPTIONS.has(key)) continue;
    if (key === 'tx_id' && (typeof item === 'number' || typeof item === 'bigint')) {
      out[key] = BigInt(item);
    } else if (key === 'snapshot_version' || key === 'commit_version') {
      out[key] = position(item);
    } else if (key === 'abort_code') {
      out[key] = abortCodeNumber(item);
    } else if (key === 'visibility') {
      out[key] = projectVisibility(item);
    } else if (key === 'reason' || key === 'error') {
      const reasonRepo = key === 'reason' && isRecord(item) ? item['repo'] : undefined;
      if (reasonRepo !== undefined) {
        Object.defineProperty(out, DICTIONARY_FENCE_REPO, { value: reasonRepo });
      }
      // Numeric `WireFault` objects fold to the stable label string.
      out[key] = wireFaultLabel(item) ?? item;
      const faults = key === 'reason' ? fieldFaults(item) : [];
      if (faults.length > 0) out['faults'] = faults;
    } else {
      out[key] = item;
    }
  }
  return keepBigInt(out, ['tx_id', 'snapshot_version', 'commit_version']);
}

/** Project one decoded `QueryRecord` (a row, an id-byte record or a typed reply). */
export function projectRecord(value: unknown): unknown {
  if (!isRecord(value)) return projectData(value);
  if (typeof value['typedReply'] === 'number') return value;
  return projectData(value);
}

/** A struct whose absent members are skipped: drop the decoder's `null`s. */
function withoutNulls(value: unknown): unknown {
  if (!isRecord(value)) return value;
  return Object.fromEntries(Object.entries(value).filter(([, item]) => item !== null));
}

/**
 * Project one decoded `QueryResult`: `records` rows and the `value` leaf
 * become public data, and a skipped `Option` member is dropped so the public
 * shape matches the named encoder's (a present user `null` inside data is
 * preserved).
 */
export function projectQueryResult(value: unknown): unknown {
  if (!isRecord(value)) return value;
  const table = structTable('QueryResult');
  if (table === undefined) return value;
  const out: Record<string, unknown> = {};
  for (const field of table.fields) {
    if (!(field.wire in value)) continue;
    const raw = value[field.wire];
    if (raw === undefined) continue;
    if (raw === null && field.option) {
      // serde skips an absent Option on the named side: drop, never emit.
      continue;
    }
    // `skip_serializing_if`: `skipped == false` and an empty `corrupt_records`
    // are absent on the named path.
    if (field.wire === 'skipped' && raw === false) continue;
    if (field.wire === 'corrupt_records' && Array.isArray(raw) && raw.length === 0) continue;
    if (field.wire === 'records' && Array.isArray(raw)) {
      out[field.wire] = raw.map((item) => projectRecord(item));
      continue;
    }
    if (field.wire === 'value') {
      out[field.wire] = projectData(raw);
      continue;
    }
    if (field.wire === 'receipt') {
      out[field.wire] = projectTransactionInfo(raw);
      continue;
    }
    if (field.wire === 'ddl_status') {
      out[field.wire] = projectExternalEnum(raw);
      continue;
    }
    // Every `Option` member of these two is skipped on the named side.
    out[field.wire] = field.wire === 'pagination' || field.wire === 'explain' ? withoutNulls(raw) : raw;
  }
  return out;
}

/** A designated alias after the strict grant-slot decode (`grant-slot.ts`). */
function isCheckedGrant(value: unknown): boolean {
  if (!isRecord(value)) return false;
  const kind = value['kind'];
  return (kind === 'subscribe' && 'grant' in value) || (kind === 'unsubscribe' && 'subId' in value);
}

/** Project one decoded `BatchResponse` (grant slots pass through untouched). */
function projectBatchResponse(value: unknown): unknown {
  if (!isRecord(value)) return value;
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (key === 'results' && isRecord(raw)) {
      const results: Record<string, unknown> = {};
      for (const [alias, item] of Object.entries(raw)) {
        results[alias] = isCheckedGrant(item) ? item : projectQueryResult(item);
      }
      out[key] = results;
      continue;
    }
    if ((key === 'interner_delta' || key === 'edge_provenance') && isRecord(raw) && Object.keys(raw).length === 0) {
      // `skip_serializing_if = "TMap::is_empty"`: absent on the named path.
      continue;
    }
    if (key === 'transaction') {
      // `skip_serializing_if = "Option::is_none"`: absent on the named path.
      if (raw === null) continue;
      out[key] = projectTransactionInfo(raw);
      continue;
    }
    if (key === 'id') {
      out[key] = projectData(raw);
      continue;
    }
    out[key] = raw;
  }
  return out;
}

/** `ActivityPage`: each row's `kind` tag is an internally tagged enum;
 * `continuation` and `session_handle` are skipped when absent. */
function projectActivityPage(value: unknown): unknown {
  if (!isRecord(value)) return value;
  const rows = value['rows'];
  if (!Array.isArray(rows)) return value;
  const page = withoutNulls(value) as Record<string, unknown>;
  return { ...page, rows: rows.map((row) => withoutNulls(projectTaggedEnum('kind', row))) };
}

/** `OperatorStatus`: the sparse durability overrides drop their unset members. */
function projectOperatorStatus(value: unknown): unknown {
  if (!isRecord(value) || !Array.isArray(value['repositories'])) return value;
  return {
    ...value,
    repositories: value['repositories'].map((repo) => (isRecord(repo)
      ? { ...repo, effective: withoutNulls(repo['effective']), stored: withoutNulls(repo['stored']) }
      : repo)),
  };
}

// ── `read_log`, `read_audit` and `server_metrics` ───────────────────

/** Each struct of a list through `project`. */
function structs(value: unknown, project: (item: Record<string, unknown>) => unknown): unknown {
  return Array.isArray(value) ? value.map((item) => (isRecord(item) ? project(item) : item)) : value;
}

/** A struct without its absent members; the `exact` ones are `bigint` for every host. */
function exactStruct(value: Record<string, unknown>, exact: readonly string[]): Record<string, unknown> {
  const out = withoutNulls(value) as Record<string, unknown>;
  for (const member of exact) {
    if (member in out) out[member] = position(out[member]);
  }
  return keepBigInt(out, exact);
}

/** A generic MessagePack value as plain data. */
function plainValue(value: unknown): unknown {
  if (Array.isArray(value)) return value.map((item) => plainValue(item));
  if (!isRecord(value)) return value;
  for (const float of ['f64', 'f32']) {
    if (typeof value[float] === 'number') return value[float];
  }
  const entries = mapEntries(value);
  if (entries === undefined) {
    throw new WireStrictError('decode', 'AuditRecord: details take texts for keys and no extension value');
  }
  const out: Record<string, unknown> = {};
  for (const entry of entries) setNamed(out, entry.key, plainValue(entry.value));
  return out;
}

/**
 * `AuditRecord`: `details` is one MessagePack value inside a BIN. The generic
 * reader keeps an integer above `i64` a `bigint`; as `QueryValue` it is a text.
 */
function projectAuditRecord(value: Record<string, unknown>): unknown {
  const out = exactStruct(value, ['seq', 'time_ns']);
  if (out['details'] instanceof Uint8Array) {
    const reader = new StrictReader(out['details']);
    out['details'] = plainValue(reader.readValue());
    reader.finish();
  }
  return out;
}

/** `MetricSample`: `value` is externally tagged; an empty list is skipped, as on the named path. */
function projectMetricSample(value: Record<string, unknown>): unknown {
  const out = withoutNulls(value) as Record<string, unknown>;
  for (const member of ['buckets', 'quantiles']) {
    const list = out[member];
    if (Array.isArray(list) && list.length === 0) delete out[member];
  }
  if ('buckets' in out) out['buckets'] = structs(out['buckets'], withoutNulls);
  if ('value' in out) out['value'] = projectExternalEnum(out['value']);
  return out;
}

/** `DdlOpStatus`: `kind` and `state` are externally tagged enums. */
function projectDdlOpStatus(value: unknown): unknown {
  if (!isRecord(value)) return value;
  return {
    ...value,
    ...('kind' in value ? { kind: projectExternalEnum(value['kind']) } : {}),
    ...('state' in value ? { state: projectExternalEnum(value['state']) } : {}),
  };
}

/**
 * Project one decoded `DbResponse` body into the public named shape. Roots
 * that carry user data are projected; the service-owned roots pass through
 * with their own named forms.
 */
export function projectDbReply(response: Record<string, unknown>): Record<string, unknown> {
  switch (response['kind']) {
    case 'batch':
    case 'tx_batch': {
      const inner = response['response'];
      return { ...response, response: projectBatchResponse(inner) };
    }
    case 'cursor_page':
      return { ...response, page: projectQueryResult(response['page']) };
    case 'record':
      return { ...response, record: projectRecord(response['record']) };
    case 'tx_opened': {
      const opened: Record<string, unknown> = {
        ...response,
        snapshot_version: position(response['snapshot_version']),
      };
      for (const key of ['idle_timeout_secs', 'lifetime_secs'] as const) {
        const value = response[key];
        if (value == null) delete opened[key];
        else opened[key] = position(value);
      }
      return keepBigInt(opened, ['snapshot_version', 'idle_timeout_secs', 'lifetime_secs']);
    }
    case 'tx_committed':
      return { ...response, transaction: projectTransactionInfo(response['transaction']) };
    case 'visibility_observed':
      return { ...response, visibility: projectVisibility(response['visibility']) };
    case 'activity_page':
      return { ...response, page: projectActivityPage(response['page']) };
    case 'status':
      return { ...response, status: projectOperatorStatus(response['status']) };
    case 'read_log': {
      const line = (item: Record<string, unknown>): unknown => exactStruct(item, ['seq', 'offset', 'time_ns']);
      return exactStruct({ ...response, records: structs(response['records'], line) }, ['ring_id']);
    }
    case 'read_audit':
      return exactStruct({ ...response, records: structs(response['records'], projectAuditRecord) }, []);
    case 'server_metrics':
      return { ...response, samples: structs(response['samples'], projectMetricSample) };
    case 'ddl_op_status':
      return response['status'] === null || response['status'] === undefined
        ? response
        : { ...response, status: projectDdlOpStatus(response['status']) };
    default:
      return response;
  }
}
