import { NumericSession, wantedNames } from '../../session.js';
import { DictionaryCache } from '../../../dictionary-cache.js';
import { encode, snapshot, fakeServer } from '../fixtures.js';
import { decodeDbReply, deriveGrantExpectations } from '../../../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { tag } from './tags.js';

export type NamedCase = {
  name: string;
  covers: readonly string[];
  request: () => object;
  dictionary?: 'full' | 'empty';
};

type RepoNames = Map<string, Set<string>>;
type DictionarySnapshot = ReturnType<typeof snapshot>;

const baseFields = ['age', 'name'] as const;
const fullFields = new Map<string, string[]>();
const emptyNames = new Map<string, string[]>();
const EMPTY_INCARNATIONS: Record<string, Uint8Array> = {
  main: new Uint8Array(16).fill(3),
  second: new Uint8Array(16).fill(4),
};
const FULL_INCARNATIONS: Record<string, Uint8Array> = {
  main: new Uint8Array(16).fill(1),
  second: new Uint8Array(16).fill(2),
};

const emptyServer = fakeServer();
emptyServer.touch = async (_db, repo, wanted) => {
  const names = emptyNames.get(repo) ?? [];
  emptyNames.set(repo, names);
  return wanted.map((name) => {
    let index = names.indexOf(name);
    if (index < 0) {
      names.push(name);
      index = names.length - 1;
    }
    return BigInt(index + 1);
  });
};
emptyServer.dump = async (_db, repo) => snapshot(emptyNames.get(repo) ?? [], repo);

function namesByRepo(request: object): RepoNames {
  return new Map([...wantedNames(request)].map(([repo, names]) => [repo, new Set(names)]));
}

function withIncarnation(repo: string, names: readonly string[], incarnation: Uint8Array): DictionarySnapshot {
  return { ...snapshot(names, repo), incarnation: new Uint8Array(incarnation) };
}

function dictionaryShape(names: readonly string[], incarnation: Uint8Array): Record<string, unknown> {
  const entries = names.map((name, index) => [String(index + 1), name]);
  return {
    incarnation: Buffer.from(incarnation).toString('hex'),
    watermark: String(names.length),
    complete: true,
    fields: Object.fromEntries(entries),
  };
}

function requestNameShape(byRepo: RepoNames, written: Map<string, string[]>): Record<string, { read: string[]; write: string[] }> {
  return Object.fromEntries([...byRepo].map(([repo, names]) => {
    const write = new Set(written.get(repo) ?? []);
    return [repo, {
      read: [...names].filter((name) => !write.has(name)).sort(),
      write: [...write].sort(),
    }];
  }));
}

export const dictionaries: Record<'full' | 'empty', Record<string, unknown>> = {
  full: {},
  empty: {},
};

export function initDictionary(cases: readonly NamedCase[]): void {
  const wanted = new Map<string, Set<string>>();
  for (const testCase of cases) {
    for (const [repo, names] of namesByRepo(testCase.request())) {
      let repoNames = wanted.get(repo);
      if (repoNames === undefined) {
        repoNames = new Set(baseFields);
        wanted.set(repo, repoNames);
      }
      for (const name of names) repoNames.add(name);
    }
  }

  fullFields.clear();
  for (const repo of ['main', 'second']) {
    const names = [...(wanted.get(repo) ?? new Set(baseFields))];
    const known = new Set<string>(baseFields);
    const extras = names.filter((name) => !known.has(name)).sort();
    fullFields.set(repo, [...baseFields, ...extras]);
  }

  const full = Object.fromEntries(['main', 'second'].map((repo) => {
    const names = fullFields.get(repo) ?? [...baseFields];
    return [repo, dictionaryShape(names, FULL_INCARNATIONS[repo]!)];
  }));
  const empty = Object.fromEntries(['main', 'second'].map((repo) => [
    repo,
    dictionaryShape([], EMPTY_INCARNATIONS[repo]!),
  ]));
  dictionaries.full = full;
  dictionaries.empty = empty;
  emptyNames.clear();
}

function cacheFor(mode: 'full' | 'empty'): DictionaryCache {
  const cache = new DictionaryCache();
  const incarnations = mode === 'full' ? FULL_INCARNATIONS : EMPTY_INCARNATIONS;
  const repos = ['main', 'second'];
  cache.applySnapshots(repos.map((repo) => withIncarnation(
    repo,
    mode === 'full' ? fullFields.get(repo) ?? [...baseFields] : [],
    incarnations[repo]!,
  )));
  return cache;
}

export async function buildRow(c: NamedCase, reply?: () => object): Promise<Record<string, unknown>[]> {
  const mode = c.dictionary ?? 'full';
  const request = c.request();
  emptyNames.clear();
  await new NumericSession(cacheFor('empty'), emptyServer).send(request, async () => ({
    kind: 'batch',
    response: { results: {} },
  }));
  const written = new Map(emptyNames);
  emptyNames.clear();

  const cache = cacheFor(mode);
  const server = mode === 'empty' ? emptyServer : fakeServer(fullFields.get('main') ?? [...baseFields]);
  const session = new NumericSession(cache, server);
  const byRepo = namesByRepo(request);
  let hex = '';
  let replyHex: string | undefined;

  const response = await session.send(request, async (wireRequest) => {
    hex = Buffer.from(encode(wireRequest, cache)).toString('hex');
    if (reply === undefined) return { kind: 'batch', response: { results: {} } };
    const replyValue = reply();
    if (!(replyValue instanceof Uint8Array)) throw new TypeError('named reply plans must return encoded bytes');
    replyHex = Buffer.from(replyValue).toString('hex');
    return decodeDbReply(replyValue, deriveGrantExpectations((wireRequest as { batch: object }).batch));
  });

  const rows: Record<string, unknown>[] = [{
    name: c.name,
    kind: 'request',
    db: 'app',
    dictionary: mode,
    named: tag(request),
    hex,
    names: requestNameShape(byRepo, written),
  }];
  if (replyHex !== undefined) {
    rows.push({
      name: c.name,
      kind: 'reply',
      db: 'app',
      dictionary: mode,
      named: tag(response as Record<string, unknown>),
      hex: replyHex,
      names: {},
      covers: ['reply:batch'],
    });
  }
  return rows;
}
