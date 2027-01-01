/**
 * The client's numeric seam around one request: learn the dictionaries its
 * field names need (ops 60/61) before lowering, and name the reply after.
 *
 * PLATFORM-AGNOSTIC.
 */

import { soleOpMisuse } from '../../../builders/write/sole-op.js';
import { mayHaveWritten, mayOutliveAbort } from '../../../client/api/repeatable.js';
import { lowerDbRequest } from '../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import type { BridgeDictionary } from '../../wire-dict/adapters/impl/c4d/bridge/lower-schema.js';
import { decodeSubscriptionData } from '../../wire-dict/adapters/impl/c4k/subscription/data.js';
import { DictionaryFieldError, type DictionaryCache } from '../dictionary-cache.js';
import { dbFaultDetail, ShamirDbError, type FieldFault } from '../../errors.js';
import { collectReposDeep, lowerForWire, type DictionaryTransport } from '../dictionary-execute.js';
import { ReplyNamer } from './name-reply.js';
import {
  keyedReplyRepos, planBatch, planRead, planSubscribe, snapshotRequest, type AliasPlan, type BatchPlan,
} from './request-plan.js';

type Rec = Record<string, unknown>;
/** Repo -> spellings lowered as matching nothing. */
export type AbsentNames = ReadonlyMap<string, ReadonlySet<string>>;
/** `ready` is `req` already lowered; without it the carrier lowers it. */
type Send = (req: object, absent: AbsentNames, ready?: { op: string }) => Promise<Rec>;

/**
 * A repo of one request and the spellings it still has to learn. An `optional`
 * one is only declared: its dump failing leaves the refusal to the server.
 */
type Pending = [
  repo: string,
  missing: string[],
  optional: boolean,
  writes?: ReadonlySet<string>,
  subscriptions?: ReadonlySet<string>,
];
/** Repo -> dictionary incarnation a request declares. */
type Pins = Map<string, Uint8Array>;

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** A lowering scope that only records which spellings were asked for. */
class CollectingScopes extends Map<string, BridgeDictionary> {
  readonly wanted = new Map<string, Set<string>>();
  readonly writes = new Map<string, Set<string>>();
  readonly subscriptions = new Map<string, Set<string>>();
  private activeOperation = 'from';
  private insideSubscription = false;

  enterOperation(wire: string): () => void {
    const previous = this.activeOperation;
    const previousInsideSubscription = this.insideSubscription;
    this.activeOperation = wire;
    this.insideSubscription = previousInsideSubscription || wire === 'subscribe';
    return () => {
      this.activeOperation = previous;
      this.insideSubscription = previousInsideSubscription;
    };
  }

  override get(repo: string): BridgeDictionary {
    let scope = super.get(repo);
    if (scope === undefined) {
      const names = new Set<string>();
      const ids = new Map<string, bigint>();
      this.wanted.set(repo, names);
      scope = {
        repo: () => repo,
        incarnation: () => new Uint8Array(16),
        field: (name) => {
          names.add(name);
          if (!READ_FIELD_OPS.has(this.activeOperation)) {
            let writes = this.writes.get(repo);
            if (writes === undefined) {
              writes = new Set();
              this.writes.set(repo, writes);
            }
            writes.add(name);
          }
          if (this.insideSubscription) {
            let subscriptions = this.subscriptions.get(repo);
            if (subscriptions === undefined) {
              subscriptions = new Set();
              this.subscriptions.set(repo, subscriptions);
            }
            subscriptions.add(name);
          }
          if (!ids.has(name)) ids.set(name, BigInt(ids.size + 1));
          return ids.get(name);
        },
        touch: () => new Map(),
      };
      this.set(repo, scope);
    }
    return scope;
  }
}

/** Single-repo reads fenced by that repo's scope table. */
function isFenced(op: unknown): boolean {
  return op === 'create_cursor' || op === 'get_record';
}

/** The one repo of a fenced request. */
function fencedRepo(req: Rec): string | undefined {
  if (req['op'] === 'get_record') return String(req['repo']);
  return req['op'] === 'create_cursor' && isRec(req['query']) ? planRead(req['query']).repo : undefined;
}

/**
 * A subscription is compiled once and lives on: a name no record has yet,
 * lowered to match nothing, would match nothing for good.
 */
