/**
 * Public-path numeric dial tests (task #470): both public TypeScript
 * clients driven with a fake socket — no live server. Every grant,
 * refusal and unsubscribe echo is read BY NAME from the shared lane-1
 * Rust vectors (`numeric_vectors.json`, the same file the Rust
 * `vector_tests.rs` asserts); only the structural Batch/QueryResult
 * carriers are composed programmatically around them.
 *
 * Each test names the OLD behavior it fails: before the numeric dial the
 * public clients could not originate a numeric request at all (named
 * bytes only), a numeric reply hit the generic decode's string-`kind`
 * guard, `runLive` counted grants only against an expectation derived
 * AFTER the send (so a lookalike at a non-subscription alias was not
 * excluded), ids lost their exact u64 width, and a legacy named grant of
 * a default-off server was silently accepted as a grant-shaped value.
 * default_named_request_bytes_unchanged is retained only as a legacy register marker.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { encode } from '../../core/protocol/framing.js';
import { StrictReader, type WireValue } from '../../core/support/wire-dict/primitives/reader.js';
import { WireWriter } from '../../core/support/wire-dict/primitives/writer.js';
import { decodeDbRequest } from '../../core/support/wire-dict/root/request.js';
import { decodeDbResponse, encodeDbResponse } from '../../core/support/wire-dict/root/response.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../core/protocol/scram.js';
import { decodeProofRequestFrame } from '../../session-wire/proof.js';
import {
  openFakeSessionClient,
  waitFor,
  type FakePeerSocket,
} from './session-wire/session-peer.js';
import { numericResponseEnvelope } from '../../core/support/wire-dict/__tests__/numeric-envelope.js';
import { Batch } from '../../core/builders/write/batch.js';
import { subscribe, unsubscribeOp } from '../../core/builders/stream/subscribe.js';
import { Query } from '../../core/builders/read/query.js';
import { filter } from '../../core/builders/read/filter.js';
import { insert, update, upsert, del } from '../../core/builders/write/write.js';
import { type DictionarySnapshot } from '../../core/support/dictionary/dictionary-cache.js';
import { BATCH_OP_DISCRIMINATOR_KEYS, numericRequestForm } from '../../core/support/wire-dict/adapters/impl/c4k/subscription/grant-dial.js';
import { encodeDbRequest } from '../../core/support/wire-dict/root/request.js';

// ─── shared vectors ──────────────────────────────────────────────────────────

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/../g) as string[]).map((h) => parseInt(h, 16)));

interface VectorRecord { readonly name: string; readonly kind: 'accept' | 'reject'; readonly hex: string; }

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function vectorHex(name: string): string {
  const found = vectors.find((v) => v.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found`);
  return found.hex;
}

/** A shared vector parsed into the generic integer-keyed wire value. */
function vectorValue(name: string): WireValue {
  return new StrictReader(hex(vectorHex(name))).readValue();
}

function bytesOfValue(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

// ─── numeric reply composition (Rust wire contract {3:{0:BatchResponse}}) ────

/** Numeric QueryResult carrier: records [], `value` = the given value. */
function resultSlot(value: WireValue): WireValue {
  return { entries: [{ key: 1, value: [] }, { key: 4, value }] };
}

/** Numeric QueryResult carrier whose `records` are the given row trees. */
function rowSlot(records: WireValue[]): WireValue {
  return { entries: [{ key: 1, value: records }] };
}

/** Numeric BatchResponse body: id 1, results, plan [], time 5.
 * The results map keys are NUMERIC OpSlot u64s on the wire (Rust
 * `BatchResponse.results`: `TMap<OpSlot, QueryResult>`), so a decimal
 * fixture key is written as an unsigned integer, never a string. */
function batchBody(results: Record<string, WireValue>): WireValue {
  const slotKey = (key: string): number | string => (/^\d+$/.test(key) ? Number(key) : key);
  return {
    entries: [
      { key: 0, value: 1 },
      { key: 1, value: { entries: Object.entries(results).map(([k, v]) => ({ key: slotKey(k), value: v })) } },
      { key: 2, value: [] },
      { key: 4, value: 5 },
    ],
  };
}

/** The full numeric DB batch root `{3:{0:<batch>}}`. */
function numericBatchReply(results: Record<string, WireValue>): Uint8Array {
  return bytesOfValue({ entries: [{ key: 3, value: { entries: [{ key: 0, value: batchBody(results) }] } }] });
}

/** A subscribe grant union above 2^53 (width probe; vectors pin sub 7). */
function grantActive(sub: bigint): WireValue {
  return { entries: [{ key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1n }, { key: 2, value: sub }] } }] };
}

