/**
 * The numeric dictionary execute path (FK1-D §4, task #2333): the client
 * layer that lowers a public batch through the authorization-delivered
 * `DictionaryCache` and de-interns the id-keyed reply rows back through it.
 *
 * - `wireDictionaryTransport(execute)` — the op-60/61 control transport
 *   hooks (dump and touch) over an ordinary `execute` round-trip; the
 *   control ops ride one-op batches, the reply is dictionary receipt record
 *   21 (`{0:60|61, 1:Inc, 2:W|observed_high, 3:entries|ids}`).
 * - `prepareDictionaryRequest(req, cache, databaseOf)` — per request: the
 *   `[repo, Inc]` scope table attaches automatically from the cache (never
 *   a placeholder) and the single-repo batch gets the `RepoDictionaryScope`
 *   lowering context (`BridgeContext.dictionary`).
 * - `executeWithDictionary(cache, execute, transport, db, batch)` — the
 *   orchestration: pre-touch the missing spellings per repo (ONE op-61 per
 *   distinct-spelling set, §2), execute (the lowering resolves every
 *   spelling through the cache and auto-attaches the scope), then
 *   de-intern the reply rows through the cache; an unknown id triggers ONE
 *   op-60 refresh and then fails closed (§3).
 *
 * PLATFORM-AGNOSTIC.
 */

import { DictionaryCache, RepoDictionaryScope, DictionaryFieldError } from './dictionary-cache.js';
import type { DictionarySnapshot } from './dictionary-cache.js';
import { deinternRecords } from './dictionary-records.js';
import type { BatchResponse, QueryResult } from '../../types/write/batch.js';
import type { WireValue } from '../../types/write/write.js';
import { isMigrationFloat } from '../../builders/admin/schema-migration/model/float.js';
import { lowerDbRequest } from '../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import type { BridgeContext, BridgeDictionary } from '../wire-dict/adapters/impl/c4d/bridge/lower-schema.js';

/** One `execute` round-trip over a batch (the session layer's send). */
export type ExecuteBatch = (db: string, batch: object) => Promise<BatchResponse>;

/** The op-60/61 control transport hooks (dump and touch). */
export interface DictionaryTransport {
  /** ONE op-61 touch: minted ids in EXACT request order (record 21 kind 61). */
  touch(db: string, repo: string, names: readonly string[], incarnation: Uint8Array): Promise<bigint[]>;
  /**
   * ONE op-60 dump: the parsed kind-60 receipt as a snapshot. With `after` the
   * entries are only those past its watermark.
   */
  dump(db: string, repo: string, after?: DumpCursor): Promise<DictionarySnapshot>;
}

/** Where a delta dump starts: the watermark and Inc of the cached entry. */
export interface DumpCursor {
  since: bigint;
  incarnation: Uint8Array;
}

// ── record 21 receipt parsing ───────────────────────────────────────────────

function receiptError(detail: string): Error {
  return new Error(`dictionary receipt record 21: ${detail}`);
}

function readMember(record: Record<string, unknown>, member: number): unknown {
  return record[String(member)];
}

function readUnsigned(value: unknown, what: string): bigint {
  if (typeof value === 'bigint') return value;
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return BigInt(value);
  throw receiptError(`${what} must be an unsigned integer, got ${typeof value}`);
}

function readIncarnation(value: unknown, what: string): Uint8Array {
  if (!(value instanceof Uint8Array) || value.length !== 16) {
    throw receiptError(`${what} must be a 16-byte bin`);
  }
  return value;
}

/**
 * Parse one decoded dictionary receipt record 21
 * (`{0:60|61, 1:Inc, 2:W|observed_high, 3:[[F,name]…]|[F…]}`); both the
 * raw numeric member form (`{0:…}` keys) and the typed-reply envelope
 * (`{typedReply:21, …}`) are accepted — anything else is a refusal.
 *
 * Kind 60 entries must be strictly ascending by nonzero id with unique
 * names (the bijection rule); kind 61 ids must be nonzero.
 */