function refuseAbsentSubscriptions(
  pending: readonly Pending[],
  absent: AbsentNames,
): void {
  for (const [repo, , , , names] of pending) {
    if (names === undefined) continue;
    const name = [...names].find((wanted) => absent.get(repo)?.has(wanted));
    if (name === undefined) continue;
    throw new DictionaryFieldError(name, `field '${name}' cannot be used in a subscription: no record has it `
      + 'yet (write one record with it first)');
  }
}

/** Repos whose data a batch reads or subscribes to; none of a fenced request. */
function keyedRepos(req: Rec): Set<string> {
  const op = req['op'];
  return op === 'execute' || op === 'tx_execute' ? keyedReplyRepos(planBatch(req['batch'])) : new Set();
}

/** The scope table the caller wrote itself, if any. */
function callerScopes(req: Rec): unknown[] | undefined {
  const scopes = isRec(req['batch']) ? req['batch']['scopes'] : req['scopes'];
  return Array.isArray(scopes) ? scopes : undefined;
}

/** Repos of the `SELECT *` history reads of a plan, at any depth. */
function historyRepos(plan: BatchPlan): string[] {
  return [...plan.values()].flatMap((alias) => [
    ...(isHistory(alias) ? [alias.repo] : []),
    ...(alias.body ? historyRepos(alias.body) : []),
  ]);
}

function isHistory(plan: AliasPlan): boolean {
  const temporal = plan.request['temporal'];
  return plan.op === 'from' && plan.labels === undefined && isRec(temporal) && temporal['kind'] === 'history';
}

/** Every operation of a plan, those of nested bodies too. */
function operationsOf(plan: BatchPlan): AliasPlan[] {
  return [...plan.values()].flatMap((alias) => (alias.body ? operationsOf(alias.body) : [alias]));
}

const TABLE_WRITES: ReadonlySet<string> = new Set(['insert_into', 'update', 'set', 'delete_from']);
const READ_FIELD_OPS: ReadonlySet<string> = new Set([
  'from', 'list', 'access_tree', 'describe_function', 'export_function', 'check_function',
  'describe_table', 'describe_repo', 'get_table_schema', 'get_buffer_config', 'list_validators',
  'changes_since', 'list_activity', 'list_shape_stats', 'read_log', 'read_audit', 'server_metrics',
  'backup_status', 'export_status', 'list_publications', 'list_subscriptions', 'replication_status',
  'list_journal_holds', 'interner_dump', 'subscribe', 'batch', 'for_each',
]);

/** Repos whose tables a plan writes: no write is sent without their dictionary, whether it names a field or not. */
function writtenRepos(plan: BatchPlan): Set<string> {
  return new Set(operationsOf(plan).flatMap(({ op, repo, request }): string[] => {
    if (TABLE_WRITES.has(op)) return [repo];
    const reactive = op === 'subscribe' ? planSubscribe(request).reactive : undefined;
    return reactive === undefined ? [] : [...writtenRepos(planBatch(reactive))];
  }));
}

/**
 * Names under which a batch leaves a repo of its own: one it creates, or another
 * one than is there now, by renaming it to the name or by creating it anew.
 */
function newRepos(plan: BatchPlan): { created: Set<string>; replaced: Set<string> } {
  const names = (op: string, member: string): string[] => operationsOf(plan)
    .filter((alias) => alias.op === op && typeof alias.request[member] === 'string')
    .map((alias) => alias.request[member] as string);
  const created = new Set(names('create_repo', 'create_repo'));
  const gone = new Set([...names('drop_repo', 'drop_repo'), ...names('rename_repo', 'rename_repo')]);
  const replaced = new Set([...names('rename_repo', 'to'), ...[...created].filter((name) => gone.has(name))]);
  return { created, replaced };
}

/** The repos whose dictionary the batch's own DDL retires or replaces. */
function retiredRepos(db: string, plan: BatchPlan): [db: string, repo?: string][] {
  return [...plan.values()].flatMap((alias): [string, string?][] => {
    const name = alias.request[alias.op];
    const to = alias.request['to'];
    const own = alias.body ? retiredRepos(db, alias.body) : [];
    if (typeof name !== 'string') return own;
    switch (alias.op) {
      case 'create_db':
      case 'drop_db':
        return [[name]];
      case 'rename_db':
        return typeof to === 'string' ? [[name], [to]] : [[name]];
      case 'create_repo':
      case 'drop_repo':
        return [[db, name]];
      case 'rename_repo':
        return typeof to === 'string' ? [[db, name], [db, to]] : [[db, name]];
      default:
        return own;
    }
  });
}

