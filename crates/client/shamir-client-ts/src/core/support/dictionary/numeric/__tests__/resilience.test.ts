/** Stale and concurrent dictionaries, read-only misses, repos of the batch itself. */

import { describe, expect, it } from 'vitest';
import { DictionaryCache, NEVER_ISSUED_FIELD_ID } from '../../dictionary-cache.js';
import { ShamirDbError } from '../../../errors.js';
import { Query } from '../../../../builders/read/query.js';
import { filter } from '../../../../builders/read/filter.js';
import { del, insert, upsert } from '../../../../builders/write/write.js';
import { NumericSession } from '../session.js';
import { lowerForWire } from '../executor.js';
import { ReplyNamer } from '../name-reply.js';
import { cacheWith, execute, fakeServer, INC, snapshot } from './fixtures.js';

const OK = async () => ({ kind: 'batch', response: { results: {} } }) as Record<string, unknown>;
const read = execute({ r: Query.from('t').where(filter.eq('age', 1)).build() });
const write = execute({ w: { set: 't', key: { age: 1 }, value: { age: 1 } } });
const denied = () => {
  throw new ShamirDbError('access_denied', 'no write');
};

function scopeInc(req: object, cache: DictionaryCache): number {
  const lowered = lowerForWire(cache, req) as unknown as { batch: { scopes: [string, Uint8Array][] } };
  return lowered.batch.scopes[0]![1][0]!;
}

