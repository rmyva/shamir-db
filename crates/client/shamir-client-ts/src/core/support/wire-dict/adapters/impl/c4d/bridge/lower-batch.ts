/**
 * The batch-graph lowering of the numeric dial bridge (lane A2).
 *
 * Owns the shapes the public batch builder produces
 * (`builders/write/batch.ts`, `builders/stream/subscribe.ts`,
 * `types/write/batch.ts`):
 * - `QueryEntry` — the op fields FLATTENED beside the four entry metadata
 *   members (`return_result`, `after`, `when`, `abort_on_skip`), which the
 *   adapter wants at the entry level with the op under `op`;
 * - `BatchOp` — the flat serde form with ONE discriminator key
 *   (`{insert_into:"users",values:[…]}`), mapped to the adapter's
 *   `{variant:"insert_into", insert_into:{repo:"main",table:"users"}, …}`;
 * - `SubBatchOp` (`{batch, bind}`), `ForEachOp` (the builder's
 *   `{over, bind_row, for_each}` versus the adapter's `{over, bind_row,
 *   batch}` — the wire key differs because `SubBatchOp` already owns
 *   `batch`), `SubscribeOp`/`DeliverMode` and `TableRef`.
 *
 * The 94 discriminator keys come from the adapter's own closed variant
 * table (`adapters/c4m/batch-op.ts` `BATCH_OP_VARIANTS`), which the
 * existing drift test pins against the Rust `op_kind!` macro, so a new
 * public constructor without a lowering path cannot slip through: an
 * unknown key leaves the entry untagged and the adapter refuses it, and a
 * known key whose payload type has no rule refuses here.
 *
 * `application_schema` (declaration id 80) is lowered as an external enum
 * using the adapter's `{variant, ...payload}` form. Nested migration payloads
 * still resolve through their declared generated/adapter types and refuse
 * unsupported members rather than passing them through.
 * `list_activity`, `list_shape_stats`, `reset_shape_stats`, `read_log`,
 * `read_audit` and `server_metrics` are different:
 * their marker is routing data only and is removed before lowering.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { REQUEST_DEPTH_BUDGET } from '../../../../primitives/slice-depth.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { BATCH_OP_ENUM_PAYLOADS, BATCH_OP_VARIANTS } from '../../../c4m/batch-op.js';
import { sliceCodec } from '../../../slice-codec.js';
import { fieldIdToKey, writeDValNumber } from '../../c4e/dval.js';
import { OperandExt } from '../../c4j/query-value.js';
import { DictionaryFieldError } from '../../../../../dictionary/dictionary-cache.js';
import { isMigrationFloat } from '../../../../../../builders/admin/schema-migration/model/float.js';
import { isExpression } from '../../../../../../builders/read/expression.js';
import { dictionaryFor, withRepository } from '../field-path.js';
import { refTargets } from '../query-path.js';
import {
  BridgeUnsupportedError,
  type BridgeContext,
  type BridgeDictionary,
  type LowerFn,
  type TypeLowerer,
  checkTerminal,
  isPlainRecord,
  lowerField,
  requirePlainObject,
  structTable,
} from './lower-schema.js';

/** The closed BatchOp discriminator keys (the adapter's own variant table). */
export const BATCH_OP_DISCRIMINATOR_KEYS: ReadonlySet<string> = new Set(
  BATCH_OP_VARIANTS.map(([wire]) => wire),
);

/**
 * Payloads the adapter encodes as a BARE u64 (`cancel_tx`, and the
 * transparent `RequestExecId`/`CursorId` wrappers of `cancel_request` /
 * `cancel_cursor_admin`; `adapters/c4m/batch-op.ts` `BARE_U64_PAYLOADS`).
 */
const BARE_U64_PAYLOADS: ReadonlySet<string> = new Set(['u64', 'RequestExecId', 'CursorId']);

/** Ops whose public discriminator only routes: it is not a payload member. */
const MARKER_ONLY: ReadonlySet<string> = new Set([
  'list_activity', 'list_shape_stats', 'reset_shape_stats', 'read_log', 'read_audit', 'server_metrics',
]);

/** The QueryValue write-operand slots, keyed by BatchOp discriminator.
 * `insert_into` is NOT one anymore: its rows lower to id-keyed msgpack
 * through the dictionary scope (`lowerInsertOp`, FK1-D §4/§8). */
const OPERAND_SLOTS: Readonly<Record<string, readonly string[]>> = Object.freeze({
  update: ['set'],
  set: ['key', 'value'],
});

const BATCH_METADATA_KEYS: ReadonlySet<string> = new Set([
  'return_result', 'after', 'when', 'abort_on_skip',
]);

/** The declared `BatchRequest` members (the adapter's own list). */
const BATCH_REQUEST_FIELDS: ReadonlySet<string> = new Set([
  'id', 'transactional', 'isolation', 'durability', 'index_visibility',
  'visibility_wait', 'queries', 'return_all', 'return_only', 'limits',
  'scopes',
]);

/** The `BatchRequest` members that carry a generated unit enum. */
const BATCH_UNIT_ENUM_FIELDS: Readonly<Record<string, string>> = Object.freeze({
  isolation: 'IsolationLevel',
  durability: 'RequestDurability',
  index_visibility: 'IndexVisibility',
});

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

const DECIMAL_SLOT = /^\d+$/;
const I64_MIN = -0x8000_0000_0000_0000n;
const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** The builder's canonical alias marker (`builders/write/batch.ts`
 * `extractBaseAlias`): a leading `@` is presentation-only and never part of
 * the alias a slot is assigned to. */
export function baseAlias(alias: string): string {
  return alias.startsWith('@') ? alias.slice(1) : alias;
}

