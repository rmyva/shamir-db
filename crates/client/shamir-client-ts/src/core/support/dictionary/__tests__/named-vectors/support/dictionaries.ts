/** The fixed dictionaries of database `app`, and what a session needs of them. */

import { ShamirDbError } from '../../../../errors.js';
import { DictionaryCache, type DictionarySnapshot } from '../../../dictionary-cache.js';
import type { DictionaryTransport } from '../../../dictionary-execute.js';

/** `empty` shows what becomes of a name nobody has written. */
export type DictionaryName = 'full' | 'empty';

interface RepoDictionary {
  readonly incarnation: Uint8Array;
  readonly entries: readonly (readonly [id: bigint, name: string])[];
}

const filled = (byte: number): Uint8Array => new Uint8Array(16).fill(byte);

/** Ids of every width a storage key has; both repositories number a name differently. */
const DICTIONARIES: Readonly<Record<DictionaryName, Readonly<Record<string, RepoDictionary>>>> = {
  full: {
    main: {
      incarnation: filled(1),
      entries: [
        [1n, 'id'],
        [2n, 'name'],
        [3n, 'age'],
        [4n, 'email'],
        [5n, 'address'],
        [6n, 'tags'],
        [7n, 'total'],
        [8n, 'body'],
        [9n, '$ref'],
        [10n, '$i64'],
        [11n, '_version'],
        [12n, '_ts'],
        [13n, 'active'],
        [14n, 'score'],
        [15n, 'created_at'],
        [16n, '$query'],
        [17n, 'path'],
        [18n, '42'],
        [300n, 'city'],
        [70_000n, 'zip'],
        [1n << 33n, 'embedding'],
      ],
    },
    second: {
      incarnation: filled(2),
      entries: [
        [1n, 'age'],
        [2n, 'name'],
        [3n, 'city'],
        [4n, 'address'],
        [5n, 'email'],
        [6n, 'id'],
        [300n, 'total'],
      ],
    },
  },
  empty: {
    main: { incarnation: filled(3), entries: [] },
    second: { incarnation: filled(4), entries: [] },
  },
};

export const REPOS: readonly string[] = Object.keys(DICTIONARIES.full);

function repoOf(dictionary: DictionaryName, repo: string): RepoDictionary {
  const found = DICTIONARIES[dictionary][repo];
  if (found === undefined) throw new Error(`the corpus has no repository ${repo}: use one of ${REPOS.join(', ')}`);
  return found;
}

function snapshot(dictionary: DictionaryName, repo: string): DictionarySnapshot {
  const { incarnation, entries } = repoOf(dictionary, repo);
  return {
    database: 'app',
    repo,
    incarnation,
    watermark: entries.reduce((highest, [id]) => (id > highest ? id : highest), 0n),
    complete: true,
    entries: entries.map(([id, name]): [bigint, string] => [id, name]),
  };
}

export function cacheOf(dictionary: DictionaryName): DictionaryCache {
  const cache = new DictionaryCache();
  cache.applySnapshots(REPOS.map((repo) => snapshot(dictionary, repo)));
  return cache;
}

/** The server of a user who may read these dictionaries and register nothing. */
export function readOnlyServer(dictionary: DictionaryName): DictionaryTransport {
  return {
    dump: async (_db, repo) => snapshot(dictionary, repo),
    touch: async (_db, repo, names) => {
      throw new ShamirDbError('access_denied', `${repo} has no ${names.join(', ')} and nobody may add it`);
    },
  };
}

/** The dictionaries as the corpus has them: `{repo: {incarnation, fields: {id: name}}}`. */
export function dictionariesJson(): Record<string, unknown> {
  return Object.fromEntries(Object.entries(DICTIONARIES).map(([dictionary, repos]) => [
    dictionary,
    Object.fromEntries(Object.entries(repos).map(([repo, { incarnation, entries }]) => [
      repo,
      {
        incarnation: Buffer.from(incarnation).toString('hex'),
        fields: Object.fromEntries(entries.map(([id, name]) => [String(id), name])),
      },
    ])),
  ]));
}
