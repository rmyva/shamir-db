/**
 * THE numeric dial bridge: the single typed lowering of the public builder
 * values into the wire dictionary's numeric forms, and the single strict
 * projection of decoded replies back into the public shapes (task #2210,
 * lane A2; cutover plan `docs/dev-artifacts/reports/2026-12-14-numeric-only-plan.md`
 * §2).
 *
 * ## The one internal API (lane B2 binds this)
 *
 * - `lowerDbRequest<T extends object>(req: T): T` — takes a whole
 *   `DbRequest` in the public builder's serde form (`{op:"execute",
 *   query_version, db, batch}`, or any of the other 22 roots) and returns
 *   the SAME shape with every payload lowered for the numeric adapters. It
 *   never mutates its argument, is idempotent (an already-lowered request
 *   lowers again to itself), and throws instead of guessing.
 * - `decodeDbReply(bytes, expectations?)` — classifies the body, decodes it
 *   with the DB root grammar (a legal bare-unsigned unit reply such as
 *   `Pong` decodes; a NAMED body is refused fail-closed), projects it to the
 *   public named shape and, when the request carried subscription
 *   expectations, checks every designated grant slot before projection.
 * - `takeCheckedGrants(response)` — the checked grants of that reply, keyed
 *   by the designated alias (out of band, never through the projection).
 * - `deriveGrantExpectations(batch)` — the immutable per-request grant
 *   expectation, derived BEFORE the send; successful subscribe grants may
 *   include optional repository `lineageId` and exact `historyEpoch`.
 *
 * Consumers (the Rust-, TS- and napi-facing B2 work) keep names: a row is
 * `{field: value}`, a grant is the typed numeric grant
 * (`{subscriptionGrant: true, sourcesCount, sub?, error?, lineageId?,
 * historyEpoch?}` or `{unsubscribeGrant: true, subId}`); grant identity keeps
 * its exact u64 epoch.
 *
 * ## Why the lowering is type-driven
 *
 * Every payload type is resolved from the generated wire-dictionary tables
 * (`lower-schema.ts`), so the 23 request roots, the 94 batch ops, the 27
 * filter variants and the 127 slice structs share ONE path: a member is
 * lowered by its DECLARED type, never by recursively renaming keys. A type
 * the bridge cannot represent (today only BatchOp id 80
 * `application_schema`, whose payload has no dictionary entry and no numeric
 * vectors yet — lanes A1/A3) raises `BridgeUnsupportedError`; the numeric
 * adapters never see a half-lowered value.
 */

import { decodeDbResponse, decodeFutureFault } from '../../../../root/response.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
} from '../../../../ids/generated/ids.gen.js';
import type { RootStructField } from '../../../../root/common.js';
import { WireStrictError } from '../../../../primitives/errors.js';
import { normalizeSubId, type SubId } from '../../c4k/subscription/ids.js';
import type { GrantExpectation, CheckedGrant } from '../../c4k/subscription/grant-slot.js';
import { keepBigInt } from '../../../../../visibility/positions.js';
import {
  BridgeUnsupportedError,
  createTypeLowering,
  lowerField,
  type BridgeContext,
  type LowerFn,
  type TypeLowerer,
} from './lower-schema.js';
import { FILTER_HANDLERS } from './lower-filter.js';
import { FIELD_PATH_HANDLERS } from '../field-path.js';
import { VALUE_HANDLERS } from './lower-value.js';
import { BATCH_HANDLERS, assignBodySlots, baseAlias, type BodySlots } from './lower-batch.js';
import { projectDbReply } from './project-result.js';

export { BridgeUnsupportedError } from './lower-schema.js';
export { BATCH_OP_DISCRIMINATOR_KEYS } from './lower-batch.js';

/** The composed handler map (the coverage unit of the bridge test). */
export const BRIDGE_HANDLERS: Readonly<Record<string, TypeLowerer>> = Object.freeze({
  ...VALUE_HANDLERS,
  ...FILTER_HANDLERS,
  ...FIELD_PATH_HANDLERS,
  ...BATCH_HANDLERS,
});

/** The composed type lowering: value shapes, filters and the batch graph. */
const lower: LowerFn = createTypeLowering(BRIDGE_HANDLERS);

const REQUEST_IDS = DB_REQUEST_IDS as unknown as Readonly<Record<string, { readonly unit: boolean }>>;
const REQUEST_FIELDS = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>;
const REQUEST_ENUMS = DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', `numeric dial: ${message}`);
}