/**
 * THE shared alias-to-OpSlot assignment (used by BOTH the request lowering
 * and the reply re-keying, so the two sides cannot drift): the op slots are
 * ZERO-BASED in declaration order PER BODY (field-id-wire §A/§7,
 * `Handle::slot() == 0`, receipts `extract.ts`); a nested body numbers its
 * own ops from 0, child-local. A key that is already a decimal slot keeps
 * its own value; a string alias (leading `@` stripped) takes its 0-based
 * position in the body's `queries` insertion order.
 */
export interface BodySlots {
  readonly aliasToSlot: ReadonlyMap<string, string>;
  readonly slotToAlias: ReadonlyMap<string, string>;
}

export function assignBodySlots(body: unknown): BodySlots {
  const aliasToSlot = new Map<string, string>();
  const slotToAlias = new Map<string, string>();
  const queries = (body as { queries?: unknown } | null)?.queries;
  if (queries === null || typeof queries !== 'object' || Array.isArray(queries)) {
    return { aliasToSlot, slotToAlias };
  }
  const keys = Object.keys(queries as Record<string, unknown>);
  const hasNamed = keys.some((key) => !DECIMAL_SLOT.test(key));
  keys.forEach((key, slot) => {
    if (DECIMAL_SLOT.test(key)) {
      if (hasNamed) {
        shapeError(`the op alias "${key}" is itself a decimal slot number and cannot be mixed with named aliases in one body`);
      }
      return;
    }
    const alias = baseAlias(key);
    if (aliasToSlot.has(alias)) {
      shapeError(`the op alias "${alias}" is given twice (a leading "@" is not part of it): one of the two operations would be lost`);
    }
    aliasToSlot.set(alias, String(slot));
    slotToAlias.set(String(slot), alias);
  });
  return { aliasToSlot, slotToAlias };
}

/** The OpSlot of one alias reference: a decimal slot passes through, a
 * string alias is resolved through the body's assignment (never guessed). */
function slotFor(ctx: BridgeContext, alias: unknown, what: string): string {
  if (typeof alias === 'number' && Number.isSafeInteger(alias) && alias >= 0) return String(alias);
  if (typeof alias === 'string' && DECIMAL_SLOT.test(alias)) return alias;
  const slot = ctx.aliasSlots?.get(baseAlias(String(alias)));
  if (slot === undefined) shapeError(`${what} references the unknown alias "${String(alias)}"`);
  return slot;
}

/**
 * The BatchOp ENUM SITE's own error class: the adapter refuses an untagged
 * or undeclared-variant entry with a `TypeError` (a caller mistake, not a
 * wire decode), and the bridge preserves that class so the numeric dial's
 * failure contract does not change with the lowering.
 */
function variantTypeError(message: string): never {
  throw new TypeError(message);
}

/** The numeric-adapter `TableRef` named form (`{repo, table}`). */
export function lowerTableRef(value: unknown, label: string): { repo: string; table: string } {
  if (typeof value === 'string') return { repo: 'main', table: value };
  if (Array.isArray(value) && value.length === 2
    && typeof value[0] === 'string' && typeof value[1] === 'string') {
    return { repo: value[0], table: value[1] };
  }
  if (isPlainRecord(value) && typeof value['repo'] === 'string' && typeof value['table'] === 'string'
    && Object.keys(value).length === 2) {
    return { repo: value['repo'], table: value['table'] };
  }
  return shapeError(`${label}: a table reference must be a table string, a [repo, table] pair, or {repo, table}`);
}

/**
 * The ONE discriminator rule of `BatchOp::deserialize` (Rust `op_kind!`): a
 * flat map names exactly one variant; `update` together with `set` is
 * `Update` (`set` is then its payload); none or two competing keys stay
 * untagged so the adapter refuses the entry — never a guess.
 */
function resolveBatchVariant(op: Record<string, unknown>): string | undefined {
  if (typeof op['variant'] === 'string') return op['variant'];
  let variant: string | undefined;
  for (const key of Object.keys(op)) {
    if (!BATCH_OP_DISCRIMINATOR_KEYS.has(key)) continue;
    if (variant === undefined) {
      variant = key;
      continue;
    }
    if ((variant === 'update' && key === 'set') || (variant === 'set' && key === 'update')) {
      variant = 'update';
      continue;
    }
    return undefined;
  }
  return variant;
}

/** The payload type of one wire variant, or a typed refusal for id 80. */
function payloadTypeOf(wire: string): string {
  const row = BATCH_OP_VARIANTS.find(([candidate]) => candidate === wire);
  if (row === undefined) variantTypeError(`BatchOp named-form value names the undeclared variant "${wire}"`);
  const payload = row[1];
  if (payload === undefined) {
    throw new BridgeUnsupportedError(
      `BatchOp variant "${wire}" (declaration id ${BATCH_OP_VARIANTS.indexOf(row)}) has no wire-dictionary payload type: its numeric bytes and its server-owned carrier are lanes A1/A3 (see the module header)`,
    );
  }
  return payload;
}

function lowerSchemaMigrationSubmission(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  if (!isPlainRecord(value)) shapeError('SchemaMigrationSubmission requires an object');
  const copy: Record<string, unknown> = { ...value };
  const checksum = copy['checksum'];
  if (Array.isArray(checksum) && checksum.length === 32 && checksum.every((byte) => typeof byte === 'number' && Number.isInteger(byte) && byte >= 0 && byte <= 255)) {
    copy['checksum'] = Uint8Array.from(checksum);
  }
  return lower('SchemaMigrationSubmission', copy, ctx);
}