// ─── native fake session client (public ShamirClient reconnect path) ────────

/** The delivered dictionaries a real grant would have carried for
 * ('app','main'): FK1-D §4 — INSERT rows lower to id-keyed msgpack through
 * them, so an INSERT fixture must seed the grant (a client bootstrapped
 * without a delivery channel has none). */
function deliveredDictionaries(entries: readonly [bigint, string][]): DictionarySnapshot[] {
  const snapshot: DictionarySnapshot = {
    database: 'app', repo: 'main',
    incarnation: new Uint8Array(16),
    watermark: BigInt(entries.length), complete: true,
    entries: [...entries],
  };
  return [snapshot];
}

/** Boot a real client through the reconnect flow over the scripted peer.
 * Request timeouts are disabled so slow claim→sign→send chains never flake. */
function buildClient(dictionaries?: DictionarySnapshot[]) {
  return openFakeSessionClient({
    requestTimeoutMs: 0,
    ...(dictionaries !== undefined ? { dictionaries } : {}),
  });
}

/** The proof request frames sent AFTER the two reconnect handshake frames. */
function requestFrames(socket: FakePeerSocket) {
  return socket.bodySent.slice(2).map(decodeProofRequestFrame);
}

/** Wait until at least `n` request proof frames are on the wire (the claim→
 * sign→send chain is asynchronous). */
async function awaitRequests(socket: FakePeerSocket, n: number): Promise<void> {
  await waitFor(
    () => requestFrames(socket).length >= n,
    2000,
    `${n} request frame(s)`,
  );
}

/** Split the LAST request proof frame and return `{rid, req}`. Fails naming
 * the frames seen when the client sent nothing (an empty list means the
 * encode refused the request before anything left the client). */
function lastRequest(socket: FakePeerSocket): { rid: number; req: Uint8Array } {
  const frames = requestFrames(socket);
  const frame = frames[frames.length - 1];
  if (frame === undefined) {
    throw new Error(
      `no request frame was sent (request frames seen: ${String(frames.length)})`,
    );
  }
  const rid = frame.envelope.requestId;
  if (typeof rid !== 'number' || !Number.isSafeInteger(rid) || rid < 0) {
    throw new Error(`sent frame envelope carries no numeric rid: ${String(rid)}`);
  }
  return { rid, req: frame.envelope.body };
}

function reply(socket: FakePeerSocket, rid: number, res: Uint8Array): void {
  socket.pushFrame(numericResponseEnvelope(rid, res));
}

