/** The names a request asks for, told by the client: whether it sends without them. */

import { ShamirDbError } from '../../../../errors.js';
import { DictionaryCache, DictionaryFieldError, type DictionarySnapshot } from '../../../dictionary-cache.js';
import { lowerForWire, type DictionaryTransport } from '../../../dictionary-execute.js';
import { NumericSession, wantedNames } from '../../../numeric/session.js';
import { planBatch, type AliasPlan, type BatchPlan } from '../../../numeric/request-plan.js';
import { encodeDbRequest } from '../../../../wire-dict/root/request.js';
import { REPOS } from './dictionaries.js';

/** Per repository of the scope table: names that may stay unknown, and names that have to exist. */
export type NamesOfRequest = Record<string, { read: string[]; write: string[] }>;

type Known = Map<string, Set<string>>;

/** A batch reply without results. */
export const noResults = (): Record<string, unknown> => ({ kind: 'batch', response: { results: {} } });

function namesIn(known: Known, repo: string): Set<string> {
  let names = known.get(repo);
  if (names === undefined) {
    names = new Set();
    known.set(repo, names);
  }
  return names;
}

function snapshotOf(known: Known, repo: string): DictionarySnapshot {
  const names = [...namesIn(known, repo)];
  return {
    database: 'app',
    repo,
    incarnation: new Uint8Array(16),
    watermark: BigInt(names.length),
    complete: true,
    entries: names.map((name, index): [bigint, string] => [BigInt(index + 1), name]),
  };
}

function cacheWith(known: Known): DictionaryCache {
  const cache = new DictionaryCache();
  cache.applySnapshots(REPOS.map((repo) => snapshotOf(known, repo)));
  return cache;
}

function scopeRepos(lowered: object): string[] {
  const { batch, scopes = batch?.scopes } = lowered as { batch?: { scopes?: unknown }; scopes?: unknown };
  if (!Array.isArray(scopes)) return [];
  return scopes.map((scope: unknown) => (Array.isArray(scope) ? String(scope[0]) : (scope as { repo: string }).repo));
}

function isHistory(alias: AliasPlan): boolean {
  const temporal = alias.request['temporal'];
  return alias.op === 'from' && alias.labels === undefined && typeof temporal === 'object' && temporal !== null
    && !Array.isArray(temporal) && (temporal as { kind?: unknown }).kind === 'history';
}

function historyRepos(plan: BatchPlan): string[] {
  return [...plan.values()].flatMap((alias) => [
    ...(isHistory(alias) ? [alias.repo] : []),
    ...(alias.body === undefined ? [] : historyRepos(alias.body)),
  ]);
}

function discoverNames(request: object): Known {
  const discovered: Known = new Map();
  for (const [repo, names] of wantedNames(request)) {
    names.forEach((name) => namesIn(discovered, repo).add(name));
  }
  const batch = (request as { batch?: unknown }).batch;
  for (const repo of historyRepos(planBatch(batch))) {
    namesIn(discovered, repo).add('_version').add('_ts');
  }
  return discovered;
}

/** Encode `request` for a server that registers every name into `known`; the declared repositories. */
export async function sendRegistering(request: object, known: Known = new Map()): Promise<string[]> {
  for (const [repo, names] of discoverNames(request)) {
    names.forEach((name) => namesIn(known, repo).add(name));
  }
  const cache = cacheWith(known);
  const server: DictionaryTransport = {
    dump: async (_db, repo) => snapshotOf(known, repo),
    touch: async (_db, repo, names) => names.map((name) => {
      const all = namesIn(known, repo).add(name);
      return BigInt([...all].indexOf(name) + 1);
    }),
  };
  const declared: string[] = [];
  await new NumericSession(cache, server).send(request, async (req, absent, ready) => {
    const lowered = ready ?? lowerForWire(cache, req, absent);
    encodeDbRequest(lowered as never);
    declared.push(...scopeRepos(lowered));
    return noResults();
  });
  return declared;
}

/** Why the request is not sent when only `known` exists and nobody may register; the refused names go to `denied`. */
async function refusal(request: object, known: Known, denied: Known): Promise<unknown> {
  const server: DictionaryTransport = {
    dump: async (_db, repo) => snapshotOf(known, repo),
    touch: async (_db, repo, names) => {
      names.forEach((name) => namesIn(denied, repo).add(name));
      throw new ShamirDbError('access_denied', 'nobody may register a name');
    },
  };
  try {
    await new NumericSession(cacheWith(known), server).send(request, async () => noResults());
    return undefined;
  } catch (error) {
    return error;
  }
}

export async function namesOfRequest(request: object): Promise<NamesOfRequest> {
  const asked: Known = new Map();
  const declared = await sendRegistering(request, asked);
  const written: Known = new Map();
  for (;;) {
    const denied: Known = new Map();
    const error = await refusal(request, written, denied);
    if (error === undefined) break;
    if (error instanceof DictionaryFieldError) {
      // Only this name has to exist, as in a subscription of a request that writes nothing.
      const { field } = error;
      const owners = [...asked].filter(([repo, names]) => names.has(field) && !namesIn(written, repo).has(field));
      const [owner] = owners;
      if (owner === undefined || owners.length > 1) {
        throw new Error(`give the case another field: two repositories have ${field}, one of them needs it`);
      }
      namesIn(written, owner[0]).add(field);
    } else if (error instanceof ShamirDbError && error.code === 'access_denied') {
      // Each operation registers its own names; those that only read may miss theirs.
      if (denied.size === 0) throw error;
      denied.forEach((names, repo) => names.forEach((name) => namesIn(written, repo).add(name)));
    } else {
      throw error;
    }
  }
  const repos = new Set([...declared, ...[...asked].filter(([, names]) => names.size > 0).map(([repo]) => repo)]);
  return Object.fromEntries([...repos].map((repo) => {
    const names = [...namesIn(asked, repo)].sort();
    const needed = namesIn(written, repo);
    return [repo, {
      read: names.filter((name) => !needed.has(name)),
      write: names.filter((name) => needed.has(name)),
    }];
  }));
}