function normalizePredecessorChecksum(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  if (!isPlainRecord(value)) shapeError('SchemaMigrationPredecessor requires an object');
  const copy: Record<string, unknown> = { ...value };
  const checksum = copy['checksum'];
  if (Array.isArray(checksum) && checksum.length === 32 && checksum.every((byte) => typeof byte === 'number' && Number.isInteger(byte) && byte >= 0 && byte <= 255)) {
    copy['checksum'] = Uint8Array.from(checksum);
  }
  return lower('SchemaMigrationPredecessor', copy, ctx);
}

function lowerSchemaMigrationRequest(
  value: Record<string, unknown>,
  fields: readonly string[],
  ctx: BridgeContext,
  lower: LowerFn,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(value)) {
    if (!fields.includes(key)) shapeError(`SchemaMigrationAdminOp payload has undeclared member "${key}"`);
  }
  for (const key of fields) {
    const raw = value[key];
    if (raw === undefined) shapeError(`SchemaMigrationAdminOp payload requires "${key}"`);
    if (key === 'protocol_version') out[key] = checkTerminal('u16', raw, `SchemaMigrationAdminOp.${key}`);
    else if (key === 'expected_fence_generation') out[key] = checkTerminal('u64', raw, `SchemaMigrationAdminOp.${key}`);
    else if (key === 'target') out[key] = lower('SchemaMigrationTarget', raw, ctx);
    else if (key === 'expected_predecessor') out[key] = normalizePredecessorChecksum(raw, ctx, lower);
    else if (key === 'migration') out[key] = lowerSchemaMigrationSubmission(raw, ctx, lower);
    else if (key === 'migrations') {
      if (!Array.isArray(raw)) shapeError('SchemaMigrationAdminOp migrations must be an array');
      out[key] = raw.map((item) => lowerSchemaMigrationSubmission(item, ctx, lower));
    }
  }
  return out;
}

/** The repository an operation's own table reference addresses, or undefined. */
function repositoryOfOpMembers(value: Record<string, unknown>): string | undefined {
  if ('insert_into' in value) return lowerTableRef(value['insert_into'], 'InsertOp.insert_into').repo;
  if ('update' in value) return lowerTableRef(value['update'], 'UpdateOp.update').repo;
  if ('delete_from' in value) return lowerTableRef(value['delete_from'], 'DeleteOp.delete_from').repo;
  if ('from' in value) return lowerTableRef(value['from'], 'ReadQuery.from').repo;
  if ('set' in value) return lowerTableRef(value['set'], 'SetOp.set').repo;
  if (typeof value['repo'] === 'string') return value['repo'];
  return undefined;
}

/** The key of an upsert looks for a record: `null` for a missing value would find another one. */
function refuseMissing(value: unknown): void {
  if (value === undefined) shapeError('SetOp.key: a required member cannot be undefined');
  if (typeof value !== 'object' || value === null || value instanceof Uint8Array || isExpression(value)) return;
  for (const member of Array.isArray(value) ? value : Object.values(value)) refuseMissing(member);
}

/** Lower one flat BatchOp into the adapter's discriminated object. */
export function lowerBatchOp(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('BatchOp requires a "variant"-discriminated object');
  const wire = resolveBatchVariant(value);
  if (wire === undefined) {
    // None or two competing discriminator keys: left UNTAGGED by the Rust
    // `BatchOp::deserialize` rule, so the adapter's own typed refusal (a
    // `TypeError`) is the numeric dial's failure class — never a guess.
    variantTypeError('BatchOp entry carries no single discriminator key (the BatchOp adapter refuses it)');
  }
  const restoreOperation = ctx.enterOperation?.(wire);
  try {
    return lowerBatchOpPayload(value, ctx, lower, wire);
  } finally {
    restoreOperation?.();
  }
}

function lowerBatchOpPayload(
  value: Record<string, unknown>,
  ctx: BridgeContext,
  lower: LowerFn,
  wire: string,
): Record<string, unknown> {
  const payloadType = payloadTypeOf(wire);
  if (BARE_U64_PAYLOADS.has(payloadType)) {
    const raw = value[wire];
    if (typeof raw !== 'number' && typeof raw !== 'bigint') {
      shapeError(`BatchOp variant "${wire}" requires the bare handle beside the discriminator ("${wire}")`);
    }
    return { variant: wire, [wire]: raw };
  }
  const members: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (key === 'variant') continue;
    // A marker only routes the named BatchOp form: the Rust payload holds its
    // declared request fields and the numeric variant id names the operation.
    if (MARKER_ONLY.has(wire) && key === wire) continue;
    // The discriminator key IS a payload member for most variants
    // (`from`/`insert_into`/`update`/`delete_from`/`set`/`call`/`batch`/
    // `subscribe`/`for_each`), so it is kept and validated by the payload
    // lowering below.
    members[key] = raw;
  }
  if (wire === 'application_schema') {
    const source = isPlainRecord(value['application_schema']) ? value['application_schema'] : value;
    const operation = source['operation'];
    const rawPayload = source['payload'];
    if (typeof operation !== 'string' || !isPlainRecord(rawPayload)) {
      shapeError('application_schema requires an {operation, payload} value');
    }
    const branchCtx = withRepository(ctx, repositoryOfOpMembers(value));
    let payload: Record<string, unknown>;
    if (operation === 'application_schema_status') {
      payload = lower('SchemaMigrationStatusRequest', rawPayload, branchCtx) as Record<string, unknown>;
    } else if (operation === 'application_schema_plan') {
      payload = lowerSchemaMigrationRequest(rawPayload, ['protocol_version', 'target', 'expected_predecessor', 'migrations'], branchCtx, lower);
    } else if (operation === 'apply_application_schema_migration') {
      payload = lowerSchemaMigrationRequest(rawPayload, ['protocol_version', 'target', 'expected_predecessor', 'expected_fence_generation', 'migration'], branchCtx, lower);
    } else {
      shapeError(`SchemaMigrationAdminOp has undeclared operation "${operation}"`);
    }
    return { variant: wire, [wire]: { variant: operation, ...payload } };
  }
  if (wire === 'set') refuseMissing(members['key']);
  const operandSlot = OPERAND_SLOTS[wire] !== undefined;
  const opCtx = withRepository(ctx, repositoryOfOpMembers(value));
  const lowered = lower(payloadType, members, operandSlot ? { ...opCtx, operandSlot: true } : opCtx);
  if (BATCH_OP_ENUM_PAYLOADS.has(payloadType)) {
    // An enum payload remains nested under the BatchOp discriminator.
    return { variant: wire, [wire]: lowered };
  }
  return { variant: wire, ...(lowered as Record<string, unknown>) };
}

