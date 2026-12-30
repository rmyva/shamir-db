/**
 * Dictionary delivery cache (FK1-D §4, task #2333): the TS mirror of the
 * Rust reference `crates/client/shamir-client/src/interner_cache/
 * dictionary_cache.rs`.
 *
 * The `auth_ok` positional array carries an optional trailing `dictionaries`
 * member — one `{0:database, 1:repo, 2:Inc BIN16, 3:W, 4:complete,
 * 5:[[F,name]…]}` snapshot per authorized repo. `DictionaryCache` mirrors
 * those snapshots into per-repo `FieldMap`s keyed `(database, repo)`:
 * - a fresh authorization REPLACES each entry wholesale — no merge with a
 *   stale cache, both directions die with the replaced map;
 * - `complete=false` records the Inc under an EMPTY, NOT-populated map (the
 *   client bootstraps that repo with control op 60 before lowering);
 * - a stale Inc is never merged: replacement is unconditional, so the only
 *   Inc a caller can observe is the last delivered one.
 *
 * `RepoDictionaryScope` is the per-repo lowering scope the numeric dial
 * bridge consumes (the TS mirror of the Rust builder's `RepoDictionaryScope`):
 * it lowers spellings through the delivered map, projects the exact
 * `[repo, Inc]` scope pair (never a placeholder) and applies ONE op-61
 * touch sparsely (never raising the delivered watermark).
 *
 * PLATFORM-AGNOSTIC.
 */

import { FieldMap } from './field-map.js';

/** One delivered per-repo dictionary snapshot (decoded auth_ok tail). */
export interface DictionarySnapshot {
  database: string;
  repo: string;
  /** `Inc` — the exact 16-byte BIN the server delivered. */
  incarnation: Uint8Array;
  /** Contiguous watermark `W` within this Inc. */
  watermark: bigint;
  /** `false` ⇒ entries omitted; bootstrap that repo via op 60. */
  complete: boolean;
  /** `[F, name]` pairs, ascending by `F`; empty when `!complete`. */
  entries: [bigint, string][];
}

/** Typed lowering failure: a field spelling that stayed unresolved after
 * the single op-61 touch retry (FK1-D §2 fail-closed rule). Names the
 * spelling; never a bare `Error` at the call site. */
export class DictionaryFieldError extends Error {
  readonly code = 'unknown_field';
  readonly field: string;

  constructor(field: string, message?: string) {
    super(message ?? `field '${field}' is not in the delivered dictionary (op-61 touch retried once, still unresolved)`);
    this.name = 'DictionaryFieldError';
    this.field = field;
  }
}

/**
 * The interner issues ids from 1 upwards, so no record carries this one.
 * Further unknown names of a repository count down from it: one id for two
 * names would be one column or key twice, which the server refuses.
 */
export const NEVER_ISSUED_FIELD_ID = 0xffff_ffff_ffff_ffffn;

/** Bound on the refused names one repository remembers. */
const MAX_REFUSED_NAMES = 1024;

/** One per-repo cache entry (private shape). */
interface RepoEntry {
  incarnation: Uint8Array;
  watermark: bigint;
  complete: boolean;
  map: FieldMap;
  /** Names the server refused to register, until the dictionary moves. */
  refused: Set<string>;
}

function cacheKey(database: string, repo: string): string {
  // db and repo names are restricted to alphanumeric + underscore server-side,
  // so '\0' cannot appear in either component (same key rule as
  // InternerCacheRegistry).
  return `${database}\0${repo}`;
}

/**
 * Registry of dictionaries delivered at authorization, keyed
 * `(database, repo)`. A missing entry means "no dictionary delivered for
 * this repo" — the caller must bootstrap that repo via op 60 before
 * lowering.
 *
 * Primary export of this module.
 */
export class DictionaryCache {
  private readonly entries = new Map<string, RepoEntry>();

