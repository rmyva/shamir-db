/**
 * Request-directed grant slot reader (report 451 §2 implementation
 * detail, task #2030 lane 3): the subscription-specific context hook
 * consumed by the `BatchResponse` adapter (`adapters/impl/c4l/
 * batch-response.ts`) and by the standalone numeric DB-root reader.
 *
 * The immutable request description (which alias is a subscribe, which
 * is an unsubscribe, with which expected sources count / echo id) is
 * bound BEFORE the reply is decoded — a generically decoded
 * `BatchResponse` is already too late, because the designated value
 * slot carries the typed grant union instead of an ordinary
 * `QueryValue`. A designated alias MUST carry the typed grant: a wrong
 * tag, a named lookalike, a count mismatch or a wrong unsubscribe echo
 * id is refused, never silently reinterpreted. A lookalike in ordinary
 * (non-designated) data is not a grant and is skipped untouched.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { StrictReader, type WireMap, type WireMapEntry } from '../../../../primitives/reader.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { QUERY_VALUE_ADAPTER } from '../../c4j/query-value.js';
import { decodeGrantReader, type GrantWireFault, type SubscribeGrant, type SubscriptionResultValue } from './grant.js';
import { normalizeSubId, subIdsEqual, type SubId } from './ids.js';

/** The immutable per-alias expectation bound at send time. */
export type GrantExpectation =
  | { readonly type: 'subscribe'; readonly sourcesCount?: SubId }
  | { readonly type: 'unsubscribe'; readonly subId: SubId };

/** A grant that passed its expectation check. */
export type CheckedGrant =
  | { readonly kind: 'subscribe'; readonly grant: SubscribeGrant; readonly sub?: SubId }
  | { readonly kind: 'unsubscribe'; readonly subId: SubId };

function slotError(message: string): WireStrictError {
  return new WireStrictError('decode', `subscription grant slot: ${message}`);
}

function expectationMismatch(message: string): WireStrictError {
  return new WireStrictError('decode', `grant expectation mismatch: ${message}`);
}

/** Check a decoded union against the expectation bound at send. */
export function checkGrant(
  expectation: GrantExpectation,
  value: SubscriptionResultValue,
): CheckedGrant {
  if (expectation.type === 'unsubscribe') {
    if (value.tag !== 10) {
      throw expectationMismatch('expected an unsubscribe grant at this slot');
    }
    if (!subIdsEqual(value.grant.subId, normalizeSubId(expectation.subId))) {
      throw expectationMismatch('unsubscribe grant echoes a different id');
    }
    return { kind: 'unsubscribe', subId: value.grant.subId };
  }
  if (value.tag !== 9) {
    throw expectationMismatch('expected a subscribe grant at this slot');
  }
  const grant = value.grant;
  if (grant.error !== undefined) {
    if (grant.sub !== undefined) {
      throw slotError('refused grant must not carry a subscription id');
    }
    return { kind: 'subscribe', grant };
  }
  if (expectation.sourcesCount !== undefined &&
    grant.sourcesCount !== BigInt(normalizeSubId(expectation.sourcesCount))) {
    throw expectationMismatch(
      `sources_count ${grant.sourcesCount} does not match the executed op`,
    );
  }
  return { kind: 'subscribe', grant, ...(grant.sub !== undefined ? { sub: grant.sub } : {}) };
}

/**
 * Read one numeric `QueryResult` carrier (`{1: records, 4: value}` with
 * skipped holes) whose VALUE slot must decode as the typed grant union
 * checked against `expectation`. Records are skipped untouched (bounded).
 */