/** Normalize a builder `DeliverMode` into the adapter's newtype form. */
function lowerDeliverMode(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  if (value === 'records' || value === 'keys') return value;
  if (!isPlainRecord(value)) shapeError('SubscribeOp deliver must be "records"/"keys" or a {batch}/{call} object');
  const hasBatch = Object.hasOwn(value, 'batch');
  const hasCall = Object.hasOwn(value, 'call');
  if (hasBatch === hasCall) shapeError('SubscribeOp deliver must carry exactly one of "batch" or "call"');
  const extra = Object.keys(value).find((key) => key !== 'batch' && key !== 'call');
  if (extra !== undefined) shapeError(`SubscribeOp deliver has undeclared member "${extra}"`);
  if (hasBatch) {
    const inner = value['batch'];
    if (!isPlainRecord(inner) || !('batch' in inner)) {
      shapeError('SubscribeOp deliver batch must be the {batch, bind} sub-batch object');
    }
    return { variant: 'batch', 0: lower('SubBatchOp', inner, ctx) };
  }
  return { variant: 'call', 0: lower('CallOp', value['call'], ctx) };
}

/** `SubscribeOp`: sources, the op-level deliver mode and the optional members. */
function lowerSubscribeOp(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('SubscribeOp requires an object');
  const out: Record<string, unknown> = { subscribe: [] };
  for (const [key, raw] of Object.entries(value)) {
    if (key === 'subscribe') {
      if (!Array.isArray(raw)) shapeError('SubscribeOp subscribe must be an array of sources');
      out['subscribe'] = raw.map((source) => lower('SubscriptionSource', source, ctx));
      continue;
    }
    if (key === 'deliver') {
      if (raw !== undefined) out['deliver'] = lowerDeliverMode(raw, ctx, lower);
      continue;
    }
    if (key === 'initial' || key === 'incarnations') {
      if (raw !== undefined) out[key] = checkTerminal('bool', raw, 'SubscribeOp.initial');
      continue;
    }
    if (key === 'from_version') {
      if (raw !== undefined && raw !== null) {
        out[key] = checkTerminal('u64', raw, 'SubscribeOp.from_version');
      }
      continue;
    }
    shapeError(`SubscribeOp has undeclared member "${key}"`);
  }
  return out;
}

/** `SubBatchOp`: the nested batch plus its `FilterValue` bind map. */
function lowerSubBatchOp(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('SubBatchOp requires an object');
  if (!('batch' in value)) shapeError('SubBatchOp requires the nested "batch"');
  const bind = value['bind'];
  // §B.6: a nested body INHERITS the outermost scope table — the child
  // lowering auto-attaches nothing; the parent request carries the table.
  const childCtx: BridgeContext = { ...ctx, nestedBatch: true, bindingSlots: new Map() };
  let loweredBind: Record<string, unknown> | undefined;
  if (bind !== undefined && bind !== null) {
    if (!isPlainRecord(bind)) shapeError('SubBatchOp bind must be an object of FilterValue');
    // BindingSlots are zero-based per sub-batch (BindingSlot u64): the bind
    // declaration order IS the slot order. The bind VALUES evaluate in the
    // PARENT scope (field-id-wire.md §7); the nested body resolves its
    // `$param` through the child scope this loop declares.
    const slots = childCtx.bindingSlots as Map<string, string>;
    loweredBind = {};
    Object.keys(bind).forEach((name, slot) => {
      if (DECIMAL_SLOT.test(name)) {
        shapeError(`SubBatchOp bind alias "${name}" is itself a decimal slot number and cannot name a binding`);
      }
      if (slots.has(baseAlias(name))) {
        shapeError(`SubBatchOp bind alias "${baseAlias(name)}" is given twice (a leading "@" is not part of it)`);
      }
      slots.set(baseAlias(name), String(slot));
      loweredBind![String(slot)] = lower('FilterValue', bind[name], ctx);
    });
  }
  const out: Record<string, unknown> = { batch: lower('BatchRequest', value['batch'], childCtx) };
  if (loweredBind !== undefined) out['bind'] = loweredBind;
  for (const key of Object.keys(value)) {
    if (key !== 'batch' && key !== 'bind') shapeError(`SubBatchOp has undeclared member "${key}"`);
  }
  return out;
}

/** `ForEachOp`: the builder's `for_each` becomes the adapter's `batch`. */
function lowerForEachOp(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('ForEachOp requires an object');
  if ('batch' in value) {
    shapeError('ForEachOp takes the builder shape {over, bind_row, for_each}: the adapter key "batch" is not a public field');
  }
  for (const key of Object.keys(value)) {
    if (key !== 'over' && key !== 'bind_row' && key !== 'for_each') {
      shapeError(`ForEachOp has undeclared member "${key}"`);
    }
  }
  if (!('over' in value) || !('bind_row' in value) || !('for_each' in value)) {
    shapeError('ForEachOp requires "over", "bind_row" and "for_each"');
  }
  const bindRow = value['bind_row'];
  if (typeof bindRow !== 'string') shapeError('ForEachOp bind_row must be a string');
  if (DECIMAL_SLOT.test(bindRow)) {
    shapeError(`ForEachOp bind_row "${bindRow}" is itself a decimal slot number and cannot name a binding`);
  }
  // The for-each ALLOCATES the loop element binding as slot 0 of its own
  // child scope (field-id-wire.md §7); `over` evaluates in the PARENT scope.
  // §B.6: the nested body inherits the outermost scope table.
  const childCtx: BridgeContext = { ...ctx, nestedBatch: true, bindingSlots: new Map([[baseAlias(bindRow), '0']]) };
  return {
    over: lower('FilterValue', value['over'], ctx),
    bind_row: 0,
    batch: lower('BatchRequest', value['for_each'], childCtx),
  };
}