export function parseDictionaryReceipt(record: unknown): DictionarySnapshot | bigint[] {
  if (record === null || typeof record !== 'object' || Array.isArray(record) || record instanceof Uint8Array) {
    throw receiptError('the receipt must be a positional map');
  }
  const members = record as Record<string, unknown>;
  const kind = readUnsigned(readMember(members, 0), 'member 0 (kind)');
  const incarnation = readIncarnation(readMember(members, 1), 'member 1 (Inc)');
  const cursor = readUnsigned(readMember(members, 2), 'member 2 (watermark/observed_high)');
  const payload = readMember(members, 3);
  if (!Array.isArray(payload)) throw receiptError('member 3 (payload) must be an array');
  if (kind === 60n) {
    const entries: [bigint, string][] = [];
    let previous = 0n;
    const names = new Set<string>();
    for (const pair of payload as unknown[]) {
      if (!Array.isArray(pair) || pair.length !== 2) {
        throw receiptError('a kind-60 entry must be an [F, name] pair');
      }
      const id = readUnsigned(pair[0], 'entry id');
      const name = pair[1];
      if (typeof name !== 'string' || name.length === 0) {
        throw receiptError('an entry name must be a non-empty string');
      }
      if (id === 0n || id <= previous) {
        throw receiptError('entries must be strictly ascending by nonzero id');
      }
      if (names.has(name)) throw receiptError(`duplicate name '${name}' (bijection required)`);
      previous = id;
      names.add(name);
      entries.push([id, name]);
    }
    return {
      database: '', repo: '', incarnation,
      watermark: cursor, complete: true, entries,
    };
  }
  if (kind === 61n) {
    const ids = (payload as unknown[]).map((id, index) => {
      const value = readUnsigned(id, `id ${index}`);
      if (value === 0n) throw receiptError('a minted id must be nonzero');
      return value;
    });
    return ids;
  }
  throw receiptError(`member 0 (kind) must be 60 or 61, got ${kind}`);
}

// ── the op-60/61 wire transport ─────────────────────────────────────────────

function resultRecords(response: BatchResponse, alias: string): QueryResult {
  const result = response.results[alias];
  if (result === undefined) {
    throw new Error(`dictionary control batch returned no result for the alias '${alias}'`);
  }
  return result;
}

/** Touch batch alias (one-op control batch). */
const TOUCH_ALIAS = '_dict_touch';
/** Dump batch alias (one-op control batch). */
const DUMP_ALIAS = '_dict_dump';

/**
 * The op-60/61 control transport over an ordinary `execute` round-trip:
 * each control op rides a ONE-op batch. Mirrors how the legacy
 * `interner-ops.ts` bootstrap sent `interner_touch` / `interner_dump`
 * today — the numeric DTOs add the `Inc` fence (op 61 member 2) and the
 * reply is receipt record 21 instead of the retired named payload.
 */
export function wireDictionaryTransport(execute: ExecuteBatch): DictionaryTransport {
  return {
    async touch(db, repo, names, incarnation) {
      const response = await execute(db, {
        id: TOUCH_ALIAS,
        queries: { [TOUCH_ALIAS]: { interner_touch: repo, names: [...names], incarnation } },
      });
      const rec = resultRecords(response, TOUCH_ALIAS).records[0];
      const parsed = parseDictionaryReceipt(rec);
      if (!(parsed instanceof Array)) {
        throw receiptError('the op-61 touch reply carried a kind-60 payload');
      }
      if (parsed.length !== names.length) {
        throw receiptError(
          `the op-61 touch reply carries ${parsed.length} ids for ${names.length} names`,
        );
      }
      return parsed;
    },
    async dump(db, repo, after) {
      const delta = after === undefined ? {} : { since: Number(after.since), incarnation: after.incarnation };
      const response = await execute(db, {
        id: DUMP_ALIAS,
        queries: { [DUMP_ALIAS]: { interner_dump: repo, ...delta } },
      });
      const rec = resultRecords(response, DUMP_ALIAS).records[0];
      const parsed = parseDictionaryReceipt(rec);
      if (!(parsed instanceof Array)) {
        // Fill the delivery identity the receipt itself does not carry.
        return { ...parsed, database: db, repo };
      }
      throw receiptError('the op-60 dump reply carried a kind-61 payload');
    },
  };
}

// ── request preparation (scope table + lowering context) ────────────────────

