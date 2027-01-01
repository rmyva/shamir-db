/** Shared helpers of the numeric-seam tests (no server). */

import { DictionaryCache } from '../../dictionary-cache.js';
import { prepareDictionaryRequest, type DictionaryTransport } from '../../dictionary-execute.js';
import { lowerDbRequest } from '../../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { decodeDbRequest, encodeDbRequest } from '../../../wire-dict/root/request.js';

export const INC = new Uint8Array(16).fill(7);

/** `main` of db `app`, fields numbered from 1 in the given order. */
export function cacheWith(names: readonly string[], repo = 'main'): DictionaryCache {
  const cache = new DictionaryCache();
  cache.applySnapshots([snapshot(names, repo)]);
  return cache;
}

export function snapshot(names: readonly string[], repo = 'main') {
  return {
    database: 'app',
    repo,
    incarnation: INC,
    watermark: BigInt(names.length),
    complete: true,
    entries: names.map((name, i) => [BigInt(i + 1), name] as [bigint, string]),
  };
}

/** A server dictionary: dump returns what was touched so far. */
export function fakeServer(initial: readonly string[] = []): DictionaryTransport & { log: string[] } {
  const names = [...initial];
  const log: string[] = [];
  return {
    log,
    async dump(_db, repo) {
      log.push(`dump ${repo}`);
      return snapshot(names, repo);
    },
    async touch(_db, repo, wanted) {
      log.push(`touch ${repo} ${wanted.join(',')}`);
      return wanted.map((name) => {
        if (!names.includes(name)) names.push(name);
        return BigInt(names.indexOf(name) + 1);
      });
    },
  };
}

/** Lower and encode one public request exactly as the send path does. */
export function encode(
  req: object,
  cache: DictionaryCache,
  absent?: ReadonlyMap<string, ReadonlySet<string>>,
): Uint8Array {
  const prepared = prepareDictionaryRequest(req, cache, () => 'app', absent);
  return encodeDbRequest(lowerDbRequest(prepared.request as { op: string }, prepared.ctx) as never);
}

export function wire(
  req: object,
  cache: DictionaryCache,
  absent?: ReadonlyMap<string, ReadonlySet<string>>,
): Record<string, any> {
  return decodeDbRequest(encode(req, cache, absent)) as Record<string, any>;
}

export function execute(queries: Record<string, unknown>, id: unknown = 1): object {
  return { op: 'execute', query_version: 5, db: 'app', batch: { id, queries } };
}