/** `BatchRequest`: every declared member by its adapter type. */
function lowerBatchRequest(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('BatchRequest requires an object');
  for (const key of Object.keys(value)) {
    // `name` is a local debug label (`Batch.name`), retired on the wire.
    if (key !== 'name' && !BATCH_REQUEST_FIELDS.has(key)) shapeError(`BatchRequest has undeclared member "${key}"`);
  }
  if (value['id'] === undefined) shapeError('BatchRequest requires "id"');
  if (!isPlainRecord(value['queries'])) shapeError('BatchRequest requires a "queries" map');
  // String aliases are lowered to numeric OpSlots (field-id-wire.md §7): the
  // wire frames carry only slots, the public labels stay client-side. The
  // slots are zero-based per body; an already-lowered (numeric-keyed) body
  // re-lowers to itself (idempotent, no re-assignment).
  const assigned = assignBodySlots(value);
  const batchCtx: BridgeContext = assigned.aliasToSlot.size > 0
    ? { ...ctx, aliasSlots: assigned.aliasToSlot, refs: refTargets(value['queries']) }
    : ctx;
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (raw === undefined) continue;
    if (key === 'queries') {
      const queries: Record<string, unknown> = {};
      for (const [alias, entry] of Object.entries(raw as Record<string, unknown>)) {
        queries[slotFor(batchCtx, alias, 'BatchRequest.queries')] = lower('QueryEntry', entry, batchCtx);
      }
      out['queries'] = queries;
      continue;
    }
    if (key === 'id') {
      // §7: the wire id is unsigned; any other correlation value stays local.
      const unsigned = (typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0)
        || (typeof raw === 'bigint' && raw >= 0n && raw <= 0xffff_ffff_ffff_ffffn);
      // Not a QueryValue: above i64 that would be a text, which the server refuses.
      out['id'] = unsigned ? raw : 0;
      continue;
    }
    if (key === 'visibility_wait') {
      out['visibility_wait'] = raw === null ? null : lower('VisibilityWait', raw, ctx);
      continue;
    }
    if (key === 'limits') {
      out['limits'] = raw === null ? null : lower('BatchLimits', raw, ctx);
      continue;
    }
    const unitEnum = BATCH_UNIT_ENUM_FIELDS[key];
    if (unitEnum !== undefined) {
      out[key] = raw === null ? null : lower(unitEnum, raw, ctx);
      continue;
    }
    if (key === 'scopes') {
      // Member 13: the repo scope table, `[repo, Inc]` pairs with a strict
      // 16-byte BIN incarnation (`batch_request.rs` ScopeWire).
      if (raw === undefined || raw === null) continue;
      if (!Array.isArray(raw)) shapeError('BatchRequest scopes must be an array of [repo, Inc] pairs');
      const lowered: [string, Uint8Array][] = [];
      const seen: Set<string> = new Set();
      for (const entry of raw) {
        if (!Array.isArray(entry) || entry.length !== 2 || typeof entry[0] !== 'string'
          || !(entry[1] instanceof Uint8Array) || entry[1].length !== 16) {
          shapeError('BatchRequest scope entry must be [repo: string, Inc: 16-byte Uint8Array]');
        }
        if (seen.has(entry[0])) shapeError(`BatchRequest scopes has duplicate repo "${entry[0]}"`);
        seen.add(entry[0]);
        lowered.push([entry[0], entry[1]]);
      }
      out['scopes'] = lowered;
      continue;
    }
    if (key === 'return_only') {
      if (raw === null || raw === undefined) continue;
      if (!Array.isArray(raw)) shapeError('BatchRequest return_only requires an array of aliases');
      out['return_only'] = raw.map((alias) => slotFor(batchCtx, alias, 'BatchRequest.return_only'));
      continue;
    }
    if (key === 'transactional' || key === 'return_all') {
      out[key] = checkTerminal('bool', raw, `BatchRequest.${key}`);
    }
  }
  // FK1-D §B.6 (task #2333): attach the scope table AUTOMATICALLY from the
  // dictionary scope(s) when the caller did not supply one — always the
  // exact server-issued `[repo, Inc]`, never a placeholder. An explicit
  // override stays available (the branch above). §A member 13: the table
  // attaches at the OUTERMOST batch only — a nested body inherits and emits
  // nothing — and a multi-repo context contributes ALL its pairs in scope
  // order (the Rust encoder serializes the Vec in client order).
  if (out['scopes'] === undefined && !ctx.nestedBatch && ctx.dictionary !== undefined) {
    if (ctx.dictionaries !== undefined && ctx.dictionaries.size > 0) {
      out['scopes'] = [...ctx.dictionaries].map(([repo, scope]) => [repo, scope.incarnation()]);
    } else {
      out['scopes'] = [[ctx.dictionary.repo(), ctx.dictionary.incarnation()]];
    }
  }
  return out;
}

/**
 * `QueryEntry`: the entry metadata stays at the entry level and the op moves
 * under `op` in the adapter's discriminated form. An entry that already
 * carries the `{op, …}` shape is lowered idempotently.
 */