describe('stale dictionary', () => {
  it('dictionary_mismatch: forget, dump again and send exactly once more', async () => {
    const cache = cacheWith(['age']);
    const server = fakeServer(['age']);
    server.dump = async (_db, repo) => {
      server.log.push(`dump ${repo}`);
      return { ...snapshot(['age'], repo), incarnation: new Uint8Array(16).fill(9) };
    };
    const incs: number[] = [];
    await new NumericSession(cache, server).send(read, async (r) => {
      incs.push(scopeInc(r, cache));
      if (incs.length === 1) {
        throw Object.assign(new ShamirDbError('dictionary_mismatch', 'stale'), { repo: 0 });
      }
      return OK();
    });
    expect(incs).toEqual([7, 9]);
    expect(server.log).toEqual(['dump main']);
  });

  it('retries marked and legacy non-call dictionary refusals, but not other errors', async () => {
    for (const repo of [0, 2, undefined]) {
      let sent = 0;
      const session = new NumericSession(cacheWith(['age']), fakeServer(['age']));
      await expect(session.send(write, async () => {
        sent += 1;
        if (sent === 1) {
          const error = new ShamirDbError('dictionary_mismatch', 'outer fence');
          if (repo !== undefined) Object.assign(error, { repo });
          throw error;
        }
        return OK();
      })).resolves.toEqual(expect.objectContaining({ kind: 'batch' }));
      expect(sent).toBe(2);
    }
    for (const code of ['wal_outcome_unknown', 'invalid_request']) {
      let sent = 0;
      const session = new NumericSession(cacheWith(['age']), fakeServer(['age']));
      await expect(session.send(write, async () => {
        sent += 1;
        throw new ShamirDbError(code, 'no');
      })).rejects.toThrow(code);
      expect(sent).toBe(1);
    }
  });

  it('judges and resends what was sent, not what the caller made of it since', async () => {
    const written = () => ({ set: 't', key: { age: 1 }, value: { age: 1 } });
    const mixed = execute({ c: { call: 'report', repo: 'main' }, w: written() }) as {
      batch: { queries: Record<string, unknown> };
    };
    let sent = 0;
    await expect(new NumericSession(cacheWith(['age']), fakeServer(['age'])).send(mixed, async () => {
      sent += 1;
      // The caller takes the call away while the request is out.
      delete mixed.batch.queries['c'];
      throw new ShamirDbError('dictionary_mismatch', 'unmarked');
    })).rejects.toMatchObject({ code: 'dictionary_mismatch' });
    expect(sent).toBe(1);

    const value = { age: 1 };
    const changed = execute({ w: { set: 't', key: { age: 1 }, value } });
    const seen: unknown[] = [];
    await new NumericSession(cacheWith(['age']), fakeServer(['age'])).send(changed, async (r) => {
      seen.push((r as typeof changed & { batch: { queries: { w: { value: { age: number } } } } })
        .batch.queries.w.value.age);
      value.age = 2;
      if (seen.length === 1) {
        throw Object.assign(new ShamirDbError('dictionary_mismatch', 'outer fence'), { repo: 0 });
      }
      return OK();
    });
    expect(seen).toEqual([1, 1]);
  });

  it('a batch with a stored call is not replayed after an inner refusal', async () => {
    const cache = cacheWith(['age']);
    const batch = execute({ c: { call: 'report', repo: 'main' }, r: Query.from('t').where(filter.eq('age', 1)).build() });
    let sent = 0;
    await expect(new NumericSession(cache, fakeServer(['age'])).send(batch, async () => {
      sent += 1;
      throw new ShamirDbError('invalid_request', 'function inner dictionary refusal');
    })).rejects.toMatchObject({ code: 'invalid_request', retryable: false });
    expect(sent).toBe(1);
    expect(cache.incarnationOf('app', 'main')).toEqual(INC);
  });

  it('keeps an unmarked dictionary refusal for a stored call from replaying', async () => {
    const batch = execute({ c: { call: 'report', repo: 'main' } });
    let sent = 0;
    const session = new NumericSession(cacheWith(['age']), fakeServer(['age']));
    await expect(session.send(batch, async () => {
      sent += 1;
      throw new ShamirDbError('dictionary_mismatch', 'legacy refusal');
    })).rejects.toMatchObject({ code: 'dictionary_mismatch' });
    expect(sent).toBe(1);
  });

  it('an outer dictionary fence retries once even when the batch has a call', async () => {
    const cache = cacheWith(['age']);
    const server = fakeServer(['age']);
    server.dump = async (_db, repo) => {
      server.log.push(`dump ${repo}`);
      return { ...snapshot(['age'], repo), incarnation: new Uint8Array(16).fill(9) };
    };
    let sent = 0;
    await new NumericSession(cache, server).send(
      execute({ c: { call: 'report', repo: 'main' }, r: Query.from('t').where(filter.eq('age', 1)).build() }),
      async () => {
        sent += 1;
        if (sent === 1) {
          throw Object.assign(new ShamirDbError('dictionary_mismatch', 'outer scope fence'), { repo: 0 });
        }
        return OK();
      },
    );
    expect(sent).toBe(2);
  });

  it('a cursor refused by the scope fence retries only if the Inc moved', async () => {
    const cursor = { op: 'create_cursor', db: 'app', query: { from: 'items' }, page_size: 1 };
    for (const [fill, sends] of [[9, 2], [7, 1]] as const) {
      const server = fakeServer([]);
      server.dump = async (_db, repo) => ({ ...snapshot([], repo), incarnation: new Uint8Array(16).fill(fill) });
      let sent = 0;
      await new NumericSession(cacheWith([]), server).send(cursor, async () => {
        sent += 1;
        if (sent === 1) throw new ShamirDbError('invalid_request', 'fence');
        return { kind: 'cursor_closed' };
      }).catch(() => {});
      expect(sent).toBe(sends);
    }
  });

  it('dropping or re-creating a repository forgets its dictionary', async () => {
    for (const ddl of [{ drop_repo: 'main' }, { create_repo: 'main' }, { drop_db: 'app' }]) {
      const cache = cacheWith(['age']);
      await new NumericSession(cache, fakeServer()).send(execute({ d: ddl }), OK);
      expect(cache.incarnationOf('app', 'main')).toBeUndefined();
    }
  });
});