/**
 * Walk a batch entry, collecting field names that appear as top-level map
 * keys of insert/upsert/update record values, grouped by repo (mirrors the
 * Rust `collect_field_names`; recurses into nested maps so
 * `{ "profile": { "age": 30 } }` registers both spellings).
 */
export function collectFieldNames(
  entry: Record<string, unknown>,
  out: Map<string, string[]>,
): void {
  let values: WireValue[];
  if ('insert_into' in entry) {
    values = (entry['values'] as WireValue[]) ?? [];
  } else if ('set' in entry && 'key' in entry && 'value' in entry) {
    // SetOp (upsert).
    values = [entry['key'] as WireValue, entry['value'] as WireValue];
  } else if ('update' in entry && 'set' in entry) {
    // UpdateOp.
    values = [entry['set'] as WireValue];
  } else {
    return;
  }
  const repo = extractRepoOf(entry);
  if (repo === undefined || values.length === 0) return;
  let bucket = out.get(repo);
  if (!bucket) {
    bucket = [];
    out.set(repo, bucket);
  }
  for (const v of values) collectMapKeys(v, bucket);
}

/** Recursively collect map keys from a value (and its nested maps). */
function collectMapKeys(v: WireValue, out: string[]): void {
  if (v === null || v === undefined || v instanceof Uint8Array || isMigrationFloat(v)) return;
  if (Array.isArray(v)) {
    for (const item of v) collectMapKeys(item, out);
    return;
  }
  if (typeof v === 'object') {
    const obj = v as Record<string, WireValue>;
    if (hasExecutableOperandKey(obj)) return;
    for (const [key, child] of Object.entries(obj)) {
      out.push(key);
      collectMapKeys(child, out);
    }
  }
}

/** The six keys that make a map an EXECUTABLE operand (not spellings). */
function hasExecutableOperandKey(obj: Record<string, unknown>): boolean {
  return ['$fn', '$param', '$query', '$cond', '$expr', '$event'].some((key) => key in obj);
}

/** The repo string from a table-ref wire value (bare string = "main"). */
function tableRefToRepo(tableRef: unknown): string {
  if (Array.isArray(tableRef) && tableRef.length >= 1) return String(tableRef[0]);
  if (typeof tableRef === 'object' && tableRef !== null && !Array.isArray(tableRef)) {
    const repo = (tableRef as Record<string, unknown>)['repo'];
    if (typeof repo === 'string') return repo;
  }
  return 'main';
}

/** The repo of one data-op entry, `undefined` for non-data ops. */
function extractRepoOf(entry: Record<string, unknown>): string | undefined {
  if ('insert_into' in entry) return tableRefToRepo(entry['insert_into']);
  if ('update' in entry) return tableRefToRepo(entry['update']);
  if ('set' in entry && 'key' in entry) return tableRefToRepo(entry['set']);
  if ('delete_from' in entry) return tableRefToRepo(entry['delete_from']);
  if ('from' in entry) {
    const fromVal = entry['from'];
    if (Array.isArray(fromVal)) return tableRefToRepo(fromVal);
    const repo = entry['repo'];
    return typeof repo === 'string' ? repo : 'main';
  }
  if ('call' in entry) return typeof entry['repo'] === 'string' ? entry['repo'] : 'main';
  if ('create_index' in entry || 'create_table' in entry || 'set_table_schema' in entry
    || 'add_schema_rule' in entry || 'remove_schema_rule' in entry) {
    return typeof entry['repo'] === 'string' ? entry['repo'] : 'main';
  }
  if (typeof entry['repo'] === 'string') return entry['repo'];
  return undefined;
}

/** A plain record: an object that is neither an array nor a binary buffer. */
function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

/**
 * The `queries` map of the NESTED body one entry carries, or `undefined`:
 * a SubBatchOp builder form carries `{batch: {id, queries}}`, a
 * ForEachOp builder form carries `{over, bind_row, for_each: {id, queries}}`
 * and a subscribe deliver carries `{deliver: {batch: {batch: {id, queries}}}}`
 * — nested bodies inherit the outermost scope table.
 */