/**
 * Lower the payload of one DbRequest root into the numeric adapters' forms.
 * The optional `ctx` carries the per-repo dictionary scope (FK1-D §4, task
 * #2333): INSERT row keys lower to FieldIds through it and the batch's
 * `[repo, Inc]` scope table attaches automatically. Without a scope the
 * lowering behaves exactly as before — an INSERT `values` payload refuses.
 */
export function lowerDbRequest<T extends object>(req: T, ctx: BridgeContext = {}): T {
  const record = req as Record<string, unknown>;
  const op = record['op'];
  if (typeof op !== 'string') shapeError('the request carries no string "op" tag');
  const entry = REQUEST_IDS[op];
  if (entry === undefined) {
    throw new BridgeUnsupportedError(`DbRequest has no root variant "${op}"`);
  }
  if (entry.unit) {
    for (const key of Object.keys(record)) {
      if (key !== 'op') shapeError(`unit root "${op}" carries no member "${key}"`);
    }
    return { ...record } as T;
  }
  const payloadEnum = REQUEST_ENUMS[op];
  if (payloadEnum !== undefined) {
    // A payload-enum root spreads the enum's own named form beside the tag
    // (`{op:"repl", variant:"hello", …}` — `payloadEnumReadersFromTables`).
    const members: Record<string, unknown> = {};
    for (const [key, raw] of Object.entries(record)) {
      if (key === 'op') continue;
      members[key] = raw;
    }
    // Already discriminated (`replHello` / `replPull`, or a second lowering).
    if (typeof members['variant'] === 'string') return { op, ...members } as T;
    return { op, ...(lower(payloadEnum, members, ctx) as Record<string, unknown>) } as T;
  }
  const fields = REQUEST_FIELDS[op];
  if (fields === undefined) {
    throw new BridgeUnsupportedError(`DbRequest root "${op}" has no payload table in the wire dictionary`);
  }
  const declared = new Map(fields.map((field) => [field.wire, field]));
  const out: Record<string, unknown> = { op };
  for (const [key, raw] of Object.entries(record)) {
    if (key === 'op') continue;
    const field = declared.get(key);
    // The v5 scope fence is forwarded as given: `root/request.ts` checks and writes it.
    if ((op === 'create_cursor' || op === 'get_record') && key === 'scopes') {
      out[key] = raw;
      continue;
    }
    if (field === undefined) shapeError(`DbRequest root "${op}" has undeclared member "${key}"`);
    if (raw === undefined) continue;
    if (raw === null && field.option) {
      out[key] = null;
      continue;
    }
    out[key] = lowerField(field, raw, ctx, lower, `DbRequest.${op}`);
  }
  return out as T;
}

/** The public result value of one checked grant: the typed numeric grant. */
function grantValue(grant: CheckedGrant): Record<string, unknown> {
  if (grant.kind === 'unsubscribe') {
    return { unsubscribeGrant: true, subId: grant.subId };
  }
  const { sourcesCount, sub, error, lineageId, historyEpoch } = grant.grant;
  return {
    subscriptionGrant: true,
    sourcesCount,
    ...(sub !== undefined ? { sub } : {}),
    ...(error !== undefined ? { error } : {}),
    ...(lineageId !== undefined ? { lineageId } : {}),
    ...(historyEpoch !== undefined ? { historyEpoch } : {}),
  };
}

/** Out-of-band checked-grant key attached to a numeric batch response. */
const CHECKED_GRANTS: unique symbol = Symbol('shamir.checkedGrants');

/**
 * Out-of-band BodySlots map attached to the grant-expectation map
 * (`deriveGrantExpectations`, computed from the PUBLIC batch before the
 * send). The reply carries NUMERIC result slots; the projection re-keys them
 * back to the public aliases with this map. Both sides call the SAME
 * `assignBodySlots` (zero-based per body), so they cannot drift.
 */
const ALIAS_SLOTS: unique symbol = Symbol('shamir.aliasSlots');

function attachChecked(target: object, checked: ReadonlyMap<string, CheckedGrant>): void {
  Object.defineProperty(target, CHECKED_GRANTS, {
    value: checked, enumerable: false, configurable: true, writable: true,
  });
}

/**
 * True for a body the DB root grammar writes: a bare unsigned unit identifier
 * (`Pong` is `00`) or a non-empty map whose FIRST key is unsigned. A
 * string-keyed map is the legacy NAMED body and is refused.
 */