describe('concurrent cold requests', () => {
  it('share one dump and neither loses its touched names', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const slow = <A extends unknown[], R>(f: (...args: A) => Promise<R>) => async (...args: A) => {
      await new Promise((resolve) => setTimeout(resolve, 5));
      return f(...args);
    };
    server.dump = slow(server.dump.bind(server));
    server.touch = slow(server.touch.bind(server));
    const session = new NumericSession(cache, server);
    const send = async (r: object) => {
      lowerForWire(cache, r);
      return OK();
    };
    const firstWrite = execute({ w: insert('t', { age: 1 }) });
    const otherWrite = execute({ w: insert('t', { name: 'x' }) });
    await Promise.all([session.send(firstWrite, send), session.send(otherWrite, send)]);
    expect(server.log).toEqual(['dump main', 'touch main age', 'touch main name']);
  });

  it('share one dump and preserve concurrent cold read misses as absent', async () => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const slow = <A extends unknown[], R>(f: (...args: A) => Promise<R>) => async (...args: A) => {
      await new Promise((resolve) => setTimeout(resolve, 5));
      return f(...args);
    };
    server.dump = slow(server.dump.bind(server));
    server.touch = slow(server.touch.bind(server));
    const session = new NumericSession(cache, server);
    const absent = new Map<string, ReadonlySet<string>>();
    const send = async (r: object, names: ReadonlyMap<string, ReadonlySet<string>>) => {
      names.forEach((fields, repo) => absent.set(repo, new Set([...(absent.get(repo) ?? []), ...fields])));
      lowerForWire(cache, r, names);
      return OK();
    };
    const other = execute({ r: Query.from('t').where(filter.eq('name', 'x')).build() });
    await Promise.all([session.send(read, send), session.send(other, send)]);
    expect(server.log).toEqual(['dump main']);
    expect(absent.get('main')).toEqual(new Set(['age', 'name']));
  });
});

describe('a read-only user', () => {
  it('a never-written filter field matches nothing instead of access_denied', async () => {
    const cache = cacheWith([]);
    const server = fakeServer();
    server.touch = async () => denied();
    let field: unknown;
    await new NumericSession(cache, server).send(read, async (r, absent) => {
      const lowered = lowerForWire(cache, r, absent) as unknown as { batch: { queries: any } };
      field = lowered.batch.queries['0'].op.where.field;
      return OK();
    });
    expect(JSON.stringify(field, (_k, v) => (typeof v === 'bigint' ? String(v) : v)))
      .toContain(String(NEVER_ISSUED_FIELD_ID));
    // Nothing is cached for the absent name: a later writer may register it.
    expect(cache.fieldMap('app', 'main')?.getId('age')).toBeUndefined();
  });

  it('a write is still denied', async () => {
    const server = fakeServer();
    server.touch = async () => denied();
    await expect(new NumericSession(cacheWith([]), server).send(write, OK)).rejects.toThrow('access_denied');
  });
});

describe('a repository created by the same batch', () => {
  const batch = execute({
    r: { create_repo: 'logs' },
    w: { set: ['logs', 't'], key: { id: 1 }, value: { id: 1 } },
  });

  it('is refused with a clear error when names need its dictionary', async () => {
    const server = fakeServer();
    server.dump = async () => {
      throw new ShamirDbError('internal', 'Repository not found');
    };
    await expect(new NumericSession(new DictionaryCache(), server).send(batch, OK))
      .rejects.toThrow(/"logs" is created by this batch/);
  });

  it('works when it already exists (if_not_exists)', async () => {
    const server = fakeServer();
    await new NumericSession(new DictionaryCache(), server).send(batch, OK);
    expect(server.log).toEqual(['dump logs', 'touch logs id']);
  });
});

describe('a repository that becomes another one in the batch', () => {
  const renamed = {
    d: { drop_repo: 'b', cascade: true },
    r: { rename_repo: 'a', to: 'b' },
  };
  const scopes = (req: object, cache: DictionaryCache): unknown =>
    (lowerForWire(cache, req) as unknown as { batch: { scopes?: unknown } }).batch.scopes;

  it.each<[what: string, queries: Record<string, unknown>]>([
    ['renamed to its name', renamed],
    ['dropped and created again', { d: { drop_repo: 'b' }, r: { create_repo: 'b' } }],
    ['renamed in a nested body', { n: { batch: { id: 1, queries: renamed } } }],
  ])('declares nothing of the one that is there now: %s', async (_, queries) => {
    const cache = cacheWith(['age'], 'b');
    const server = fakeServer(['age']);
    let declared: unknown = 'not sent';
    await new NumericSession(cache, server).send(
      execute({ ...queries, t: { create_table: 'notes', repo: 'b' } }),
      async (req) => {
        declared = scopes(req, cache);
        return OK();
      },
    );
    expect(declared).toBeUndefined();
    expect(server.log).toEqual([]);
  });

  it('refuses names of it before anything is sent', async () => {
    const server = fakeServer(['age']);
    const write = insert('notes', { age: 1 }, { repo: 'b' });
    await expect(new NumericSession(cacheWith(['age'], 'b'), server).send(execute({ ...renamed, w: write }), OK))
      .rejects.toThrow(/"b" becomes another one in this batch/);
    expect(server.log).toEqual([]);
  });
});