export function readGrantResultSlot(
  reader: StrictReader,
  expectation: GrantExpectation,
): CheckedGrant {
  const count = reader.readMapHeader();
  const seenIds = new Set<number | bigint>();
  let checked: CheckedGrant | undefined;
  for (let i = 0; i < count; i += 1) {
    const id = reader.readIdentifier('QueryResult member id');
    if (seenIds.has(id)) throw slotError(`duplicate QueryResult member id ${String(id)}`);
    seenIds.add(id);
    if (id === 1) {
      const rows = reader.readArrayHeader();
      for (let r = 0; r < rows; r += 1) reader.skipValue(64, 'grant slot records row');
    } else if (id === 4) {
      if (checked !== undefined) throw slotError('duplicate QueryResult value member');
      let value: SubscriptionResultValue;
      try {
        value = decodeGrantReader(reader);
      } catch (error) {
        // A named lookalike (e.g. the `{sub:7}` data map) is not a typed
        // grant union: the union's identifier site refuses it, but at a
        // DESIGNATED slot the oracle class is the expectation mismatch
        // (context_tests.rs `data_lookalike_never_registers`), never a
        // silently reinterpreted grant.
        if (error instanceof WireStrictError && error.kind === 'invalid-identifier') {
          throw expectationMismatch('the designated slot does not carry a typed grant union');
        }
        throw error;
      }
      checked = checkGrant(expectation, value);
    } else {
      reader.skipValue(64, 'QueryResult member');
    }
  }
  if (checked === undefined) {
    throw slotError('grant slot carries no QueryResult value member');
  }
  return checked;
}

/**
 * True for a `QueryResult` that holds neither a value nor rows: an operation
 * skipped by `when`, which carries no grant and is an ordinary result.
 */
export function isEmptyResultSlot(reader: StrictReader): boolean {
  const count = reader.readMapHeader();
  for (let i = 0; i < count; i += 1) {
    const id = reader.readIdentifier('QueryResult member id');
    if (id === 4) return false;
    if (id === 1) {
      if (reader.readArrayHeader() > 0) return false;
    } else {
      reader.skipValue(64, 'QueryResult member');
    }
  }
  return true;
}

/** Canonical encode of one grant-bearing QueryResult carrier. */
export function encodeGrantResultSlot(writer: WireWriter, checked: CheckedGrant): void {
  writer.writeValue({
    entries: [
      { key: 1, value: [] },
      { key: 4, value: grantUnionWireValue(checkedGrantUnion(checked)) },
    ],
  });
}

/** One flat numeric `WireFault` as its generic numeric-keyed wire map. */
function faultWireValue(fault: GrantWireFault): WireMap {
  const entries: WireMapEntry[] = [{ key: 0, value: fault.code }];
  if (fault.repo !== undefined) entries.push({ key: 2, value: fault.repo });
  if (fault.path !== undefined) entries.push({ key: 3, value: fault.path });
  if (fault.opTrace !== undefined) entries.push({ key: 4, value: fault.opTrace });
  if (fault.rowIndex !== undefined) entries.push({ key: 5, value: fault.rowIndex });
  if (fault.column !== undefined) entries.push({ key: 6, value: fault.column });
  if (fault.iterationIndex !== undefined) entries.push({ key: 7, value: fault.iterationIndex });
  if (fault.grammarMember !== undefined) entries.push({ key: 8, value: fault.grammarMember });
  if (fault.numericLimit !== undefined) entries.push({ key: 9, value: fault.numericLimit });
  if (fault.faults !== undefined) entries.push({ key: 10, value: fault.faults.map(faultWireValue) });
  return { entries };
}

/** The grant union as the generic numeric-keyed wire map it encodes to. */
function grantUnionWireValue(value: SubscriptionResultValue): WireMap {
  if (value.tag === 9) {
    const grant = value.grant;
    const entries: WireMapEntry[] = [
      { key: 0, value: true },
      { key: 1, value: grant.sourcesCount },
    ];
    if (grant.sub !== undefined) entries.push({ key: 2, value: grant.sub });
    if (grant.error !== undefined) entries.push({ key: 3, value: faultWireValue(grant.error) });
    if (grant.lineageId !== undefined) entries.push({ key: 4, value: grant.lineageId });
    if (grant.historyEpoch !== undefined) entries.push({ key: 5, value: grant.historyEpoch });
    return { entries };
  }
  return {
    entries: [
      { key: 0, value: true },
      { key: 1, value: value.grant.subId },
    ],
  };
}