  /**
   * Apply the snapshots delivered with one authorization (FK1-D §4).
   *
   * Each snapshot is validated (`complete=false ⇒ entries` empty) and the
   * whole entry is built before the registry entry is replaced, so a reader
   * either sees the previous dictionary or the complete new one. Replacement
   * is unconditional — a fresh authorization supersedes any stale cache and
   * a changed Inc naturally discards the old map.
   */
  applySnapshots(snapshots: readonly DictionarySnapshot[]): void {
    for (const snapshot of snapshots) {
      if (!snapshot.complete && snapshot.entries.length > 0) {
        throw new Error(
          `auth_ok.dictionaries: incomplete snapshot for repo '${snapshot.repo}' carries entries`,
        );
      }
      if (snapshot.incarnation.length !== 16) {
        throw new Error(
          `auth_ok.dictionaries: snapshot for repo '${snapshot.repo}' has a non-16-byte Inc`,
        );
      }
      const map = new FieldMap();
      for (const [id, name] of snapshot.entries) {
        map.insertEntry(name, BigInt(id));
      }
      this.entries.set(cacheKey(snapshot.database, snapshot.repo), {
        incarnation: snapshot.incarnation,
        watermark: BigInt(snapshot.watermark),
        complete: snapshot.complete,
        map,
        refused: new Set(),
      });
    }
  }

  /**
   * Merge a delta dump into a complete entry of the same Inc. `false` when the
   * cache holds no such entry: the caller has to dump the whole dictionary.
   */
  applyDelta(delta: DictionarySnapshot): boolean {
    const entry = this.entries.get(cacheKey(delta.database, delta.repo));
    if (entry === undefined || !entry.complete
      || entry.incarnation.some((byte, i) => byte !== delta.incarnation[i])) return false;
    for (const [id, name] of delta.entries) entry.map.insertEntry(name, BigInt(id));
    const watermark = BigInt(delta.watermark);
    if (watermark > entry.watermark) {
      entry.watermark = watermark;
      entry.refused.clear();
    }
    return true;
  }

  /** Whether registering `name` was refused and the dictionary has not moved since. */
  isRefused(database: string, repo: string, name: string): boolean {
    return this.entries.get(cacheKey(database, repo))?.refused.has(name) ?? false;
  }

  noteRefused(database: string, repo: string, names: readonly string[]): void {
    const refused = this.entries.get(cacheKey(database, repo))?.refused;
    if (refused === undefined) return;
    if (refused.size >= MAX_REFUSED_NAMES) refused.clear();
    for (const name of names) refused.add(name);
  }

  /** Drop the cached dictionaries of one repo, or of a whole database. */
  forget(database: string, repo?: string): void {
    for (const key of [...this.entries.keys()]) {
      if (repo === undefined ? key.startsWith(cacheKey(database, '')) : key === cacheKey(database, repo)) {
        this.entries.delete(key);
      }
    }
  }

  /** The delivered Inc of `(database, repo)`, or `undefined`. */
  incarnationOf(database: string, repo: string): Uint8Array | undefined {
    return this.entries.get(cacheKey(database, repo))?.incarnation;
  }

  /** The delivered watermark `W` of `(database, repo)`, or `undefined`. */
  watermarkOf(database: string, repo: string): bigint | undefined {
    return this.entries.get(cacheKey(database, repo))?.watermark;
  }

  /** True when the repo was delivered `complete=true` (populated). */
  isComplete(database: string, repo: string): boolean {
    return this.entries.get(cacheKey(database, repo))?.complete ?? false;
  }

  /** The name↔id mirror of `(database, repo)`, or `undefined`. */
  fieldMap(database: string, repo: string): FieldMap | undefined {
    return this.entries.get(cacheKey(database, repo))?.map;
  }

  /** Every cached key as `[database, repo]` pairs (diagnostics/tests). */
  repos(): [string, string][] {
    const out: [string, string][] = [];
    for (const key of this.entries.keys()) {
      const split = key.indexOf('\0');
      out.push([key.slice(0, split), key.slice(split + 1)]);
    }
    return out;
  }
}