function isNumericReplyBody(bytes: Uint8Array): boolean {
  if (bytes.length === 0) return false;
  const first = bytes[0] as number;
  if (first <= 0x7f || first === 0xcc || first === 0xcd || first === 0xce || first === 0xcf) {
    return true;
  }
  let count: number;
  let pos: number;
  if (first >= 0x80 && first <= 0x8f) {
    count = first & 0x0f;
    pos = 1;
  } else if (first === 0xde) {
    if (bytes.length < 3) return false;
    count = ((bytes[1] as number) << 8) | (bytes[2] as number);
    pos = 3;
  } else if (first === 0xdf) {
    if (bytes.length < 5) return false;
    count = ((bytes[1] as number) << 24) | ((bytes[2] as number) << 16) |
      ((bytes[3] as number) << 8) | (bytes[4] as number);
    pos = 5;
  } else {
    return false;
  }
  if (count === 0 || pos >= bytes.length) return false;
  const key = bytes[pos] as number;
  return key <= 0x7f || key === 0xcc || key === 0xcd || key === 0xce || key === 0xcf;
}

/** The DB root decode, keeping the error reply of a newer server. */
function decodeAnyVersion(bytes: Uint8Array): Record<string, unknown> {
  try {
    return decodeDbResponse(bytes) as unknown as Record<string, unknown>;
  } catch (error) {
    const fault = decodeFutureFault(bytes);
    if (fault === undefined) throw error;
    return fault as unknown as Record<string, unknown>;
  }
}

/**
 * Decode one numeric `res` body: fail-closed classification, the DB root
 * decode with the request's grant expectations bound for the DECODE itself
 * (bind → decode → clear is one synchronous block — nothing crosses an
 * await), then the public projection, then the out-of-band checked grants.
 * A whole-request DB error (a non-batch root) falls through unchanged.
 */
export function decodeDbReply(
  bytes: Uint8Array,
  expectations?: ReadonlyMap<string, GrantExpectation>,
): Record<string, unknown> {
  if (!isNumericReplyBody(bytes)) {
    throw new WireStrictError(
      'decode',
      'the reply is not keyed by numeric field ids; only numeric replies are accepted',
    );
  }
  const slots = expectations === undefined
    ? undefined
    : ((expectations as unknown as Record<symbol, unknown>)[ALIAS_SLOTS] as BodySlots | undefined);
  let decoded: Record<string, unknown>;
  if (expectations === undefined || expectations.size === 0) {
    decoded = decodeAnyVersion(bytes);
  } else {
    // The wire result map is keyed by numeric OpSlots (never an alias
    // string): the designated grant slots are bound under their slot keys.
    const bySlot = new Map<string, GrantExpectation>();
    for (const [alias, expectation] of expectations) {
      const slot = slots?.aliasToSlot.get(baseAlias(alias));
      if (slot === undefined) {
        throw new WireStrictError('decode', `numeric dial: the designated alias "${alias}" has no operation slot`);
      }
      bySlot.set(slot, expectation);
    }
    bindBatchGrantSlots(bySlot);
    try {
      decoded = decodeAnyVersion(bytes);
    } finally {
      clearBatchGrantSlots();
    }
  }
  const projected = projectDbReply(decoded);
  if (expectations === undefined || slots === undefined || slots.slotToAlias.size === 0) return projected;
  const inner = projected['response'];
  if (inner === null || typeof inner !== 'object' || Array.isArray(inner)) return projected;
  const batch = inner as Record<string, unknown>;
  const results = batch['results'];
  if (results !== null && typeof results === 'object' && !Array.isArray(results)) {
    // Slots back to the public labels on EVERY batch reply (missing results
    // for `return_result: false` / `return_only` / `when`-skipped ops are
    // VALID; only an unexpected extra slot is an error).
    const bySlot = results as Record<string, unknown>;
    const byAlias: Record<string, unknown> = {};
    for (const [slot, item] of Object.entries(bySlot)) {
      const alias = slots.slotToAlias.get(slot);
      if (alias !== undefined) {
        byAlias[alias] = item;
      } else if (/^\d+$/.test(slot)) {
        throw new WireStrictError('decode', `numeric dial: the reply results carry an unexpected operation slot ${slot} but the request has ${slots.slotToAlias.size} operations`);
      } else {
        byAlias[slot] = item;
      }
    }
    batch['results'] = byAlias;
  }
  // `execution_plan` rows (`Vec<Vec<OpSlot>>`) and `edge_provenance` keys
  // (`TMap<OpSlot, …>`) map back to the public labels. A skipped or
  // not-returned op still owns a request slot and stays in `slotToAlias`, so
  // an absent slot can only mean the server echoed one the request never had.
  const unknownSlotError = (section: string, slot: string): WireStrictError =>
    new WireStrictError('decode', `numeric dial: the reply ${section} references operation slot ${slot} but the request has ${slots.slotToAlias.size} operations`);
  const plan = batch['execution_plan'];
  if (Array.isArray(plan)) {
    batch['execution_plan'] = plan.map((row) => Array.isArray(row)
      ? row.map((item) => {
          const alias = slots.slotToAlias.get(String(item));
          if (alias !== undefined) return alias;
          throw unknownSlotError('execution_plan', String(item));
        })
      : row);
  }
  const edge = batch['edge_provenance'];
  if (edge !== null && typeof edge === 'object' && !Array.isArray(edge)) {
    const remap = (record: Record<string, unknown>, section: string): Record<string, unknown> => {
      const out: Record<string, unknown> = {};
      for (const [key, item] of Object.entries(record)) {
        const alias = slots.slotToAlias.get(key);
        if (alias !== undefined) {
          out[alias] = item;
        } else {
          throw unknownSlotError(section, key);
        }
      }
      return out;
    };
    const outer = remap(edge as Record<string, unknown>, 'edge_provenance key');
    for (const key of Object.keys(outer)) {
      const innerMap = outer[key];
      if (innerMap !== null && typeof innerMap === 'object' && !Array.isArray(innerMap)) {
        outer[key] = remap(innerMap as Record<string, unknown>, 'edge_provenance dependency');
      }
    }
    batch['edge_provenance'] = outer;
  }
  const checked = new Map<string, CheckedGrant>();
  const resultsMap = batch['results'] as Record<string, unknown>;
  for (const alias of expectations.keys()) {
    const decodedGrant = resultsMap[baseAlias(alias)];
    // Not returned (`return_only`), or skipped by `when`: no grant, no handle.
    // The server has run the batch, so this is never a failure.
    if (decodedGrant === undefined) continue;
    if (typeof decodedGrant !== 'object' || decodedGrant === null) {
      throw new WireStrictError('decode', `numeric dial: the designated alias "${alias}" carries no grant`);
    }
    const grant = decodedGrant as CheckedGrant;
    // An empty result was read as an ordinary one (`isEmptyResultSlot`).
    if (grant.kind === undefined) continue;
    if (grant.kind !== 'subscribe' && grant.kind !== 'unsubscribe') {
      throw new WireStrictError('decode', `numeric dial: the designated alias "${alias}" carries no checked grant`);
    }
    checked.set(alias, grant);
    resultsMap[baseAlias(alias)] = { records: [], value: grantValue(grant) };
  }
  attachChecked(batch, checked);
  return projected;
}