describe('a write that names no field', () => {
  it.each<[what: string, write: object]>([
    ['an empty record', insert('t', {})],
    ['a record that is an expression', insert('t', filter.param('row'))],
    ['an empty key and value', upsert('t', {}, {})],
    ['a condition without a field', del('t', filter.and([]))],
  ])('asks for the dictionary all the same: %s', async (_, write) => {
    const cache = new DictionaryCache();
    const server = fakeServer();
    const body = { id: 1, queries: { w: write } };
    let declared: unknown;
    await new NumericSession(cache, server).send(
      execute({ n: { batch: body, bind: { row: 1 } } }),
      async (req) => {
        declared = (lowerForWire(cache, req) as unknown as { batch: { scopes: unknown[] } }).batch.scopes;
        return OK();
      },
    );
    expect(server.log).toEqual(['dump main']);
    expect(declared).toHaveLength(1);
  });

  it('a read without names asks for nothing', async () => {
    const server = fakeServer();
    await new NumericSession(new DictionaryCache(), server).send(execute({ r: Query.from('t').build() }), OK);
    expect(server.log).toEqual([]);
  });
});

describe('a host transport with its own ShamirDbError class', () => {
  // What the Node package throws: the same name and code, another prototype.
  const hostError = (code: string) => Object.assign(new Error(code), { name: 'ShamirDbError', code });

  it('is retried on dictionary_mismatch', async () => {
    let sent = 0;
    await new NumericSession(cacheWith(['age']), fakeServer(['age'])).send(read, async () => {
      sent += 1;
      const error = hostError('dictionary_mismatch');
      if (sent === 1) Object.assign(error, { repo: 0 });
      throw error;
    }).catch(() => {});
    expect(sent).toBe(2);
  });

  it('retries a legacy unmarked Node error for a write without a call', async () => {
    let sent = 0;
    const session = new NumericSession(cacheWith(['age']), fakeServer(['age']));
    await expect(session.send(write, async () => {
      sent += 1;
      if (sent === 1) throw hostError('dictionary_mismatch');
      return OK();
    })).resolves.toEqual(expect.objectContaining({ kind: 'batch' }));
    expect(sent).toBe(2);
  });

  it('keeps a read of a never-written field working without Write', async () => {
    const server = fakeServer();
    server.touch = async () => {
      throw hostError('access_denied');
    };
    let absent: ReadonlySet<string> | undefined;
    await new NumericSession(cacheWith([]), server).send(read, async (_r, missing) => {
      absent = missing.get('main');
      return OK();
    });
    expect([...(absent ?? [])]).toEqual(['age']);
  });
});

describe('member names chosen by the server', () => {
  type Transform = (repo: string, raw: unknown) => Promise<Record<string, unknown>>;

  // A service payload and a schema rule are rebuilt member by member; a plain
  // assignment of `__proto__` would replace the prototype of the copy.
  it('__proto__ stays an own member of a service payload and of a schema rule', async () => {
    const namer = new ReplyNamer('app', cacheWith(['age']), async () => {}) as unknown as {
      service: Transform;
    };
    const hostile = (): unknown => JSON.parse('{"__proto__": {"polluted": true}}');
    const { schema } = await namer.service('main', { schema: [hostile()] });
    for (const out of [await namer.service('main', hostile()), (schema as Record<string, unknown>[])[0]!]) {
      expect(Object.getPrototypeOf(out)).toBe(Object.prototype);
      expect(Object.keys(out)).toEqual(['__proto__']);
      expect(out['polluted']).toBeUndefined();
    }
  });
});