/** A host transport may throw its own `ShamirDbError` (the Node package): same name, string `code`. */
function codeOf(error: unknown): string | undefined {
  if (error instanceof ShamirDbError) return error.code;
  const shaped = error as { name?: unknown; code?: unknown } | null | undefined;
  return shaped?.name === 'ShamirDbError' && typeof shaped.code === 'string' ? shaped.code : undefined;
}

function dictionaryFenceRepo(value: unknown): number | bigint | undefined {
  if (!isRec(value)) return undefined;
  const marker = value['repo'] !== undefined
    ? value['repo']
    : (value as Record<symbol, unknown>)[Symbol.for('shamir.dictionaryFenceRepo')];
  if (typeof marker === 'bigint') return marker >= 0n ? marker : undefined;
  return typeof marker === 'number' && Number.isSafeInteger(marker) && marker >= 0 ? marker : undefined;
}

/** A transaction aborted for a dictionary mismatch; a repo marker identifies a marked outer fence. */
function abortedByDictionary(reply: Rec): { repo?: number | bigint } | undefined {
  const transaction = isRec(reply['response']) ? reply['response']['transaction'] : undefined;
  if (!isRec(transaction) || transaction['status'] !== 'aborted') return undefined;
  const reason = transaction['reason'];
  const marker = isRec(reason)
    ? reason['repo']
    : (transaction as Record<symbol, unknown>)[Symbol.for('shamir.dictionaryFenceRepo')];
  if (!(isRec(reason) ? reason['code'] === 'dictionary_mismatch' : reason === 'dictionary_mismatch')) return undefined;
  if (marker === undefined) return {};
  return typeof marker === 'bigint' ? marker >= 0n ? { repo: marker } : undefined
    : typeof marker === 'number' && Number.isSafeInteger(marker) && marker >= 0 ? { repo: marker } : undefined;
}

/** Repo -> spellings the request lowers through that repo's dictionary, and whether it can be lowered. */
function collectNames(req: object): {
  wanted: ReadonlyMap<string, ReadonlySet<string>>;
  writes: ReadonlyMap<string, ReadonlySet<string>>;
  subscriptions: ReadonlyMap<string, ReadonlySet<string>>;
  lowers: boolean;
} {
  const scopes = new CollectingScopes();
  try {
    lowerDbRequest(req as { op: string }, {
      dictionary: scopes.get('main'),
      dictionaries: scopes,
      enterOperation: (wire) => scopes.enterOperation(wire),
    });
  } catch {
    // The real lowering raises the same refusal.
    return { wanted: scopes.wanted, writes: scopes.writes, subscriptions: scopes.subscriptions, lowers: false };
  }
  return { wanted: scopes.wanted, writes: scopes.writes, subscriptions: scopes.subscriptions, lowers: true };
}

/** Repo -> spellings the request lowers through that repo's dictionary. */
export function wantedNames(req: object): ReadonlyMap<string, ReadonlySet<string>> {
  return collectNames(req).wanted;
}

export class NumericSession {
  /** Database, read plan and declared dictionaries of every open cursor. */
  private readonly cursors = new Map<string, { db: string; plan: AliasPlan; pins: Pins }>();
  /** Tail of the dictionary work of each (database, repo): one at a time. */
  private readonly flights = new Map<string, Promise<void>>();
  /** When each (database, repo) was last dumped, on the `tick` clock. */
  private readonly dumped = new Map<string, number>();
  private tick = 0;

  constructor(
    private readonly cache: DictionaryCache,
    private readonly transport: DictionaryTransport,
  ) {}

  private serial<T>(db: string, repo: string, work: () => Promise<T>): Promise<T> {
    const key = `${db}\0${repo}`;
    const result = (this.flights.get(key) ?? Promise.resolve()).then(work);
    const tail: Promise<void> = result.then(() => {}, () => {}).then(() => {
      if (this.flights.get(key) === tail) this.flights.delete(key);
    });
    this.flights.set(key, tail);
    return result;
  }

  private async dump(db: string, repo: string): Promise<void> {
    this.cache.applySnapshots([await this.control(() => this.transport.dump(db, repo))]);
    this.dumped.set(`${db}\0${repo}`, ++this.tick);
  }