function nestedQueriesOf(
  entry: Record<string, unknown>,
): Record<string, Record<string, unknown>> | undefined {
  const batch = entry['batch'];
  if (isPlainRecord(batch)) {
    const queries = batch['queries'];
    if (isPlainRecord(queries)) return queries as Record<string, Record<string, unknown>>;
  }
  const forEach = entry['for_each'];
  if (isPlainRecord(forEach)) {
    const queries = forEach['queries'];
    if (isPlainRecord(queries)) return queries as Record<string, Record<string, unknown>>;
  }
  const deliver = entry['deliver'];
  if (isPlainRecord(deliver)) {
    const subBatch = deliver['batch'];
    if (isPlainRecord(subBatch)) {
      const body = subBatch['batch'];
      if (isPlainRecord(body)) {
        const queries = body['queries'];
        if (isPlainRecord(queries)) return queries as Record<string, Record<string, unknown>>;
      }
    }
  }
  return undefined;
}

/**
 * EVERY data-op entry of the batch at ANY depth, in first-encounter order
 * (top-level `queries` first, then each nested `batch` / `for_each` body in
 * entry order). The insertion order of the resulting repo set IS the scope
 * table order (the Rust encoder serializes the Vec in client order).
 */
function* walkEntries(
  queries: Record<string, Record<string, unknown>>,
): Generator<Record<string, unknown>> {
  for (const entry of Object.values(queries)) {
    if (!isPlainRecord(entry)) continue;
    yield entry;
    const nested = nestedQueriesOf(entry);
    if (nested !== undefined) yield* walkEntries(nested);
  }
}

/**
 * Every repo referenced by any data op of the batch at ANY depth (read +
 * write + subscribe-source table refs) — first-encounter order preserved.
 */
export function collectReposDeep(
  queries: Record<string, Record<string, unknown>>,
): Set<string> {
  const repos = new Set<string>();
  for (const entry of walkEntries(queries)) {
    const subscribe = entry['subscribe'];
    if (Array.isArray(subscribe)) {
      for (const source of subscribe) {
        if (isPlainRecord(source) && 'table' in source) {
          repos.add(tableRefToRepo(source['table']));
        }
      }
    }
    const deliver = entry['deliver'];
    if (isPlainRecord(deliver) && isPlainRecord(deliver['call'])) {
      repos.add(extractRepoOf(deliver['call'] as Record<string, unknown>) ?? 'main');
    }
    const repo = extractRepoOf(entry);
    if (repo !== undefined) repos.add(repo);
  }
  return repos;
}

/**
 * Result of {@link prepareDictionaryRequest}: the (possibly scope-enriched)
 * request to send and the bridge lowering context to lower it with.
 */
export interface PreparedDictionaryRequest {
  readonly request: object;
  readonly ctx?: BridgeContext;
}

/**
 * Prepare one `DbRequest` for the numeric lowering against `cache`:
 * - the `[repo, Inc]` scope table attaches automatically from the delivered
 *   caches of every referenced repo AT ANY DEPTH (nested `batch` /
 *   `for_each` bodies included; field-id-wire.md §A member 13 — the table
 *   attaches at the OUTERMOST batch only and covers every field/row-bearing
 *   repo, in first-encounter order; never a placeholder — repos without a
 *   delivered dictionary contribute nothing and a lowering miss fails
 *   closed);
 * - a single-repo batch gets the `RepoDictionaryScope` as
 *   `BridgeContext.dictionary` so INSERT rows lower to id-keyed msgpack
 *   through the delivered map; a multi-repo batch additionally gets
 *   `dictionaries` (repo → scope for every delivered repo, in scope order)
 *   with `dictionary` kept at the FIRST repo's scope as a safe default —
 *   nested bodies inherit the outermost table, and an op lowers through the
 *   scope of the repo its own table reference addresses (§B.6).
 *
 * Never mutates its argument. The synchronous touch hook of the scope
 * fails closed: the actual op-61 round-trip happens BEFORE the send
 * (`executeWithDictionary`), so a still-missing spelling at lowering time
 * is a typed refusal naming the spelling. This function NEVER bootstraps
 * (it is synchronous) — cold repos are learned by the caller's pre-touch.
 */