/**
 * The bridge's lowering scope for ONE repo: lowers field spellings through
 * the delivered map, projects the exact `[repo, Inc]` scope pair and applies
 * ONE op-61 touch (sparse, never raising the delivered watermark).
 *
 * `touch` is a synchronous hook the caller supplies (the op-61 roundtrip
 * wrapped by the session layer) — builders never touch implicitly without
 * one; a missing hook turns every miss into a `DictionaryFieldError`.
 */
export class RepoDictionaryScope {
  private readonly cache: DictionaryCache;
  private readonly database: string;
  readonly repoName: string;
  private readonly touchHook:
    | ((names: readonly string[]) => ReadonlyMap<string, bigint>)
    | undefined;

  /** Spellings a read-only request may not register: they match nothing. */
  private readonly absent: ReadonlyMap<string, bigint>;

  constructor(
    cache: DictionaryCache,
    database: string,
    repo: string,
    touch?: (names: readonly string[]) => ReadonlyMap<string, bigint>,
    absent?: ReadonlySet<string>,
  ) {
    this.absent = new Map([...(absent ?? [])].map((name, index) => [name, NEVER_ISSUED_FIELD_ID - BigInt(index)]));
    this.cache = cache;
    this.database = database;
    this.repoName = repo;
    this.touchHook = touch;
  }

  /** The repo this scope lowers against. */
  repo(): string {
    return this.repoName;
  }

  /** The delivered Inc of this repo; refuses when nothing was delivered
   * (the bridge scope table is never a placeholder — bootstrap via op 60). */
  incarnation(): Uint8Array {
    const inc = this.cache.incarnationOf(this.database, this.repoName);
    if (inc === undefined) {
      throw new Error(
        `repo '${this.repoName}' has no delivered dictionary (bootstrap via op 60 before lowering)`,
      );
    }
    return inc;
  }

  /** The delivered watermark of this repo. */
  watermark(): bigint | undefined {
    return this.cache.watermarkOf(this.database, this.repoName);
  }

  /** The FieldId of `name`, or `undefined` when not cached. */
  field(name: string): bigint | undefined {
    const id = this.cache.fieldMap(this.database, this.repoName)?.getId(name);
    return id ?? this.absent.get(name);
  }

  /** The names from `names` not yet cached (order-preserving, deduped). */
  missing(names: readonly string[]): string[] {
    const map = this.cache.fieldMap(this.database, this.repoName);
    const seen = new Set<string>();
    const out: string[] = [];
    for (const name of names) {
      if (seen.has(name)) continue;
      seen.add(name);
      if (map?.getId(name) === undefined) out.push(name);
    }
    return out;
  }

  /**
   * One op-61 touch: asks the hook for `names` and merges the reply SPARSELY
   * into the delivered map. Sparse pairs never raise the delivered watermark
   * (FK1-D §2) — `watermark()` stays the authorization value; the reply's
   * `(name, id)` pairs are added idempotently (first mapping wins, matching
   * the monotonic `FieldMap` contract).
   */
  touch(names: readonly string[]): ReadonlyMap<string, bigint> {
    if (names.length === 0) return new Map();
    if (this.touchHook === undefined) {
      throw new DictionaryFieldError(names[0] as string);
    }
    const reply = this.touchHook(names);
    if (this.cache.fieldMap(this.database, this.repoName) === undefined) {
      // No dictionary was delivered for this repo: bootstrap it via op 60
      // first (FK1-D §1) — a touch cannot populate an undelivered repo.
      throw new DictionaryFieldError(names[0] as string);
    }
    const map = this.cache.fieldMap(this.database, this.repoName) as FieldMap;
    for (const [name, id] of reply) {
      map.insertEntry(name, BigInt(id));
    }
    return reply;
  }
}