function lowerQueryEntry(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('QueryEntry requires an object');
  const alreadyWrapped = isPlainRecord(value['op'])
    && !Object.keys(value).some((key) => BATCH_OP_DISCRIMINATOR_KEYS.has(key));
  if (alreadyWrapped) {
    // The only form the public builder never emits: an entry already in the
    // adapter's `{op, …}` shape. Returning it unchanged makes the whole
    // lowering idempotent, so a re-send of a lowered request is a no-op
    // instead of a second, possibly different, interpretation.
    return { ...value };
  }
  const opMembers: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (BATCH_METADATA_KEYS.has(key)) continue;
    opMembers[key] = raw;
  }
  const entryCtx = withRepository(ctx, repositoryOfOpMembers(opMembers));
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (!BATCH_METADATA_KEYS.has(key)) continue;
    if (raw === undefined) continue;
    if (key === 'after' && Array.isArray(raw)) {
      out[key] = raw.map((alias) => slotFor(entryCtx, alias, 'QueryEntry.after'));
      continue;
    }
    out[key] = key === 'when'
      ? (raw === null ? null : lower('Filter', raw, entryCtx))
      : raw;
  }
  return { ...out, op: lower('BatchOp', opMembers, ctx) };
}

/**
 * `SubscriptionSource` is ADAPTER-OWNED (a CUSTOM serde impl — source.rs
 * 74-120), so it must NOT lower through `SLICE_STRUCTS`. Its named form is
 * the C4m adapter's (`c4m/subscribe/subscription-source.ts`): the member
 * order `0=table, 2=events, 4=filter`, with the optional filter emitted ONLY
 * when present (the None hole is never a member).
 */
function lowerSubscriptionSource(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('SubscriptionSource requires an object');
  for (const key of Object.keys(value)) {
    if (key !== 'table' && key !== 'events' && key !== 'filter') {
      shapeError(`SubscriptionSource has undeclared member "${key}"`);
    }
  }
  if (value['table'] === undefined) shapeError('SubscriptionSource requires "table"');
  if (value['events'] === undefined) shapeError('SubscriptionSource requires "events"');
  const table = lowerTableRef(value['table'], 'SubscriptionSource.table');
  const sourceCtx = withRepository(ctx, table.repo);
  const out: Record<string, unknown> = {
    table,
    events: lower('EventMask', value['events'], sourceCtx),
  };
  if (value['filter'] !== null && value['filter'] !== undefined) {
    out['filter'] = lower('Filter', value['filter'], sourceCtx);
  }
  return out;
}

function refuseUndeclared(): never {
  shapeError('InsertOp values requires a dictionary scope: field names are lowered to FieldIds, never a placeholder');
}

/**
 * Stands where no dictionary was given. A client asks for one only for a request
 * that can be lowered, so a record that is refused before its first name has to
 * say why it is refused, not that a dictionary is missing.
 */
const NO_DICTIONARY: BridgeDictionary = {
  repo: refuseUndeclared,
  incarnation: refuseUndeclared,
  field: refuseUndeclared,
  touch: refuseUndeclared,
};

/**
 * `InsertOp` (FK1-D §8, task #2333): the builder's `values` row maps lower
 * to id-keyed msgpack rows — the wire member `records_idmsgpack`
 * (`Vec<ByteBuf>`, member id 2), one BIN per row. Every map key becomes the
 * canonical `K(F)` field-key BIN (smallest 1/2/4/8-byte little-endian form
 * of the FieldId) through the dictionary scope; values are literal `DVal`
 * scalars/arrays/maps, and executable `$`-operands ride the operand
 * extension (ext type 1 over the numeric `FilterValue` frame), exactly as
 * the shared Rust encoder/vectors pin. Legacy `FieldMap`/interner-ops
 * bootstrap paths are replaced: a lowering miss touches via op 61 through
 * the scope ONCE, retries ONCE, then fails closed with a
 * `DictionaryFieldError` naming the spelling — zero data frames on failure.
 */
function lowerInsertOp(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  const table = structTable('InsertOp');
  if (table === undefined) throw new BridgeUnsupportedError('InsertOp has no generated struct table');
  if (!isPlainRecord(value)) shapeError('InsertOp requires an object');
  // §B.6: the row spellings lower through the scope of the repo the op's
  // OWN table reference addresses (`[repo, table]` pair, bare = "main") —
  // the per-repo map of a multi-repo batch first, then the single scope
  // when it matches; failing that, the existing fail-closed refusal.
  const target = 'insert_into' in value
    ? lowerTableRef(value['insert_into'], 'InsertOp.insert_into').repo
    : 'main';
  const rowCtx = withRepository(ctx, target);
  const rowDictionary = dictionaryFor(rowCtx, target);
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (raw === undefined) continue;
    if (key === 'insert_into') {
      out['insert_into'] = lowerTableRef(raw, 'InsertOp.insert_into');
      continue;
    }
    if (key === 'values') {
      if (!Array.isArray(raw)) shapeError('InsertOp values requires an array of rows');
      // Of a record a field may be missing, not the record.
      if (raw.includes(undefined)) shapeError('InsertOp.values: a required member cannot be undefined');
      const dictionary = rowDictionary ?? NO_DICTIONARY;
      out['records_idmsgpack'] = raw.map((row) => lowerInsertRowWithTouch(row, dictionary, lower, rowCtx));
      if (rowDictionary === undefined) refuseUndeclared();
      continue;
    }
    const field = table.fields.find((candidate) => candidate.wire === key);
    if (field === undefined) shapeError(`InsertOp has undeclared member "${key}"`);
    if (key === 'on_conflict' && raw !== null) {
      out[key] = lowerInsertConflict(raw, rowDictionary, lower, rowCtx);
      continue;
    }
    if (raw === null && field.option) {
      out[key] = null;
      continue;
    }
    out[key] = lowerField(field, raw, rowCtx, lower, 'InsertOp');
  }
  return out;
}