export function prepareDictionaryRequest(
  req: object,
  cache: DictionaryCache,
  databaseOf: (req: object) => string | undefined,
  /** Repo -> spellings lowered as matching nothing (read-only requests). */
  absent?: ReadonlyMap<string, ReadonlySet<string>>,
): PreparedDictionaryRequest {
  const record = req as Record<string, unknown>;
  const op = record['op'];
  if (op === 'create_cursor') return prepareCursorRequest(record, cache, databaseOf(req), absent);
  if (op === 'get_record') return { request: preparePointRead(record, cache, databaseOf(req)) };
  if (op !== 'execute' && op !== 'tx_execute') return { request: req };
  const batch = record['batch'];
  if (batch === null || typeof batch !== 'object' || Array.isArray(batch)) return { request: req };
  const db = databaseOf(req);
  if (db === undefined) return { request: req };
  const queries = (batch as Record<string, unknown>)['queries'];
  if (queries === null || typeof queries !== 'object' || Array.isArray(queries)) return { request: req };

  const repos = collectReposDeep(queries as Record<string, Record<string, unknown>>);
  const preparedBatch: Record<string, unknown> = { ...(batch as Record<string, unknown>) };
  if (preparedBatch['scopes'] === undefined && repos.size > 0) {
    const scopes: [string, Uint8Array][] = [];
    for (const repo of repos) {
      const inc = cache.incarnationOf(db, repo);
      if (inc !== undefined) scopes.push([repo, inc]);
    }
    if (scopes.length > 0) preparedBatch['scopes'] = scopes;
  }
  const failClosedTouch = (names: readonly string[]): never => {
    // Fail closed: a spelling that stayed unresolved after the async
    // pre-touch must never lower to a guess (FK1-D §2).
    throw new DictionaryFieldError(names[0] as string);
  };
  if (repos.size === 1) {
    const repo = [...repos][0] as string;
    if (cache.incarnationOf(db, repo) !== undefined) {
      // `BridgeContext.dictionary` is readonly by design: the context is
      // built whole, never patched after construction.
      const ctx: BridgeContext = {
        dictionary: new RepoDictionaryScope(cache, db, repo, failClosedTouch, absent?.get(repo)),
      };
      return { request: { ...record, batch: preparedBatch }, ctx };
    }
  }
  if (repos.size > 1) {
    // Multi-repo batch (§B.6): the per-repo scopes of every DELIVERED repo
    // in scope order; `dictionary` stays the first repo's scope when that
    // repo was delivered (a safe default for ops without a table ref). No
    // bootstrapping here — this function is synchronous.
    const dictionaries = new Map<string, BridgeDictionary>();
    for (const repo of repos) {
      if (cache.incarnationOf(db, repo) === undefined) continue;
      dictionaries.set(repo, new RepoDictionaryScope(cache, db, repo, failClosedTouch, absent?.get(repo)));
    }
    if (dictionaries.size > 0) {
      const first = [...repos].find((repo) => dictionaries.has(repo));
      const ctx: BridgeContext = {
        dictionary: first === undefined ? undefined : dictionaries.get(first),
        dictionaries,
      };
      return { request: { ...record, batch: preparedBatch }, ctx };
    }
  }
  return { request: { ...record, batch: preparedBatch }, ctx: {} };
}

/** Lower one public `DbRequest` into the form the numeric codecs write. */
export function lowerForWire(
  cache: DictionaryCache,
  req: object,
  absent?: ReadonlyMap<string, ReadonlySet<string>>,
): { op: string } {
  const prepared = prepareDictionaryRequest(req, cache, (r) => {
    const db = (r as Record<string, unknown>)['db'];
    return typeof db === 'string' ? db : undefined;
  }, absent);
  return lowerDbRequest(prepared.request as { op: string }, prepared.ctx);
}

/** A cursor declares exactly its one target repo (scope fence, §14). */
function prepareCursorRequest(
  record: Record<string, unknown>,
  cache: DictionaryCache,
  db: string | undefined,
  absent?: ReadonlyMap<string, ReadonlySet<string>>,
): PreparedDictionaryRequest {
  const query = record['query'];
  if (db === undefined || !isPlainRecord(query) || record['scopes'] !== undefined) return { request: record };
  const repo = extractRepoOf(query) ?? 'main';
  const incarnation = cache.incarnationOf(db, repo);
  if (incarnation === undefined) return { request: record };
  return {
    request: { ...record, scopes: [{ repo, incarnation }] },
    ctx: { dictionary: new RepoDictionaryScope(cache, db, repo, undefined, absent?.get(repo)) },
  };
}