const hexOfBytes = (bytes: Uint8Array): string =>
  [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** Bigint-safe JSON for failure prints (bigint -> "123n", bytes -> 0x hex). */
function debugJson(value: unknown): string {
  try {
    return JSON.stringify(value, (_key: string, item: unknown) => {
      if (typeof item === 'bigint') return `${item.toString()}n`;
      if (item instanceof Uint8Array) return `0x${hexOfBytes(item)}`;
      return item;
    });
  } catch (error) {
    return `<unprintable: ${String(error)}>`;
  }
}

/** Print one numeric reply body: the decoded shape, or its bytes if it refuses. */
function debugReply(bytes: Uint8Array): string {
  try {
    return debugJson(decodeDbResponse(bytes));
  } catch {
    return `0x${hexOfBytes(bytes)}`;
  }
}

/** A subscribe batch with one source, added under `alias`. */
function liveBatch(db: { batch(): Batch }, alias: string): Batch {
  return db.batch().add(alias, subscribe([{ store: 'main', table: 'users' }]));
}

// ─── native tests ────────────────────────────────────────────────────────────

describe('native numeric-only client (public ShamirClient path)', () => {
  it('every_session_request_uses_the_numeric_root_adapters', async () => {
    // OLD behavior (guard): named bytes, generic named decode, handle from
    // the strict named grant reader.
    const { client, socket } = await buildClient();
    const db = client.db('app');
    const batch = liveBatch(db, 'a');
    const pending = db.runLive(batch);
    await awaitRequests(socket, 1);
    const { rid, req } = lastRequest(socket);
    const decoded = decodeDbRequest(req) as Record<string, unknown>;
    expect(decoded.op).toBe('execute');
    reply(socket, rid, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    const live = await pending;
    expect(live.subs.a?.subId).toBe(7);
    await client.close();
  });

  it('execute_uses_numeric_root_encoding_by_construction', async () => {
    const { client, socket } = await buildClient();
    const pending = client.execute('app', { id: 1, queries: { r: { from: 'users' } } });
    await awaitRequests(socket, 1);
    const { rid, req } = lastRequest(socket);
    // Numeric root adapters round-trip the SAME request value.
    const decoded = decodeDbRequest(req) as Record<string, unknown>;
    expect(decoded.op).toBe('execute');
    const batch = decoded.batch as { queries: Record<string, Record<string, unknown>> };
    // The C4m QueryEntry named form: the op rides the `op` field, tagged
    // with the BatchOp `variant` discriminator beside its payload.
    const entry = batch.queries['0'] as Record<string, unknown> | undefined;
    const opForm = entry?.op as { variant?: unknown } | undefined;
    expect(opForm?.variant).toBe('from'); // C4m discriminator added
    reply(socket, rid, numericBatchReply({ '0': resultSlot({ entries: [{ key: 'x', value: 1 }] }) }));
    const response = await pending;
    expect(response.results.r).toBeDefined();
    await client.close();
  });

  it('a_named_reply_to_a_numeric_request_is_refused_fail_closed: legacy named grant never negotiates', async () => {
    const { client, socket } = await buildClient();
    const db = client.db('app');
    const pending = db.runLive(liveBatch(db, 'a'));
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    // A default-off server answers with the legacy NAMED batch + named grant.
    reply(socket, rid, encode({
      kind: 'batch',
      response: {
        id: 1,
        results: { a: { records: [], value: { subscription_grant: true, sources_count: 1, sub: 7 } } },
        execution_plan: [],
        execution_time_us: 1,
      },
    }));
    await expect(pending).rejects.toThrow(/the reply is not keyed by numeric field ids/);
    await client.close();
  });

  it('granted_and_cap_refused_in_one_reply: only the granted alias gets a handle', async () => {
    // OLD behavior: no numeric reply could be decoded at all (string `kind`
    // guard), so no handle could ever be claimed by the public path.
    const { client, socket } = await buildClient();
    const db = client.db('app');
    const batch = db.batch().add('ok', subscribe([{ store: 'main', table: 'users' }])).add('cap', subscribe([{ store: 'main', table: 'users' }]));
    const pending = db.runLive(batch);
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(vectorValue('subresultvalue-grant-active')),
      '1': resultSlot(vectorValue('subresultvalue-grant-cap-refusal')),
    }));
    const live = await pending;
    expect(live.subs.ok?.subId).toBe(7);
    expect(live.subs.cap).toBeUndefined();
    const capValue = live.response.results.cap?.value as Record<string, unknown>;
    // The numeric grant refusal carries the Rust WireFault map (vector
    // `subresultvalue-grant-cap-refusal` field 3 = `{0:code}`); the
    // "subscription limit reached" sentence is the named-profile rendering
    // and never rides the numeric wire.
    expect(capValue.error).toEqual({ code: 10 });
    expect(capValue.sub).toBeUndefined();
    expect(live.response.results.ok?.value).toEqual({
      subscriptionGrant: true, sourcesCount: 1n, sub: 7,
    });
    await client.close();
  });

  it('exact_u64_ids_survive: sub above 2^53 and the u64::MAX unsubscribe echo', async () => {
    // OLD behavior: ids were read through the generic named decode and the
    // legacy grant reader with no width contract beyond safe numbers.
    const { client, socket } = await buildClient();
    const db = client.db('app');
    const big = 9007199254740993n; // 2^53 + 1
    const batch = db.batch()
      .add('big', subscribe([{ store: 'main', table: 'users' }]))
      .add('bye', unsubscribeOp(0xffff_ffff_ffff_ffffn));
    const pending = db.runLive(batch);
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(grantActive(big)),
      '1': resultSlot(vectorValue('subresultvalue-unsubscribe-max')),
    }));
    const live = await pending;
    expect(live.subs.big?.subId).toBe(big);
    const bye = live.response.results.bye?.value as Record<string, unknown>;
    expect(bye).toEqual({ unsubscribeGrant: true, subId: 0xffff_ffff_ffff_ffffn });
    expect(live.subs.bye).toBeUndefined(); // unsubscribe: no handle
    await client.close();
  });

  it('a_lookalike_at_a_non_designated_alias_stays_data', async () => {
    // OLD behavior: runLive walked ALL results through the named grant
    // reader with the expectation checked only when the alias matched, so
    // a perfect lookalike at an unrelated alias could not be excluded.
    // The wire keys results by OpSlot now, so the lookalike rides a REAL
    // op slot (`x` is declared as a plain read) that carries NO grant
    // expectation — only subscribe slots are grant-checked.
    const { client, socket } = await buildClient();
    const db = client.db('app');
    const batch = db.batch()
      .add('a', subscribe([{ store: 'main', table: 'users' }]))
      .add('x', Query.from('users'));
    const pending = db.runLive(batch);
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(vectorValue('subresultvalue-grant-active')),
      '1': resultSlot({ entries: [{ key: 'sub', value: 7 }] }), // row data lookalike
    }));
    const live = await pending;
    expect(live.subs.a?.subId).toBe(7);
    expect(live.subs.x).toBeUndefined();
    // The lookalike is ordinary user DATA at a non-grant slot: it is
    // projected to the user's own fields, never read as a grant.
    expect(live.response.results.x?.value).toEqual({ sub: 7 });
    await client.close();
  });

  it('a_nested_alias_inherits_nothing_from_the_top_level_expectations', async () => {
    const { client, socket } = await buildClient();
    const db = client.db('app');
    const batch = db.batch()
      .add('a', subscribe([{ store: 'main', table: 'users' }]))
      .add('n', { batch: { id: 2, queries: { inner: subscribe([{ store: 'main', table: 'users' }]) } } });
    const pending = db.runLive(batch);
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(vectorValue('subresultvalue-grant-active')),
      '1': resultSlot({ entries: [{ key: 'nested', value: 'data' }] }),
    }));
    const live = await pending;
    expect(live.subs.a?.subId).toBe(7);
    expect(live.subs.n).toBeUndefined();
    expect(live.subs.inner).toBeUndefined();
    // The nested alias's value is ordinary user data, projected to the
    // user's own fields; no handle is registered for it or its inner alias.
    expect(live.response.results.n?.value).toEqual({ nested: 'data' });
    await client.close();
  });

  it('two_pending_rids_with_different_expectations_interleave: each rid is checked against its own request', async () => {
    const { client, socket } = await buildClient();
    // `events` is SubscriptionSource member 2 — the Rust serializer writes
    // it on every source, so the raw literal must carry the builder default.
    const first = client.execute('app', { id: 1, queries: { a: { subscribe: [{ table: 'users', events: 'all' }] } } });
    const second = client.execute('app', { id: 2, queries: { u: { unsubscribe: 7 } } });
    await awaitRequests(socket, 2);
    const frames = requestFrames(socket);
    const ridSubscribe = frames[0]?.envelope.requestId as number;
    const ridUnsub = frames[1]?.envelope.requestId as number;
    expect(ridUnsub).not.toBe(ridSubscribe);
    // Reverse completion order: the unsubscribe echo FIRST.
    reply(socket, ridUnsub, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-unsubscribe-seven')) }));
    reply(socket, ridSubscribe, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    const [subscribed, unsubscribed] = await Promise.all([first, second]);
    expect(subscribed.results.a?.value).toEqual({ subscriptionGrant: true, sourcesCount: 1n, sub: 7 });
    expect(unsubscribed.results.u?.value).toEqual({ unsubscribeGrant: true, subId: 7 });
    await client.close();
  });

  it('a_sources_count_mismatch_refuses_the_whole_request', async () => {
    const { client, socket } = await buildClient();
    const db = client.db('app');
    // Two sources requested; the shared vector echoes ONE.
    const batch = db.batch().add('a', subscribe([{ store: 'main', table: 'users' }, { store: 'main', table: 'items' }]));
    const pending = db.runLive(batch);
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    await expect(pending).rejects.toThrow(/does not match the executed op|mismatch/i);
    await client.close();
  });

  it('the_numeric_rewrite_never_mutates_the_caller_batch', async () => {
    // The dial rewrites TableRef serde forms (string / tuple) and tags
    // variants into its own request copy; the caller's batch — reused by a
    // named-mode retry or a second send — must come out byte-identical.
    const { client, socket } = await buildClient();
    const batch = {
      id: 1,
      queries: {
        a: subscribe([{ store: 'main', table: 'users' }]),
        r: { from: 'users' },
        t: { from: ['other', 'items'] },
      },
    };
    const before = structuredClone(batch) as Record<string, unknown>;
    const pending = client.execute('app', batch);
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    await pending;
    // toEqual prints ACTUAL (the batch after the send) and EXPECTED (the
    // pre-send snapshot) on failure.
    expect(batch).toEqual(before);
    // Pin the serde shapes explicitly: still the builder forms, read
    // through the batch's OWN types (SubscribeOp / the literal entries) —
    // no Record casts over the builder value.
    const sources = batch.queries.a.subscribe;
    expect(sources[0]?.table).toBe('users'); // the builder's string form, NOT {repo, table}
    expect(batch.queries.r.from).toBe('users');
    expect(batch.queries.t.from).toEqual(['other', 'items']);
    await client.close();
  });
});