  /**
   * A namer of `db` whose refreshes queue with this session's dictionary work;
   * `pins` are the dictionaries the ids it names belong to.
   */
  namer(db: string, pins?: Pins): ReplyNamer {
    return new ReplyNamer(db, this.cache, (repo) => this.serial(db, repo, () => this.dump(db, repo)), pins);
  }

  /**
   * @internal The namer of the pushes of subscription `op`, as
   * `subscribe(...)` builds it: data bin in, the push with field names out.
   * Not part of the public API.
   */
  pushNamer(db: string, op: object): (data: Uint8Array) => Promise<Rec> {
    const plan = planSubscribe(op);
    const reactive = plan.reactive === undefined ? [] : keyedReplyRepos(planBatch(plan.reactive));
    // The pushes belong to the dictionaries of the time they were asked for.
    const pins = this.pins(db, [...plan.repos, ...reactive]);
    return (data) => this.namer(db, pins).push(decodeSubscriptionData(data), plan);
  }

  /** The cached incarnations of `repos`. */
  pins(db: string, repos: Iterable<string>): Pins {
    const pins: Pins = new Map();
    for (const repo of repos) {
      const incarnation = this.cache.incarnationOf(db, repo);
      if (incarnation !== undefined) pins.set(repo, incarnation);
    }
    return pins;
  }

  /** What `req` declares when it is lowered now: its own scopes, else the cached ones. */
  private declared(req: Rec, db: string): Pins {
    const own = callerScopes(req);
    if (own === undefined) {
      const fenced = fencedRepo(req);
      return this.pins(db, fenced === undefined ? keyedRepos(req) : [fenced]);
    }
    const pins: Pins = new Map();
    for (const scope of own) {
      if (Array.isArray(scope)) pins.set(scope[0] as string, scope[1] as Uint8Array);
      else if (isRec(scope)) pins.set(scope['repo'] as string, scope['incarnation'] as Uint8Array);
    }
    return pins;
  }

  /** The control ops are the client's own: their refusal means the caller has no access to the names. */
  private async control<T>(op: () => Promise<T>): Promise<T> {
    try {
      return await op();
    } catch (error) {
      if (codeOf(error) === 'permission_denied') {
        throw Object.assign(
          new ShamirDbError('access_denied', dbFaultDetail('access_denied')),
          { unknownOutcome: false },
        );
      }
      if (error !== null && typeof error === 'object') {
        Object.assign(error, { unknownOutcome: false });
      }
      throw error;
    }
  }

  /** Repo -> every spelling this request needs (possibly none), and whether it can be lowered. */
  private wanted(req: Rec): {
    wanted: Map<string, ReadonlySet<string>>;
    writes: ReadonlyMap<string, ReadonlySet<string>>;
    subscriptions: ReadonlyMap<string, ReadonlySet<string>>;
    lowers: boolean;
  } {
    const op = req['op'];
    if (typeof req['db'] !== 'string' || (op !== 'execute' && op !== 'tx_execute' && !isFenced(op))) {
      return { wanted: new Map(), writes: new Map(), subscriptions: new Map(), lowers: true };
    }
    const collected = op === 'get_record' ? undefined : collectNames(req);
    const wanted = new Map<string, ReadonlySet<string>>(collected?.wanted ?? []);
    // A fenced read needs the scope of its one repo even without field names.
    const fenced = fencedRepo(req);
    if (fenced !== undefined && !wanted.has(fenced)) wanted.set(fenced, new Set());
    // The server attaches history metadata only under registered ids (§14).
    for (const repo of historyRepos(planBatch(req['batch']))) {
      wanted.set(repo, new Set([...(wanted.get(repo) ?? []), '_version', '_ts']));
    }
    return {
      wanted,
      writes: collected?.writes ?? new Map(),
      subscriptions: collected?.subscriptions ?? new Map(),
      lowers: collected?.lowers ?? true,
    };
  }