/** A point read declares exactly its one target repo, like a cursor. */
function preparePointRead(
  record: Record<string, unknown>,
  cache: DictionaryCache,
  db: string | undefined,
): Record<string, unknown> {
  const repo = record['repo'];
  if (db === undefined || typeof repo !== 'string' || record['scopes'] !== undefined) return record;
  const incarnation = cache.incarnationOf(db, repo);
  return { ...record, scopes: incarnation === undefined ? [] : [{ repo, incarnation }] };
}

// ── the orchestration ───────────────────────────────────────────────────────

/**
 * Execute a batch through the delivered dictionaries (the numeric
 * replacement of the legacy `executeWithTouch` bootstrap):
 *
 * 1. Collects field spellings from INSERT/SET/UPDATE ops, grouped by repo.
 * 2. A repo whose spellings are not fully cached pre-touches ONCE via op 61
 *    (through `transport.touch`) and merges the minted ids into the cache;
 *    a repo with NO delivered dictionary is first learned by ONE op-60 dump
 *    and fails closed naming the spelling when none can be obtained.
 * 3. Executes via `execute` — the send path lowers through
 *    `prepareDictionaryRequest`, so INSERT rows lower to id-keyed msgpack
 *    and the scope table attaches from the cache.
 * 4. De-interns any id-keyed reply rows through the cache; an unknown id
 *    triggers ONE op-60 refresh (`transport.dump`, applied wholesale per
 *    FK1-D §3) and then fails closed with the id in the message.
 */
export async function executeWithDictionary(
  cache: DictionaryCache,
  execute: ExecuteBatch,
  transport: DictionaryTransport | undefined,
  db: string,
  batch: object,
): Promise<BatchResponse> {
  const queries = (batch as Record<string, unknown>)['queries'] as
    | Record<string, Record<string, unknown>>
    | undefined;
  if (!queries) {
    return execute(db, batch);
  }

  // Collect field spellings per repo (write ops at ANY depth, including
  // nested `batch` / `for_each` bodies).
  const perRepo = new Map<string, string[]>();
  for (const entry of walkEntries(queries)) {
    collectFieldNames(entry, perRepo);
  }

  // Pre-touch the missing spellings per repo (ONE op-61 per distinct set).
  for (const [repo, names] of perRepo) {
    const unique = [...new Set(names)].sort();
    if (unique.length === 0) continue;
    if (transport === undefined) throw new DictionaryFieldError(unique[0] as string);
    if (cache.incarnationOf(db, repo) === undefined) {
      // A repo with no delivered dictionary (created or granted after the
      // authorization) is learned by ONE op-60 dump, like a cold client
      // (field-id-dictionary-delivery §1); a dump that still yields no
      // dictionary fails closed.
      cache.applySnapshots([await transport.dump(db, repo)]);
      if (cache.incarnationOf(db, repo) === undefined) {
        throw new DictionaryFieldError(unique[0] as string);
      }
    }
    const ids = await transport.touch(db, repo, unique, cache.incarnationOf(db, repo) as Uint8Array);
    const map = cache.fieldMap(db, repo) as NonNullable<ReturnType<DictionaryCache['fieldMap']>>;
    for (let i = 0; i < unique.length; i++) {
      const id = ids[i];
      if (id === undefined) {
        throw new Error(`dictionary touch reply carries no id for '${unique[i]}' (repo '${repo}')`);
      }
      map.insertEntry(unique[i] as string, id);
    }
  }

  const response = await execute(db, batch);
  // The deep repo set (same order as the attached scope table) drives the
  // de-interning: id-keyed reply rows come back for every field-bearing
  // repo, nested bodies included.
  const repos = [...collectReposDeep(queries)];
  return deinternRecords(cache, db, response, repos, transport === undefined ? undefined : async (refreshDb, refreshRepo) => {
    // FK1-D §3: the refresh replaces the repo's cache entry wholesale —
    // both directions die with the replaced map.
    cache.applySnapshots([await transport.dump(refreshDb, refreshRepo)]);
  });
}