/**
 * The checked grants of a numeric batch reply, keyed by their designated
 * alias — `undefined` for a reply that carried no grant expectation. This is
 * the ONLY source of subscription ids on the numeric dial.
 */
export function takeCheckedGrants(response: object): ReadonlyMap<string, CheckedGrant> | undefined {
  const attached = (response as Record<symbol, unknown>)[CHECKED_GRANTS];
  return attached instanceof Map ? (attached as ReadonlyMap<string, CheckedGrant>) : undefined;
}

/**
 * Capture the immutable per-rid grant expectation of a batch request: ONLY
 * returned top-level subscribe/unsubscribe aliases are designated — a nested
 * or ordinary alias with the same op shape inherits nothing.
 */
export function deriveGrantExpectations(batch: object): ReadonlyMap<string, GrantExpectation> {
  const out = new Map<string, GrantExpectation>();
  // Attached even with zero grant expectations: the reply re-keying needs
  // the same slot map on every batch reply.
  const slots = assignBodySlots(batch);
  if (slots.slotToAlias.size > 0) {
    Object.defineProperty(out, ALIAS_SLOTS, {
      value: slots, enumerable: false, configurable: true, writable: true,
    });
  }
  const queries = (batch as { queries?: unknown }).queries;
  if (queries === null || typeof queries !== 'object' || Array.isArray(queries)) return out;
  for (const [alias, entry] of Object.entries(queries as Record<string, unknown>)) {
    if (entry === null || typeof entry !== 'object' || Array.isArray(entry)) continue;
    const op = entry as Record<string, unknown>;
    if (op['return_result'] === false) continue;
    const subscribe = op['subscribe'];
    if (Array.isArray(subscribe)) {
      out.set(alias, { type: 'subscribe', sourcesCount: subscribe.length });
      continue;
    }
    const unsubscribe = op['unsubscribe'];
    if (typeof unsubscribe === 'number' || typeof unsubscribe === 'bigint') {
      out.set(alias, { type: 'unsubscribe', subId: normalizeSubId(unsubscribe as SubId) });
    }
  }
  return out;
}