  /**
   * `req` lowered by the cache as it is, when nothing has to be learned for
   * it: its names are then translated once.
   */
  private lowerKnown(req: Rec): { op: string } | undefined {
    const op = req['op'];
    const db = req['db'];
    if (typeof db !== 'string' || (op !== 'execute' && op !== 'tx_execute' && op !== 'create_cursor')) {
      return undefined;
    }
    const queries = isRec(req['batch']) ? req['batch']['queries'] : undefined;
    const fenced = fencedRepo(req);
    const repos = fenced === undefined
      ? [...keyedRepos(req), ...(isRec(queries) ? collectReposDeep(queries as Record<string, Rec>) : [])]
      : [fenced];
    if (repos.some((repo) => this.cache.incarnationOf(db, repo) === undefined)) return undefined;
    const unregistered = (repo: string) =>
      ['_version', '_ts'].some((name) => this.cache.fieldMap(db, repo)?.getId(name) === undefined);
    if (op !== 'create_cursor' && historyRepos(planBatch(req['batch'])).some(unregistered)) return undefined;
    try {
      return lowerForWire(this.cache, req);
    } catch {
      // A name is missing, or the request is refused when it is sent.
      return undefined;
    }
  }

  /**
   * The newest dictionary of `(db, repo)`: the entries past the cached
   * watermark, or all of it when there is no entry to extend.
   */
  private async refresh(db: string, repo: string): Promise<void> {
    const incarnation = this.cache.incarnationOf(db, repo);
    const since = this.cache.watermarkOf(db, repo);
    if (incarnation !== undefined && since !== undefined && this.cache.isComplete(db, repo)) {
      try {
        const delta = await this.control(() => this.transport.dump(db, repo, { since, incarnation }));
        if (this.cache.applyDelta(delta)) {
          this.dumped.set(`${db}\0${repo}`, ++this.tick);
          return;
        }
      } catch (error) {
        // A repository created again may have fewer names than `since`.
        if (codeOf(error) !== 'invalid_request') throw error;
      }
    }
    await this.dump(db, repo);
  }

  /**
   * Repos to dump or touch before this request can be lowered; `declare` adds
   * every repo it reads, whose dictionary a refusal asked for.
   */
  private pending(req: Rec, declare: boolean): Pending[] {
    const db = req['db'] as string;
    const fenced = fencedRepo(req);
    const { wanted, writes, subscriptions, lowers } = this.wanted(req);
    const out: Pending[] = [];
    for (const [repo, names] of wanted) {
      if (names.size === 0 && repo !== fenced) continue;
      const map = this.cache.fieldMap(db, repo);
      const missing = [...names].filter((name) => map?.getId(name) === undefined).sort();
      if (this.cache.incarnationOf(db, repo) === undefined || missing.length > 0) {
        out.push([repo, missing, false, writes.get(repo), subscriptions.get(repo)]);
      }
    }
    const isUndeclared = (repo: string): boolean =>
      (wanted.get(repo)?.size ?? 0) === 0 && this.cache.incarnationOf(db, repo) === undefined;
    // A request that is refused when it is lowered needs nothing.
    const written = lowers ? writtenRepos(planBatch(req['batch'])) : new Set<string>();
    for (const repo of written) if (isUndeclared(repo)) out.push([repo, [], false, writes.get(repo), subscriptions.get(repo)]);
    if (declare) {
      for (const repo of keyedRepos(req)) if (isUndeclared(repo) && !written.has(repo)) out.push([repo, [], true]);
    }
    return out;
  }

  /**
   * Resolves to the spellings a read-only request has to treat as absent.
   * `since` is the clock when the request started.
   */
  private async learn(db: string, pending: Pending[], plan: BatchPlan, since: number): Promise<AbsentNames> {
    const absent = new Map<string, ReadonlySet<string>>();
    const { created, replaced } = newRepos(plan);
    for (const [repo, names, optional, writes] of pending) {
      if (replaced.has(repo)) {
        if (optional) continue;
        // The dictionary that is there now is that of the repository before.
        throw new ShamirDbError('invalid_request', `repository "${repo}" becomes another one in this batch, `
          + 'so its field names cannot be lowered yet: send what names them in a later batch');
      }
      await this.serial(db, repo, async () => {
        if (this.cache.incarnationOf(db, repo) === undefined) {
          try {
            await this.dump(db, repo);
          } catch (error) {
            if (optional && codeOf(error) !== undefined) return;
            if (!created.has(repo) || codeOf(error) === 'access_denied') throw error;
            throw new ShamirDbError('invalid_request', `repository "${repo}" is created by this batch, `
              + 'so its field names cannot be lowered yet: create it in an earlier batch');
          }
        }
        const unknown = () => names.filter((name) => this.cache.fieldMap(db, repo)?.getId(name) === undefined);
        let missing = unknown();
        if (missing.length === 0) return;
        if (missing.some((name) => !writes?.has(name))
          && !((this.dumped.get(`${db}\0${repo}`) ?? 0) > since)) {
          await this.refresh(db, repo);
          missing = unknown();
        }
        const incarnation = this.cache.incarnationOf(db, repo);
        const absentNames = missing.filter((name) => !writes?.has(name));
        if (absentNames.length > 0) absent.set(repo, new Set(absentNames));
        const touchNames = missing.filter((name) => writes?.has(name));
        if (touchNames.length === 0 || incarnation === undefined) return;
        const ids = await this.control(() => this.transport.touch(db, repo, touchNames, incarnation));
        const map = this.cache.fieldMap(db, repo);
        touchNames.forEach((name, i) => {
          const id = ids[i];
          if (id !== undefined) map?.insertEntry(name, id);
        });
      });
    }
    refuseAbsentSubscriptions(pending, absent);
    return absent;
  }