// ── id-keyed insert-row encoding (the Rust DValRef contract) ────────────────

/** The six keys that make a map an EXECUTABLE operand (`operand.rs`). */
const ROW_EXECUTABLE_KEYS: readonly string[] = ['$fn', '$param', '$query', '$cond', '$expr', '$event'];
/** The seven reserved keys (`operand.rs` `RESERVED_KEYS`). */
const ROW_RESERVED_KEYS: readonly string[] = ['$ref', ...ROW_EXECUTABLE_KEYS];

/** True when a map inside a row is an executable operand (the `$ref`-only
 * map stays data — `executable_map` decides, mirror of lower-value.ts). */
function isRowOperandMap(record: Record<string, unknown>): boolean {
  const keys = Object.keys(record);
  const reserved = keys.filter((key) => ROW_RESERVED_KEYS.includes(key));
  const executable = keys.filter((key) => ROW_EXECUTABLE_KEYS.includes(key));
  return reserved.length > 0 && !(keys.includes('$ref') && executable.length === 0);
}

/** Encode one operand map as the ext-type-1 payload (numeric FilterValue). */
function rowOperandExt(record: Record<string, unknown>, lower: LowerFn, ctx: BridgeContext): OperandExt {
  const executable = Object.keys(record).filter((key) => ROW_EXECUTABLE_KEYS.includes(key));
  if (executable.length !== 1) {
    shapeError(`a reserved operand map must carry exactly one of ${ROW_EXECUTABLE_KEYS.join(', ')} (got ${executable.length})`);
  }
  const operand = lower('FilterValue', record, ctx);
  const frameWriter = new WireWriter();
  sliceCodec().write(frameWriter, 'FilterValue', operand, REQUEST_DEPTH_BUDGET);
  return new OperandExt(frameWriter.finish());
}

/** Write one literal `DVal` value; data map keys are lowered to `K(F)` BINs,
 * an executable operand map becomes the ext-type-1 extension. Every other
 * object is data, `{ f64: 1 }` included, as in `update` and `upsert`. */
function writeRowValue(writer: WireWriter, value: unknown, dictionary: BridgeDictionary, lower: LowerFn, ctx: BridgeContext): void {
  if (value === null || value === undefined) {
    writer.writeNil();
    return;
  }
  if (typeof value === 'boolean') {
    writer.writeBool(value);
    return;
  }
  if (typeof value === 'number' || typeof value === 'bigint') {
    // `writeDValNumber` would round an unsafe number into an integer.
    if (typeof value === 'number' ? !Number.isFinite(value) || (Number.isInteger(value) && !Number.isSafeInteger(value))
      : value < I64_MIN || value > U64_MAX) {
      shapeError(`${String(value)} has no exact wire form: pass an integer beyond the safe range as bigint`);
    }
    writeDValNumber(writer, value);
    return;
  }
  if (value instanceof Uint8Array) {
    writer.writeBin(value);
    return;
  }
  if (isMigrationFloat(value)) {
    writer.writeF64(value.value);
    return;
  }
  if (typeof value === 'string') {
    writer.writeStr(value);
    return;
  }
  if (Array.isArray(value)) {
    writer.writeArrayHeader(value.length);
    for (const item of value) writeRowValue(writer, item, dictionary, lower, ctx);
    return;
  }
  requirePlainObject(value, 'a value');
  const record = value as Record<string, unknown>;
  if (isRowOperandMap(record)) {
    writer.writeExt(1, rowOperandExt(record, lower, ctx).data);
    return;
  }
  // A data map: lower every key through the dictionary; an unresolved
  // spelling fails closed BEFORE any byte is written.
  const entries: [bigint, unknown][] = [];
  for (const [key, child] of Object.entries(record)) {
    const id = dictionary.field(key);
    if (id === undefined) {
      throw new DictionaryFieldError(key);
    }
    entries.push([id, child === undefined ? null : child]);
  }
  writer.writeMapHeader(entries.length);
  for (const [id, child] of entries) {
    writer.writeBin(fieldIdToKey(id));
    writeRowValue(writer, child, dictionary, lower, ctx);
  }
}

/** Encode one row into its id-keyed msgpack BIN (`records_idmsgpack` item). */
function encodeInsertRow(row: unknown, dictionary: BridgeDictionary, lower: LowerFn, ctx: BridgeContext): Uint8Array {
  const writer = new WireWriter();
  writeRowValue(writer, row, dictionary, lower, ctx);
  return writer.finish();
}

/** Collect the data-map key spellings of one row (skipping operand subtrees,
 * whose names are function/parameter names, not dictionary spellings). */
function collectRowSpellings(value: unknown, out: string[]): void {
  if (value === null || typeof value !== 'object' || value instanceof Uint8Array || isMigrationFloat(value)) {
    return;
  }
  if (Array.isArray(value)) {
    for (const item of value) collectRowSpellings(item, out);
    return;
  }
  requirePlainObject(value, 'a value');
  const record = value as Record<string, unknown>;
  if (isRowOperandMap(record)) return;
  for (const [key, child] of Object.entries(record)) {
    if (!ROW_RESERVED_KEYS.includes(key)) out.push(key);
    collectRowSpellings(child, out);
  }
}

/**
 * Lower one row with the FK1-D §2 fail-closed rule: encode; on a
 * `DictionaryFieldError` collect the row's missing spellings, apply ONE
 * op-61 touch through the scope, retry the encoding ONCE; a second miss (or
 * a touch-less scope) raises `DictionaryFieldError` naming the spelling.
 */