function checkedGrantUnion(checked: CheckedGrant): SubscriptionResultValue {
  return checked.kind === 'subscribe'
    ? { tag: 9, grant: checked.grant }
    : { tag: 10, grant: { unsubscribeGrant: true, subId: checked.subId } };
}

/**
 * Decode a complete numeric DB root (kind 3 = Batch) whose designated
 * result aliases carry typed grants instead of ordinary values. Other
 * aliases and all other members are skipped untouched (bounded); their
 * content is the generic BatchResponse decoder's business. Returns the
 * checked grants per designated alias (every expectation must be met).
 */
export function decodeBatchGrantRoot(
  bytes: Uint8Array,
  expectations: ReadonlyMap<string, GrantExpectation>,
): Map<string, CheckedGrant> {
  const reader = new StrictReader(bytes);
  const outer = reader.readMapHeader();
  if (outer !== 1) throw slotError('DB root must be a one-entry map');
  const rootId = reader.readIdentifier('DB root variant');
  if (rootId !== 3) throw slotError(`expected DB root kind 3 (Batch), got ${rootId}`);
  // Rust wire contract: the variant payload is the one-entry field map
  // {0: BatchResponse} (`81 03 81 00 <batch>`), never the bare batch body.
  let wrapped: number;
  try {
    wrapped = reader.readMapHeader();
  } catch (error) {
    // A scalar (or otherwise non-map) wrapper payload is refused as the
    // wrapper shape error, not the raw map-header decode error.
    if (error instanceof WireStrictError && error.kind === 'decode') {
      throw slotError('Batch root payload must be the one-entry field-0 wrapper');
    }
    throw error;
  }
  if (wrapped !== 1) {
    throw slotError('Batch root payload must be the one-entry field-0 wrapper');
  }
  const wrapperField = reader.readIdentifier('BatchResponse wrapper field id');
  if (wrapperField !== 0) {
    throw slotError(`Batch root payload wrapper must be field 0, got ${wrapperField}`);
  }
  const checked = readBatchBody(reader, expectations);
  reader.finish();
  return checked;
}

/** The numeric BatchResponse body walk used by {@link decodeBatchGrantRoot}. */
function readBatchBody(
  reader: StrictReader,
  expectations: ReadonlyMap<string, GrantExpectation>,
): Map<string, CheckedGrant> {
  const count = reader.readMapHeader();
  const seenIds = new Set<number | bigint>();
  let resultsSeen = false;
  const checked = new Map<string, CheckedGrant>();
  for (let i = 0; i < count; i += 1) {
    const id = reader.readIdentifier('BatchResponse member id');
    if (seenIds.has(id)) throw slotError(`duplicate BatchResponse member id ${String(id)}`);
    seenIds.add(id);
    if (typeof id !== 'number' || id < 0 || id > 6) {
      reader.skipValue(64, 'BatchResponse unknown member');
      continue;
    }
    if (id === 0) {
      QUERY_VALUE_ADAPTER.read(reader, 64);
    } else if (id === 1) {
      resultsSeen = true;
      readResultsMap(reader, expectations, checked);
    } else {
      reader.skipValue(64, 'BatchResponse member');
    }
  }
  if (!resultsSeen) throw slotError('BatchResponse carries no results member');
  return checked;
}

/**
 * The `results` map with slot-qualified grant leaves. The wire keys are the
 * NUMERIC `OpSlot`s (no string slot keys on the numeric wire); the decimal
 * slot string is the key the demux maps back to the public aliases.
 */
function readResultsMap(
  reader: StrictReader,
  expectations: ReadonlyMap<string, GrantExpectation>,
  checked: Map<string, CheckedGrant>,
): void {
  const count = reader.readMapHeader();
  for (let i = 0; i < count; i += 1) {
    const slot = reader.readU64();
    const alias = String(slot);
    const expectation = expectations.get(alias);
    if (expectation !== undefined) {
      checked.set(alias, readGrantResultSlot(reader, expectation));
    } else {
      reader.skipValue(64, 'ordinary QueryResult');
    }
  }
}