  /**
   * Stays synchronous up to `send` when nothing has to be learned. A batch in
   * which an operation has to stand alone and does not is refused. A request
   * refused for a stale or undeclared dictionary, or a transaction aborted for
   * it, is re-lowered and sent once more.
   */
  send(req: object, send: Send): Promise<Rec> {
    // The caller keeps its object and may change it while the request runs.
    const record = snapshotRequest(req) as Rec;
    // Before a name of the batch is registered.
    const misuse = soleOpMisuse(record['batch'], record['op'] === 'tx_execute');
    if (misuse !== undefined) return Promise.reject(new ShamirDbError('validation', misuse));
    // The abort or the refusal released a transaction on a replaced repository.
    const again = (first: () => Rec) => this.attempt(record, send, true).catch((error: unknown) => {
      if (codeOf(error) !== 'tx_not_found') throw error;
      return first();
    });
    return this.attempt(record, send, false).then(
      async (reply) => {
        const mismatch = abortedByDictionary(reply);
        if (mismatch === undefined || !(await this.stale(
          record,
          Object.assign(new ShamirDbError('dictionary_mismatch', dbFaultDetail('dictionary_mismatch')),
            mismatch.repo === undefined ? {} : { repo: mismatch.repo }),
        )) || mayOutliveAbort(record)) return reply;
        return again(() => reply);
      },
      async (error: unknown) => {
        if (!(await this.stale(record, error))) throw error;
        return again(() => {
          throw error;
        });
      },
    );
  }

  /** The scope table `req` is lowered with now, in slot order. */
  private slots(req: Rec, db: string): [string, Uint8Array][] {
    if (callerScopes(req) !== undefined) return [...this.declared(req, db)];
    const queries = isRec(req['batch']) ? req['batch']['queries'] : undefined;
    if (!isRec(queries)) return [];
    return [...collectReposDeep(queries as Record<string, Rec>)].flatMap((repo): [string, Uint8Array][] => {
      const incarnation = this.cache.incarnationOf(db, repo);
      return incarnation === undefined ? [] : [[repo, incarnation]];
    });
  }

  /** Name the field paths of refusals by the dictionaries `slots` declared. */
  private async nameFaults(db: string, slots: [string, Uint8Array][], faults: unknown): Promise<void> {
    if (!Array.isArray(faults)) return;
    for (const fault of faults as FieldFault[]) {
      if (fault.path === undefined || fault.repo === undefined) continue;
      const slot = slots[Number(fault.repo)];
      if (slot === undefined) continue;
      const fields = await this.namer(db, new Map([slot])).fields(slot[0], fault.path);
      if (fields !== undefined) fault.fields = fields;
    }
  }

  /**
   * A marked outer dictionary fence may retry any batch. A legacy unmarked
   * mismatch may retry only when the batch has no stored call; a fenced read's
   * `invalid_request` retries only after a dump shows a new incarnation.
   */
  private async stale(req: Rec, error: unknown): Promise<boolean> {
    const code = codeOf(error);
    const markedDictionaryFence = code === 'dictionary_mismatch' && dictionaryFenceRepo(error) !== undefined;
    const dictionaryRetry = code === 'dictionary_mismatch'
      && (markedDictionaryFence || !mayHaveWritten(req, 'dictionary_mismatch'));
    const fence = code === 'invalid_request' && isFenced(req['op']);
    if (!dictionaryRetry && !fence) return false;
    // A caller-owned scope is not changed after a dictionary refusal.
    if (!fence && callerScopes(req) !== undefined) return false;
    const db = req['db'] as string;
    const keyed = keyedRepos(req);
    let moved = false;
    for (const repo of new Set([...this.wanted(req).wanted.keys(), ...keyed])) {
      const before = this.cache.incarnationOf(db, repo);
      if (before === undefined) {
        // Nothing was declared for it: the retry learns it.
        moved ||= keyed.has(repo);
        continue;
      }
      if (fence) {
        // A failed dump leaves the Inc as it was: the refusal is returned.
        await this.serial(db, repo, () => this.dump(db, repo)).catch(() => {});
        const after = this.cache.incarnationOf(db, repo);
        moved ||= after !== undefined && after.some((byte, i) => byte !== before[i]);
      } else {
        this.cache.forget(db, repo);
        moved = true;
      }
    }
    return moved && (fence || dictionaryRetry);
  }