// ─── numeric request discriminator rule (Rust BatchOp::deserialize) ──────────

describe('numeric request discriminator rule (Rust BatchOp::deserialize)', () => {
  it('pins the dial discriminator table against the C4m adapter table and the Rust op_kind list', () => {
    // The C4m BatchOp adapter's closed VARIANTS table (wire name per row).
    const adapterSource = readFileSync(new URL(
      '../../core/support/wire-dict/adapters/c4m/batch-op.ts',
      import.meta.url,
    ), 'utf8');
    const adapterKeys = [...new Set(
      [...adapterSource.matchAll(/\['([a-z_]+)',\s*(?:'[A-Za-z0-9_]+'|undefined)\]/g)]
        .map((match) => match[1] as string),
    )].sort();
    // The Rust discriminator list: the `wire` key of every BatchOp variant
    // in the shared snapshot (`wire-dictionary.json`, generated from the
    // BatchOp source — the named `op_kind.rs` list was deleted with the
    // named surface).
    const snapshot = JSON.parse(readFileSync(new URL(
      '../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
      import.meta.url,
    ), 'utf8')) as { types: { BatchOp: { variants: readonly { wire: string }[] } } };
    const rustKeys = [...new Set(snapshot.types.BatchOp.variants.map((variant) => variant.wire))].sort();
    const dialKeys = [...BATCH_OP_DISCRIMINATOR_KEYS].sort();
    // Both comparisons print actual and expected arrays on failure.
    expect(dialKeys).toEqual(adapterKeys);
    expect(dialKeys).toEqual(rustKeys);
  });

  /** The numeric DbRequest decoded from the FIRST frame the client sent. */
  function sentRequest(socket: FakePeerSocket): Record<string, unknown> {
    return decodeDbRequest(lastRequest(socket).req) as Record<string, unknown>;
  }

  /** Answer the first frame's rid with a granted numeric batch reply.
   * The harness only answers single-op bodies, so the grant rides slot 0. */
  function replyGranted(socket: FakePeerSocket): void {
    reply(socket, lastRequest(socket).rid, numericBatchReply({
      '0': resultSlot({ entries: [{ key: 'x', value: 1 }] }),
    }));
  }

  /** The tagged op form of one slot in the DECODED numeric request. */
  function decodedOp(request: Record<string, unknown>, slot: string): Record<string, unknown> {
    const batch = request.batch as { queries: Record<string, Record<string, unknown>> };
    return batch.queries[slot]?.op as Record<string, unknown>;
  }

  /** The rewritten QueryEntry of one alias from the dial's exported
   * request rewrite. `numericRequestForm` takes the DbRequest the public
   * path sends (`{op: 'execute', query_version, db, batch}` — see
   * client.execute), so the harness wraps the built batch the same way
   * and reads `batch.queries[slot]` through the documented `unknown` hop. */
  function formEntry(batch: object, slot: string): Record<string, unknown> {
    const request = { op: 'execute', query_version: CURRENT_QUERY_LANG_VERSION, db: 'app', batch };
    const rewritten = numericRequestForm(request) as unknown as {
      batch: { queries: Record<string, Record<string, unknown>> };
    };
    return (rewritten.batch.queries[slot] ?? {}) as Record<string, unknown>;
  }

  it('a_paginated_read_encodes_the_limit_offset_variant_beside_the_table_ref', async () => {
    // The builder's `{mode:"LimitOffset"}` is the Pagination enum's
    // `LimitOffset` variant and `from` is the adapter's `{repo,table}` ref:
    // the WHOLE request frame is pinned against the same production root
    // encoder fed the adapter named form directly (an independent numeric
    // byte oracle, not a structural check of an intermediate object).
    const { client, socket } = await buildClient();
    const pending = client.execute('app', { id: 1, queries: { r: Query.from('users').limit(5).offset(10).build() } });
    await awaitRequests(socket, 1);
    const { rid, req } = lastRequest(socket);
    const expected = encodeDbRequest({
      op: 'execute',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      batch: {
        id: 1,
        queries: {
          '0': {
            op: {
              variant: 'from',
              from: { repo: 'main', table: 'users' },
              pagination: { variant: 'LimitOffset', limit: 5, offset: 10 },
            },
          },
        },
      },
    });
    expect(hexOfBytes(req)).toBe(hexOfBytes(expected));
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('insert_discriminates_on_insert_into', async () => {
    const { client, socket } = await buildClient(deliveredDictionaries([[1n, 'a']]));
    const pending = client.execute('app', { id: 1, queries: { i: insert('users', [{ a: 1 }]) } });
    await awaitRequests(socket, 1);
    const op = decodedOp(sentRequest(socket), '0') as { variant?: unknown };
    expect(op.variant).toBe('insert_into');
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('update_with_set_discriminates_on_update: `update` + `set` is Update (direct form call)', () => {
    const where = filter.eq('a', 1);
    // The public `set` takes an ordinary JS value (`WriteValue`), so the row
    // is `{a: 2}`; the numeric arrow-map that carries it is the ADAPTER's
    // `{entries:[{key,value}]}` form (the QueryValue wire rule,
    // shamir-types `src/types/value.rs` serialize: a map is string-keyed
    // entries, never a user field renamed).
    const opBuilder = update('users').set({ a: 2 }).where(where).build();
    const entry = formEntry({ id: 1, queries: { u: opBuilder } }, '0');
    const op = entry.op as { variant?: unknown; update?: unknown; set?: unknown; where?: unknown };
    expect(op.variant).toBe('update'); // NOT 'set': update is the discriminator
    expect(op.update).toEqual({ repo: 'main', table: 'users' }); // the TableRef rewritten
    expect(op.set).toEqual({ entries: [{ key: 'a', value: 2 }] }); // the row lowered to one ordered map
    expect(op.where).toEqual({ variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } }); // Filter adapter's variant form
  });

  it('set_without_update_discriminates_on_set: the upsert keeps its own variant', async () => {
    const { client, socket } = await buildClient(deliveredDictionaries([[1n, 'a']]));
    // FK1-D SS4 (dictionary-execute.ts prepareDictionaryRequest): the
    // write-slot DVal maps (`SetOp.key`/`value`, `ops/write/operand.rs`
    // serialize_write_dval) lower their spellings through the delivered
    // dictionary exactly like INSERT rows, so the fixture seeds it.
    const pending = client.execute('app', { id: 1, queries: { s: upsert('users', 1, { a: 1 }) } });
    await awaitRequests(socket, 1);
    const op = decodedOp(sentRequest(socket), '0') as { variant?: unknown };
    expect(op.variant).toBe('set');
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('delete_discriminates_on_delete_from (direct form call)', () => {
    const where = filter.eq('a', 1);
    const entry = formEntry({ id: 1, queries: { d: del('users', where) } }, '0');
    const op = entry.op as { variant?: unknown; delete_from?: unknown; where?: unknown };
    expect(op.variant).toBe('delete_from');
    expect(op.delete_from).toEqual({ repo: 'main', table: 'users' }); // the TableRef rewritten
    // The builder's internally tagged `{op:"eq",…}` filter becomes the Filter
    // adapter's `{variant:"eq",…}` form (`read/filter/filter_enum.rs`,
    // `#[serde(tag = "op")]` on the named side, numeric variant ids on the wire).
    expect(op.where).toEqual({ variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } });
  });

  it('a_builder_filter_with_an_unresolved_field_sends_no_data_request', async () => {
    // The Filter `field` member is a path of numeric FieldIds (design §4).
    // With no delivered dictionary the client learns it first (op 60); when
    // that is refused, the request FAILS CLOSED: zero data frames.
    const { client, socket } = await buildClient();
    const pending = client.execute('app', { id: 1, queries: { r: Query.from('users').where(filter.eq('a', 1)).build() } });
    await awaitRequests(socket, 1); // the learn step is asynchronous
    expect(requestFrames(socket)).toHaveLength(1);
    expect((decodedOp(sentRequest(socket), '0') as { variant?: unknown }).variant).toBe('interner_dump');
    reply(socket, lastRequest(socket).rid, encodeDbResponse({ kind: 'error', code: 'access_denied' } as never));
    await expect(pending).rejects.toThrow('access_denied');
    expect(requestFrames(socket)).toHaveLength(1); // only the dictionary dump left the client
    await client.close();
  });

  it('nested_batch_entry_and_its_inner_queries_get_the_same_rule', async () => {
    const { client, socket } = await buildClient();
    const pending = client.execute('app', {
      id: 1,
      queries: { n: { batch: { id: 2, queries: { inner: Query.from('users').build() } } } },
    });
    await awaitRequests(socket, 1);
    const request = sentRequest(socket);
    const op = decodedOp(request, '0') as { variant?: unknown; batch?: Record<string, unknown> };
    expect(op.variant).toBe('batch');
    const nestedBatch = op.batch as { queries: Record<string, Record<string, unknown>> };
    const innerOp = nestedBatch.queries['0']?.op as { variant?: unknown } | undefined;
    expect(innerOp?.variant).toBe('from'); // the recursion retags the nested queries
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('an_entry_with_two_competing_discriminators_is_untagged_and_refused_with_nothing_sent', async () => {
    const { client, socket } = await buildClient();
    const pending = client.execute('app', {
      id: 1,
      queries: { x: { from: 'users', insert_into: 'users' } },
    });
    await expect(pending).rejects.toThrow(TypeError); // the adapter's typed error, not a named fallback
    expect(requestFrames(socket)).toHaveLength(0); // NOTHING left the client
    await client.close();
  });

  it('an_entry_with_no_discriminator_is_untagged_and_refused_with_nothing_sent', async () => {
    const { client, socket } = await buildClient();
    const pending = client.execute('app', { id: 1, queries: { x: { limit: 5 } } });
    await expect(pending).rejects.toThrow(TypeError);
    expect(requestFrames(socket)).toHaveLength(0);
    await client.close();
  });

  it('a_plain_object_row_lowers_to_id_keyed_msgpack_rows_through_the_delivered_dictionary', async () => {
    // FK1-D §8: an ordinary JS row is DATA, never a wrapper — it lowers to
    // ONE id-keyed msgpack BIN row (`records_idmsgpack`), every map key the
    // canonical K(F) FieldId bin through the delivered dictionary. A user
    // field literally named `entries` stays a field (it becomes FieldId 2),
    // never a wrapper reinterpretation; the values keep their exact shapes
    // (u64 scalar 1, array [1, 2]). No shared Rust vector pins this exact
    // row, so the rows are decoded STRICTLY through the generic reader and
    // asserted field by field — the byte-level goldens live in the
    // bridge-request insert cases (`insertop-records-idmsgpack`,
    // `insertop-returning-address`).
    const { client, socket } = await buildClient(deliveredDictionaries([[1n, 'a'], [2n, 'entries']]));
    const pending = client.execute('app', {
      id: 1,
      queries: { i: insert('users', [{ a: 1, entries: [1, 2] }]) },
    });
    await awaitRequests(socket, 1);
    const op = decodedOp(sentRequest(socket), '0') as Record<string, unknown>;
    expect(op.variant).toBe('insert_into');
    expect(op.insert_into).toEqual({ repo: 'main', table: 'users' });
    // Member `values` is REPLACED by `records_idmsgpack` — the named row
    // form must not survive the lowering.
    expect(op.values).toBeUndefined();
    const rows = op.records_idmsgpack as Uint8Array[];
    expect(rows).toHaveLength(1);
    const decoded = new StrictReader(rows[0] as Uint8Array).readValue() as {
      entries: { key: unknown; value: unknown }[];
    };
    expect(Object.keys(decoded)).toEqual(['entries']);
    // The generic reader surfaces each K(F) key as its raw BIN bytes: the
    // canonical little-endian FieldId form (bin1(1), bin1(2)).
    expect(decoded.entries).toEqual([
      { key: new Uint8Array([1]), value: 1 },
      { key: new Uint8Array([2]), value: [1, 2] },
    ]);
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('a_numeric_row_envelope_decodes_to_its_typed_row_record', async () => {
    // The numeric wire knows only the tagged QueryRecord row envelopes
    // (`c4k/query-record.ts`): a tag-22 full row carries its value as a BIN
    // DVal map keyed by the canonical K(F) FieldId bins, and the decoded
    // named form is the typed `{rowKind, value}` record — never a bare
    // user-fields map (the named row form has no numeric encoding).
    const { client, socket } = await buildClient(deliveredDictionaries([[1n, 'a'], [2n, 'b']]));
    const pending = client.execute('app', { id: 1, queries: { r: Query.from('users').build() } });
    await awaitRequests(socket, 1);
    const { rid } = lastRequest(socket);
    // One tag-22 full row: BIN member 0 = map {K(F)=1: 1, K(F)=2: 'x'}.
    const inner = new WireWriter();
    inner.writeMapHeader(2);
    inner.writeBin(Uint8Array.from([1])); // little-endian FieldId 1
    inner.writeSigned(1);
    inner.writeBin(Uint8Array.from([2])); // little-endian FieldId 2
    inner.writeStr('x');
    const row: WireValue = {
      entries: [{ key: 22, value: { entries: [{ key: 0, value: inner.finish() }] } }],
    };
    const body = numericBatchReply({ '0': rowSlot([row]) });
    // The typed full-row record: the DVal map keys decode as bigint field ids.
    const decoded = decodeDbResponse(body) as unknown as { response: { results: Record<string, { records: unknown[] }> } };
    expect(decoded.response.results['0']?.records[0]).toEqual({
      rowKind: 'full',
      value: { entries: [{ key: 1n, value: 1 }, { key: 2n, value: 'x' }] },
    });
    reply(socket, rid, body);
    // The public result names them through the delivered dictionary.
    const response = await pending;
    expect(response.results.r?.records[0]).toEqual({ a: 1, b: 'x' });
    await client.close();
  });

});
