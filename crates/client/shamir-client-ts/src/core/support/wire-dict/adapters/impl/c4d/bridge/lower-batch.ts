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
 * The 93 discriminator keys come from the adapter's own closed variant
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
 * `list_activity` is different: its marker is routing data only and is
 * removed before lowering the Rust `ListActivityReq` payload.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { BATCH_OP_ENUM_PAYLOADS, BATCH_OP_VARIANTS } from '../../../c4m/batch-op.js';
import {
  BridgeUnsupportedError,
  type BridgeContext,
  type LowerFn,
  type TypeLowerer,
  checkTerminal,
  isPlainRecord,
  lowerField,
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

/** The QueryValue write-operand slots, keyed by BatchOp discriminator. */
const OPERAND_SLOTS: Readonly<Record<string, readonly string[]>> = Object.freeze({
  insert_into: ['values'],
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
  keys.forEach((key, slot) => {
    if (DECIMAL_SLOT.test(key)) return;
    const alias = baseAlias(key);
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
    // `list_activity` is a custom marker used to route the named BatchOp
    // form. Rust's ListActivityReq payload contains only its declared
    // request fields; the numeric enum variant id carries the operation.
    if (wire === 'list_activity' && key === wire) continue;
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
    let payload: Record<string, unknown>;
    if (operation === 'application_schema_status') {
      payload = lower('SchemaMigrationStatusRequest', rawPayload, ctx) as Record<string, unknown>;
    } else if (operation === 'application_schema_plan') {
      payload = lowerSchemaMigrationRequest(rawPayload, ['protocol_version', 'target', 'expected_predecessor', 'migrations'], ctx, lower);
    } else if (operation === 'apply_application_schema_migration') {
      payload = lowerSchemaMigrationRequest(rawPayload, ['protocol_version', 'target', 'expected_predecessor', 'expected_fence_generation', 'migration'], ctx, lower);
    } else {
      shapeError(`SchemaMigrationAdminOp has undeclared operation "${operation}"`);
    }
    return { variant: wire, [wire]: { variant: operation, ...payload } };
  }
  const operandSlot = OPERAND_SLOTS[wire] !== undefined;
  const lowered = lower(payloadType, members, operandSlot ? { operandSlot: true } : ctx);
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
  if (hasBatch) {
    const inner = value['batch'];
    if (!isPlainRecord(inner) || !('batch' in inner)) {
      shapeError('SubscribeOp deliver batch must be the {batch, bind} sub-batch object');
    }
    return { variant: 'batch', 0: lower('SubBatchOp', inner, ctx) };
  }
  return { variant: 'call', 0: lower('CallOp', value['call'], ctx) };
}

/** `SubscribeOp`: sources, the op-level deliver mode, initial, from_version. */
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
    if (key === 'initial') {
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
  const out: Record<string, unknown> = { batch: lower('BatchRequest', value['batch'], ctx) };
  const bind = value['bind'];
  const bindCtx: BridgeContext = { ...ctx, bindingSlots: new Map() };
  if (bind !== undefined && bind !== null) {
    if (!isPlainRecord(bind)) shapeError('SubBatchOp bind must be an object of FilterValue');
    // BindingSlots are zero-based per sub-batch (BindingSlot u64): the bind
    // declaration order IS the slot order; the nested body's `$param`
    // resolves through the same map.
    const slots = bindCtx.bindingSlots as Map<string, string>;
    const lowered: Record<string, unknown> = {};
    Object.keys(bind).forEach((name, slot) => {
      slots.set(baseAlias(name), String(slot));
      lowered[String(slot)] = lower('FilterValue', bind[name], bindCtx);
    });
    out['bind'] = lowered;
  }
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
  const slot = DECIMAL_SLOT.test(bindRow) ? bindRow : ctx.bindingSlots?.get(baseAlias(bindRow));
  if (slot === undefined) shapeError(`ForEachOp bind_row "${bindRow}" has no assigned binding slot`);
  return {
    over: lower('FilterValue', value['over'], ctx),
    bind_row: Number(slot),
    batch: lower('BatchRequest', value['for_each'], { ...ctx, bindingSlots: new Map([[baseAlias(bindRow), slot]]) }),
  };
}

/** `BatchRequest`: every declared member by its adapter type. */
function lowerBatchRequest(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('BatchRequest requires an object');
  for (const key of Object.keys(value)) {
    if (!BATCH_REQUEST_FIELDS.has(key)) shapeError(`BatchRequest has undeclared member "${key}"`);
  }
  if (value['id'] === undefined) shapeError('BatchRequest requires "id"');
  if (!isPlainRecord(value['queries'])) shapeError('BatchRequest requires a "queries" map');
  // String aliases are lowered to numeric OpSlots (field-id-wire.md §7): the
  // wire frames carry only slots, the public labels stay client-side. An
  // already-lowered (numeric-keyed) tree is idempotent: no re-assignment.
  // String aliases are lowered to numeric OpSlots (field-id-wire.md §7): the
  // wire frames carry only slots, the public labels stay client-side. The
  // slots are zero-based per body; an already-lowered (numeric-keyed) body
  // re-lowers to itself (idempotent, no re-assignment).
  const assigned = assignBodySlots(value);
  const batchCtx: BridgeContext = assigned.aliasToSlot.size > 0
    ? { ...ctx, aliasSlots: assigned.aliasToSlot }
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
      out['id'] = lower('QueryValue', raw, {});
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
      // 16-byte BIN incarnation (`batch_request.rs` ScopeWire). An empty or
      // absent table is the placeholder until the dictionary-at-authorization
      // lane lands.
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
  const out: Record<string, unknown> = {};
  const opMembers: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (BATCH_METADATA_KEYS.has(key)) {
      if (raw === undefined) continue;
      if (key === 'after' && Array.isArray(raw)) {
        out[key] = raw.map((alias) => slotFor(ctx, alias, 'QueryEntry.after'));
        continue;
      }
      out[key] = key === 'when'
        ? (raw === null ? null : lower('Filter', raw, ctx))
        : raw;
      continue;
    }
    opMembers[key] = raw;
  }
  return { ...out, op: lower('BatchOp', opMembers, ctx) };
}

/** `SubscriptionSource`: the table ref, the optional filter, the event mask. */
function lowerSubscriptionSource(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  const table = structTable('SubscriptionSource');
  if (table === undefined) shapeError('SubscriptionSource has no generated struct table');
  if (!isPlainRecord(value)) shapeError('SubscriptionSource requires an object');
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (raw === undefined) continue;
    if (key === 'table') {
      out['table'] = lowerTableRef(raw, 'SubscriptionSource.table');
      continue;
    }
    const field = table.fields.find((candidate) => candidate.wire === key);
    if (field === undefined) shapeError(`SubscriptionSource has undeclared member "${key}"`);
    if (raw === null && field.option) {
      out[key] = null;
      continue;
    }
    out[key] = lowerField(field, raw, ctx, lower, 'SubscriptionSource');
  }
  return out;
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
  TableRef: (value) => lowerTableRef(value, 'TableRef'),
});