  private attempt(record: Rec, send: Send, declare: boolean): Promise<Rec> {
    const since = this.tick;
    let db = record['db'] as string;
    let pins: Pins | undefined;
    let pending: Pending[];
    let ready: { op: string } | undefined;
    let plan: BatchPlan | undefined;
    let cursor: AliasPlan | undefined;
    let point: AliasPlan | undefined;
    let retired: [string, string?][] = [];
    let replaced: ReadonlySet<string> = new Set();
    try {
      if (record['op'] === 'execute' || record['op'] === 'tx_execute') {
        plan = planBatch(record['batch']);
        retired = retiredRepos(db, plan);
        const repos = newRepos(plan);
        ({ replaced } = repos);
        // A repo of this batch cannot own what is cached under its name.
        for (const name of [...repos.created, ...replaced]) this.cache.forget(db, name);
      } else if (record['op'] === 'create_cursor' && isRec(record['query'])) {
        cursor = planRead(record['query']);
      } else if (record['op'] === 'get_record') {
        point = { op: 'from', request: {}, repo: String(record['repo']) };
      } else if (record['op'] === 'fetch_next') {
        const open = this.cursors.get(String(record['cursor_id']));
        if (open !== undefined) ({ db, plan: cursor, pins } = open);
      }
      ready = this.lowerKnown(record);
      pending = ready === undefined ? this.pending(record, declare) : [];
    } catch (err) {
      return Promise.reject(err);
    }
    if (record['op'] === 'cancel_cursor') this.cursors.delete(String(record['cursor_id']));
    let slots: [string, Uint8Array][] = [];
    // `send` lowers synchronously: what is cached now is what it declares.
    const dispatch = (absent: AbsentNames) => {
      // Another request may have learned the one that is there now.
      for (const name of replaced) this.cache.forget(db, name);
      pins ??= this.declared(record, db);
      if (plan !== undefined) {
        slots = this.slots(record, db);
      }
      return send(record, absent, ready);
    };
    const sent = pending.length === 0
      ? dispatch(new Map())
      : this.learn(db, pending, plan ?? new Map(), since).then(dispatch);
    const reply = plan === undefined ? sent : sent.catch(async (error: unknown) => {
      await this.nameFaults(db, slots, (error as { faults?: unknown } | null)?.faults);
      throw error;
    });
    if (plan === undefined && cursor === undefined && point === undefined) return reply;
    const named = reply.then(async (response) => {
      const namer = this.namer(db, pins);
      if (point !== undefined && response['kind'] === 'record') {
        response['record'] = await namer.record(point, response['record']);
      }
      if (plan !== undefined && isRec(response['response'])) {
        const batch = response['response'];
        const transaction = batch['transaction'];
        if (isRec(transaction)) await this.nameFaults(db, slots, transaction['faults']);
        await namer.batch(plan, batch['results']);
        const id = (record['batch'] as Rec)['id'];
        if (id !== undefined) batch['id'] = id;
      }
      if (cursor !== undefined && response['kind'] === 'cursor_page') {
        const page = response['page'];
        if (isRec(page)) await namer.result(cursor, page);
        const key = String(response['cursor_id']);
        if (response['has_more'] === false) this.cursors.delete(key);
        else this.cursors.set(key, { db, plan: cursor, pins: pins as Pins });
      }
      return response;
    });
    if (retired.length === 0) return named;
    // Whatever the outcome, the names of a dropped repo must not be reused.
    return named.finally(() => {
      for (const [database, repo] of retired) this.cache.forget(database, repo);
    });
  }
}