function lowerInsertRowWithTouch(row: unknown, dictionary: BridgeDictionary, lower: LowerFn, ctx: BridgeContext): Uint8Array {
  try {
    return encodeInsertRow(row, dictionary, lower, ctx);
  } catch (error) {
    if (!(error instanceof DictionaryFieldError)) throw error;
    const spellings: string[] = [];
    collectRowSpellings(row, spellings);
    const seen = new Set<string>();
    const candidates = spellings.filter((name) => {
      if (seen.has(name)) return false;
      seen.add(name);
      return dictionary.field(name) === undefined;
    });
    if (!candidates.includes(error.field) && dictionary.field(error.field) === undefined) {
      candidates.push(error.field);
    }
    dictionary.touch(candidates);
    // Exactly one retry; a second miss fails closed.
    return encodeInsertRow(row, dictionary, lower, ctx);
  }
}

/**
 * `CreateIndexOp` (numeric wire: `fields` / `include` are `Vec<IdPath>` —
 * arrays of numeric FieldIds, `create_index_op_tests.rs`): the builder's
 * field-name paths lower through the dictionary scope under the SAME
 * fail-closed contract as the INSERT rows (FK1-D §2): encode; on a
 * `DictionaryFieldError` apply ONE op-61 touch of the path's missing
 * spellings through the scope, retry ONCE; a second miss fails closed
 * naming the spelling.
 */
function lowerFieldIdPath(path: unknown, dictionary: BridgeDictionary, what: string): bigint[] {
  if (!Array.isArray(path) || path.length === 0 || path.some((name) => typeof name !== 'string')) {
    shapeError(`${what}: a field path must be a nonempty array of field-name strings`);
  }
  const names = path as string[];
  const lowerOnce = (): bigint[] => names.map((name) => {
    const id = dictionary.field(name);
    if (id === undefined) throw new DictionaryFieldError(name);
    return id;
  });
  try {
    return lowerOnce();
  } catch (error) {
    if (!(error instanceof DictionaryFieldError)) throw error;
    const missing = names.filter((name) => dictionary.field(name) === undefined);
    dictionary.touch(missing);
    return lowerOnce();
  }
}

/** `CreateIndexOp`: names through the dictionary scope, every other member
 * by its declared table type. The generated table declares `table` and
 * `repo` as STRING members (no TableRef), so the path spellings lower
 * through the scope of `repo` (absent = the `main` default, §B.6). */
function lowerCreateIndexOp(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  const table = structTable('CreateIndexOp');
  if (table === undefined) throw new BridgeUnsupportedError('CreateIndexOp has no generated struct table');
  if (!isPlainRecord(value)) shapeError('CreateIndexOp requires an object');
  const indexRepo = typeof value['repo'] === 'string' ? value['repo'] : 'main';
  const opCtx = withRepository(ctx, indexRepo);
  const dictionary = dictionaryFor(opCtx, indexRepo);
  if (dictionary === undefined) {
    shapeError('CreateIndexOp requires a dictionary scope: field paths are lowered to numeric FieldIds, never a placeholder');
  }
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (raw === undefined) continue;
    if (key === 'fields' || key === 'include') {
      if (!Array.isArray(raw)) shapeError(`CreateIndexOp ${key} requires an array of field paths`);
      out[key] = raw.map((path) => lowerFieldIdPath(path, dictionary as BridgeDictionary, `CreateIndexOp.${key}`));
      continue;
    }
    const field = table.fields.find((candidate) => candidate.wire === key);
    if (field === undefined) shapeError(`CreateIndexOp has undeclared member "${key}"`);
    if (raw === null && field.option) {
      out[key] = null;
      continue;
    }
    out[key] = lowerField(field, raw, opCtx, lower, 'CreateIndexOp');
  }
  return out;
}

/** `InsertConflict`: each target field name is a one-segment `IdPath`. */
function lowerInsertConflict(
  value: unknown,
  dictionary: BridgeDictionary | undefined,
  lower: LowerFn,
  ctx: BridgeContext,
): unknown {
  if (!isPlainRecord(value) || !Array.isArray(value['target'])) {
    shapeError('InsertOp.on_conflict requires {target, action}');
  }
  const target = (value['target'] as unknown[]).map((entry) => {
    // Already lowered: a re-lowering keeps the ids.
    if (Array.isArray(entry)) return entry;
    if (dictionary === undefined) {
      shapeError('InsertOp.on_conflict requires a dictionary scope: field names are lowered to FieldIds');
    }
    return lowerFieldIdPath([entry], dictionary as BridgeDictionary, 'InsertOp.on_conflict.target');
  });
  return lower('InsertConflict', { ...value, target }, ctx);
}

/** The numeric dial's handler map for the batch graph. */
export const BATCH_HANDLERS: Readonly<Record<string, TypeLowerer>> = Object.freeze({
  BatchRequest: (value, ctx, lower) => lowerBatchRequest(value, ctx, lower),
  QueryEntry: (value, ctx, lower) => lowerQueryEntry(value, ctx, lower),
  BatchOp: (value, ctx, lower) => lowerBatchOp(value, ctx, lower),
  SubBatchOp: (value, ctx, lower) => lowerSubBatchOp(value, ctx, lower),
  ForEachOp: (value, ctx, lower) => lowerForEachOp(value, ctx, lower),
  SubscribeOp: (value, ctx, lower) => lowerSubscribeOp(value, ctx, lower),
  DeliverMode: (value, ctx, lower) => lowerDeliverMode(value, ctx, lower),
  SubscriptionSource: (value, ctx, lower) => lowerSubscriptionSource(value, ctx, lower),
  InsertOp: (value, ctx, lower) => lowerInsertOp(value, ctx, lower),
  CreateIndexOp: (value, ctx, lower) => lowerCreateIndexOp(value, ctx, lower),
  TableRef: (value) => lowerTableRef(value, 'TableRef'),
});
