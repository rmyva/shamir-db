'use strict';

// `execute` over a fake native that speaks only the numeric wire: no server, no
// native build. Request and reply bytes are shared with golden_wire.rs.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const Module = require('node:module');
const { pathToFileURL } = require('node:url');
const { decode, encode } = require('@msgpack/msgpack');

function golden(file) {
  const lines = fs.readFileSync(path.join(__dirname, 'golden', file), 'utf8').split('\n');
  return new Map(lines.filter(line => line !== '' && !line.startsWith('#')).map(line => {
    const [name, hex] = line.trim().split(' ');
    return [name, Buffer.from(hex, 'hex')];
  }));
}
const requests = golden('requests.txt');
const replies = golden('replies.txt');

/** Refuses the named form: every map key is an integer or a binary field id. */
function assertNumericKeys(bytes) {
  decode(bytes, {
    useBigInt64: true,
    mapKeyConverter: key => {
      if (typeof key === 'number' || typeof key === 'bigint') return String(key);
      if (key instanceof Uint8Array && [1, 2, 4, 8].includes(key.length)) {
        return `bin${Buffer.from(key).toString('hex')}`;
      }
      throw new Error(`non-integer map key in a numeric request: ${String(key)}`);
    },
  });
}

// `DbResponse::Error` with a bare code.
const faultReply = code => Buffer.from([0x81, 0x0e, 0x81, 0x00, code]);

let script = [];
let sent = [];
let restFailure;
// Frames `nextPush` hands out, and the subscription calls made.
let pushes = [];
let subscriptionCalls = [];
// When set, `nextPush` awaits this promise until it resolves (with a push
// frame or `null`): a test holds the push pump of `on()` in place until it
// releases it.
let holdPush;
function replay(what) {
  const next = script.shift();
  assert.ok(next !== undefined, `unexpected native ${what}`);
  if (next instanceof Error) throw next;
  if (typeof next === 'function') return next();
  return Buffer.from(typeof next === 'string' ? replies.get(next) : next);
}
class NativeClient {
  static async connect() { return new NativeClient(); }
  async reconnect() { return new NativeClient(); }
  async openRestSession() {
    return {
      expiresAtNs: () => 1800000000000000000n,
      execute: async (db, bytes) => {
        if (restFailure) throw new Error(restFailure);
        // The native method: `this` is wrapped, its `execute` takes objects.
        return NativeClient.prototype.execute.call(this, db, bytes);
      },
      request: async bytes => NativeClient.prototype.request.call(this, bytes),
    };
  }
  async execute(db, bytes) {
    assertNumericKeys(bytes);
    sent.push({ db, bytes });
    return replay('execute');
  }
  async request(bytes) {
    assertNumericKeys(bytes);
    sent.push({ bytes });
    return replay('request');
  }
  async cancelTx() { return replay('cancelTx'); }
  recordIdBytes() { return Buffer.alloc(16, 9); }
  authKeyEnrollmentTranscript(...args) { return args; }
  hmacTagHex(canonical) { return canonical.toString('hex'); }
  openSubscription(id, strict) {
    subscriptionCalls.push(['open', id, ...(strict === undefined ? [] : [strict])]);
  }
  async nextPush() {
    if (holdPush !== undefined) {
      holdPush.entered();
      return holdPush.promise;
    }
    return pushes.shift() ?? null;
  }
  closeSubscription(id) { subscriptionCalls.push(['close', id]); }
}

const load = Module._load;
let wrapper;
try {
  Module._load = function (request, parent, isMain) {
    if (request === '../native/index.js') return { ShamirClient: NativeClient };
    return load.call(this, request, parent, isMain);
  };
  wrapper = require('../../js/wrapper.js');
} finally {
  Module._load = load;
}

function start(...names) {
  script = names;
  sent = [];
  pushes = [];
  subscriptionCalls = [];
  holdPush = undefined;
  return new wrapper.ShamirClient();
}

const builders = () => import('@shamir/client');
const refused = (client, call) => call(client).then(() => assert.fail('refused'), error => error);
const hex = name => requests.get(name).toString('hex');
const ID1 = '8C2kCzsB2fJy9MiZos1mS';
const ID2 = 'FP4VQzjM4KcwHiS8cj2Xs';
const MIN_I64 = -(1n << 63n);
const MAX_U64 = (1n << 64n) - 1n;

test('the fake native refuses a named batch', () => {
  assert.throws(() => assertNumericKeys(encode({ id: 'q', queries: {} })), /non-integer map key/);
});

test('the documented quick start lowers to the committed request bytes', async () => {
  const { Batch, ddl, write, Query, filter } = await builders();
  const client = start('ack', 'ack', 'dump_empty', 'touch', 'ack', 'quickstart_row');

  await client.execute('default', Batch.create('mk').add('mk', ddl.createDb('shop')).build());
  await client.execute('shop', Batch.create('t')
    .add('mr', ddl.createRepo('main'))
    .add('tb', ddl.createTable('items', { repo: 'main' }))
    .build());
  await client.execute('shop', Batch.create('w')
    .add('w', write.upsert('items', { id: 'a' }, { id: 'a', qty: 1 }))
    .build());
  const resp = await client.execute('shop', Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build());

  assert.deepEqual(sent.map(s => s.db), ['default', 'shop', 'shop', 'shop', 'shop', 'shop']);
  assert.deepEqual(
    sent.map(s => s.bytes.toString('hex')),
    ['mk', 't', 'dump', 'touch', 'w', 'r'].map(hex),
  );
  assert.equal(resp.id, 'r');
  assert.deepStrictEqual(resp.results.r.records, [{ _id: ID1, id: 'a', qty: 1 }]);
});

test('replies come back with names: rows with ids, projection, grant', async () => {
  const { Batch, Query } = await builders();
  const client = start('dump_named', 'read');
  const resp = await client.execute('shop', Batch.create('read')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' })
    .build());

  const [{ blob, ...row }] = resp.results.rows.records;
  assert.deepStrictEqual(row, {
    _id: ID1,
    id: 'a',
    min: MIN_I64,
    max: MAX_U64,
    odd: 9007199254740993n,
    ratio: 1.5,
    wide: 4294967296,
  });
  assert.ok(blob instanceof Uint8Array);
  assert.deepStrictEqual(Array.from(blob), [1, 2, 3]);
  assert.deepStrictEqual(resp.results.pick.records, [{ _id: ID2, id: 'a', max: MAX_U64 }]);
  assert.deepStrictEqual(resp.results.sub.records, []);
  assert.deepStrictEqual(resp.results.sub.value, {
    subscriptionGrant: true,
    sourcesCount: 1,
    sub: 7,
  });
  assert.deepStrictEqual(resp.execution_plan, [['rows', 'pick', 'sub']]);
  assert.equal(resp.execution_time_us, 5);
});

test('the documented TS builder example runs through the wrapper', async () => {
  const example = require('../../node_modules/.builder-test/shamir-client-node/src/tests/builder-example.js');
  // The rows come first: their field ids make the client ask for the dictionary.
  const client = start('quickstart_row', 'dump_named');
  const result = await example.builderExample(client);
  assert.deepStrictEqual(result.results.rd.records, [{ _id: ID1, id: 'a', min: 1 }]);
});

test('a fault reply is thrown as the ShamirDbError of this package', async () => {
  const { Batch, Query } = await builders();
  const client = start('fault');
  await assert.rejects(
    () => client.execute('shop', Batch.create('f').add('r', Query.from('items')).build()),
    error => error instanceof wrapper.ShamirDbError && error.code === 'validation' &&
      error.detail === ' row=2' && !error.retryable,
  );
});

test('a batch the lowering refuses is a validation ShamirDbError of this package', async () => {
  const { Query, filter } = await builders();
  const client = start('dump_named');
  // Joined by hand: `Batch.build` would refuse this reference itself.
  const where = filter.eq('id', filter.queryRef('gone', '[0].id'));
  const batch = { id: 'bad-ref', queries: { r: Query.from('items').where(where).build() } };
  await assert.rejects(
    () => client.execute('shop', batch),
    error => error instanceof wrapper.ShamirDbError && error.code === 'validation' &&
      /unknown alias/.test(error.message),
  );
  assert.equal(sent.length, 1);
});

test('a refused stale dictionary is learned again and the batch sent once more', async () => {
  const { Batch, Query, filter } = await builders();
  const client = start('dump_named', faultReply(2), 'dump_named', 'quickstart_row');
  const resp = await client.execute('shop', Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build());
  assert.equal(sent.length, 4);
  assert.equal(resp.results.r.records.length, 1);
});

test('a read of a never-written field needs no write access', async () => {
  const { Batch, Query, filter } = await builders();
  const { decodeBatch } = await codec();
  const client = start('dump_empty', 'ack');
  await client.execute('shop', Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build());
  assert.equal(sent.length, 2);
  assert.deepEqual(decodeBatch(sent[1].bytes).queries['0'].op.where.field, [MAX_U64]);
});

test('each client instance has one dictionary cache; a reconnected one starts anew', async () => {
  const { Batch, Query, filter } = await builders();
  const batch = Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build();
  const client = start('dump_named', 'quickstart_row', 'quickstart_row', 'dump_named', 'quickstart_row');
  await client.execute('shop', batch);
  await client.execute('shop', batch);
  assert.equal(sent.length, 3);
  const next = await client.reconnect({ host: 'h', port: 1, serverName: 's' });
  await next.execute('shop', batch);
  assert.equal(sent.length, 5);
});

test('a REST session takes the batches execute takes and types its failures', async () => {
  const { Batch, Query, filter } = await builders();
  const batch = Batch.create('r')
    .add('r', Query.from('items').where(filter.eq('id', 'a')))
    .build();
  const client = start('dump_named', 'quickstart_row');
  const rest = await client.openRestSession('localhost:8443');
  const reply = await rest.execute('shop', batch);
  assert.equal(sent.length, 2);
  assert.deepStrictEqual(reply.results.r.records, [{ _id: ID1, id: 'a', min: 1 }]);

  restFailure = 'rest_status:none:403';
  await assert.rejects(rest.execute('shop', batch),
    error => error instanceof wrapper.RestHttpError && error.status === 403);
  restFailure = 'rest_unknown_outcome:unknown:reply lost';
  await assert.rejects(rest.execute('shop', batch),
    error => error instanceof wrapper.RestUnknownOutcomeError);
  restFailure = undefined;
});

test('integers and binary are sent exactly, as they were at the call', async () => {
  const { Batch, float, write } = await builders();
  const client = start('dump_named', 'ack');
  const blob = Buffer.from([1, 2, 3]);
  const value = {
    id: 'a', min: MIN_I64, max: MAX_U64, blob, wide: 4294967296, ratio: float(5), odd: [float(1e300)],
  };
  const pending = client.execute('shop', Batch.create('w')
    .add('w', write.upsert('items', { id: 'a' }, value))
    .build());
  blob.fill(9);
  value.min = 0;
  await pending;
  const bytes = sent[1].bytes.toString('hex');
  for (const expected of ['d38000000000000000', 'cfffffffffffffffff', 'c403010203', 'cf0000000100000000',
    'cb4014000000000000', 'cb7e37e43c8800759c']) {
    assert.ok(bytes.includes(expected), expected);
  }
});

test('an object that is no plain value is refused, never sent as a map', async () => {
  const { Batch, write } = await builders();
  class Hidden { #cents = 5; }
  const odd = [new Date(0), new Map([['a', 1]]), new Set([1]), new Float32Array(1), new Hidden(),
    { toJSON: () => 'x' }];
  for (const value of odd) {
    // At most the dictionary is asked for: a write would not be in the script.
    const client = start('dump_named');
    const batch = Batch.create('w')
      .add('w', write.upsert('items', { id: 'a' }, { id: value }))
      .build();
    await assert.rejects(() => client.execute('shop', batch),
      error => error instanceof wrapper.ShamirDbError && error.code === 'validation' &&
        /plain objects only/.test(error.message));
    assert.ok(sent.length <= 1);
  }
});

test('a missing value in a key, a missing record and a copied float are refused', async () => {
  const { Batch, float, write } = await builders();
  const copy = Object.assign(Object.create(Object.getPrototypeOf(float(5))), { value: 5 });
  for (const [op, reason] of [
    [write.upsert('items', { id: undefined }, { id: 'a' }), /a required member cannot be undefined/],
    [write.insert('items', [{ id: 'a' }, undefined]), /a required member cannot be undefined/],
    [write.upsert('items', { id: 'a' }, { ratio: copy }), /call float after copying/],
  ]) {
    const client = start('dump_named');
    await assert.rejects(() => client.execute('shop', Batch.create('w').add('w', op).build()),
      error => error instanceof wrapper.ShamirDbError && error.code === 'validation' && reason.test(error.message));
    // At most the dictionary is asked for.
    assert.ok(sent.length <= 1);
  }
});

test('integers the wire cannot carry are refused before anything is sent', async () => {
  const { Batch, write } = await builders();
  for (const bad of [Number.MAX_SAFE_INTEGER + 1, Number.MIN_SAFE_INTEGER - 1, MIN_I64 - 1n, MAX_U64 + 1n]) {
    const client = start();
    const batch = Batch.create('w')
      .add('w', write.upsert('items', { id: 'a' }, { nested: [bad] }))
      .build();
    await assert.rejects(() => client.execute('shop', batch), RangeError);
    assert.equal(sent.length, 0);
  }
});

test('the peer version is the version of the TypeScript package', () => {
  assert.equal(
    require('../../package.json').peerDependencies['@shamir/client'],
    require('../../../shamir-client-ts/package.json').version,
  );
});

test('without @shamir/client the package works and execute says what to install', async () => {
  // A directory tree that holds only what the Node tarball brings.
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-no-peer-'));
  const write = (file, text) => {
    fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    fs.writeFileSync(path.join(root, file), text);
  };
  try {
    fs.cpSync(path.join(__dirname, '../../js'), path.join(root, 'js'), { recursive: true });
    write('package.json', fs.readFileSync(path.join(__dirname, '../../package.json')));
    write('native/index.js', 'exports.ShamirClient = class {\n  async ping() {}\n' +
      "  async execute() { throw new Error('nothing may be sent'); }\n};\n");
    write('node_modules/@msgpack/msgpack/index.js',
      `module.exports = require(${JSON.stringify(require.resolve('@msgpack/msgpack'))});\n`);
    const bare = require(path.join(root, 'js/wrapper.js'));
    const client = new bare.ShamirClient();
    await client.ping();
    for (let attempt = 0; attempt < 2; attempt += 1) {
      await assert.rejects(
        () => client.execute('db', {}),
        /optional peer dependency.*npm install @shamir\/client@0\.1\.0-alpha\.1/,
      );
    }
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

// Replies of the whole-request roots, written by the TypeScript codec from the
// rows the Rust side committed.
const dist = file => import(pathToFileURL(path.join(__dirname, '../../../shamir-client-ts/dist/core', file)).href);
async function codec() {
  const response = await dist('support/wire-dict/root/response.js');
  const request = await dist('support/wire-dict/root/request.js');
  const push = await dist('support/wire-dict/adapters/impl/c4k/subscription/data.js');
  const row = response.decodeDbResponse(replies.get('quickstart_row')).response;
  const [result] = Object.values(row.results);
  return {
    reply: value => Buffer.from(response.encodeDbResponse(value)),
    decodeRequest: bytes => request.decodeDbRequest(bytes),
    // The native `execute` carries the BARE BatchRequest payload; the decode
    // side needs the execute root wrapped around it (the codec-boundary test
    // execute-roots.test.ts wraps its copied subframes the same way):
    // `{2: payload}`, payload `{0:5, 1:"db0", 2: batch}`.
    decodeBatch: bytes =>
      request.decodeDbRequest(Buffer.concat([Buffer.from([
        0x81, 0x02, 0x83, 0x00, 0x05, 0x01, 0xa3, 0x64, 0x62, 0x30, 0x02,
      ]), bytes])).batch,
    pushData: value => Buffer.from(push.encodeSubscriptionData(value)),
    batch: row,
    result,
    record: result.records[0],
  };
}
const ROW = { _id: ID1, id: 'a', min: 1 };
// A successful unsubscribe returns its typed grant echo, not an empty ack.
const unsubscribeGrantReply = Buffer.from('8103810084000001810082019004810a8200c3010702900400', 'hex');
const byId = async () => {
  const { Query, filter } = await builders();
  return Query.from('items').where(filter.eq('id', 'a'));
};

test('a transaction lowers its batches, names the rows and ends once', async () => {
  const { Batch } = await builders();
  const { reply, batch, decodeRequest } = await codec();
  const client = start(
    reply({ kind: 'tx_opened', tx_handle: 5n, snapshot_version: 9n, isolation: 'snapshot' }),
    'dump_named',
    reply({ kind: 'tx_batch', response: batch }),
    reply({ kind: 'tx_rolled_back', tx_handle: 5n }),
  );
  const tx = await client.txBegin('shop', 'main', 'serializable');
  assert.deepStrictEqual(tx, { tx_handle: 5, snapshot_version: 9n, isolation: 'snapshot' });
  const inside = await client.txExecute('shop', tx.tx_handle, Batch.create('r').add('r', await byId()).build());
  assert.deepStrictEqual(inside.results.r.records, [ROW]);
  await client.txRollback('shop', tx.tx_handle);
  assert.deepEqual(sent.map(s => s.db), [undefined, 'shop', undefined, undefined]);
  assert.deepEqual([0, 2, 3].map(at => decodeRequest(sent[at].bytes).op), ['tx_begin', 'tx_execute', 'tx_rollback']);
  assert.deepEqual([sent[0], sent[2]].map(s => s.bytes.toString('hex')), ['tx_begin', 'tx_execute'].map(hex));
});

test('a cursor carries its scope fence and yields named rows page by page', async () => {
  const { reply, result, decodeRequest } = await codec();
  const page = more => reply({ kind: 'cursor_page', cursor_id: 3n, page: result, has_more: more });
  const client = start('dump_named', page(true), page(false));
  const rows = [];
  for await (const row of await client.streamCursor('shop', await byId(), 1)) rows.push(row);
  assert.deepStrictEqual(rows, [ROW, ROW]);
  const create = decodeRequest(sent[1].bytes);
  assert.deepEqual([create.op, create.page_size], ['create_cursor', 1]);
  assert.equal(create.scopes[0].repo, 'main');
  assert.equal(sent[1].bytes.toString('hex'), hex('create_cursor'));
  assert.equal(decodeRequest(sent[2].bytes).op, 'fetch_next');
});

// Red before (#2839): the page was sent, and the server dropped it.
test('a cursor over a query with a page of its own is refused and sends nothing', async () => {
  const text = { message: 'a cursor gives all rows, page by page: its query has no limit, offset, page or after' };
  for (const page of [q => q.limit(5), q => q.offset(1), q => q.page(1, 5), q => q.after(['a'])]) {
    const client = start();
    await assert.rejects(client.createCursor('shop', page(await byId()), 1), text);
    const cursor = await client.streamCursor('shop', page(await byId()), 1);
    await assert.rejects(cursor.next(), text);
    await cursor.close();
    assert.equal(sent.length, 0);
  }
});

test('a Node cursor abort before send stays known and sends nothing', async () => {
  const client = start();
  const controller = new AbortController();
  controller.abort('before send');
  const cursor = await client.streamCursor('shop', await byId(), 1, { signal: controller.signal });

  await assert.rejects(cursor.next(), error =>
    error instanceof wrapper.ShamirAbortError && error.unknownOutcome === false);
  assert.equal(sent.length, 0);
});

test('a Node cursor abort after create_cursor send is unknown and prevents reopening', async () => {
  const { decodeRequest } = await codec();
  let createCursorSent;
  const sentCreateCursor = new Promise(resolve => { createCursorSent = resolve; });
  const client = start('dump_named', () => {
    createCursorSent();
    return new Promise(() => {});
  });
  const controller = new AbortController();
  const cursor = await client.streamCursor('shop', await byId(), 1, { signal: controller.signal });
  const pending = cursor.next();
  await sentCreateCursor;
  assert.equal(sent.length, 2);
  assert.equal(decodeRequest(sent[1].bytes).op, 'create_cursor');

  controller.abort('after send');
  await assert.rejects(pending, error =>
    error instanceof wrapper.ShamirAbortError && error.unknownOutcome === true && error.retryable === false);
  const count = sent.length;
  await assert.rejects(cursor.next(), error =>
    error instanceof wrapper.ShamirAbortError && error.unknownOutcome === true && error.retryable === false);
  await assert.rejects(cursor.close(), error =>
    error instanceof wrapper.ShamirAbortError && error.unknownOutcome === true && error.retryable === false);
  assert.equal(sent.length, count);
});

test('a point read declares its repo and returns a named row', async () => {
  const { reply, record, decodeRequest } = await codec();
  const client = start('dump_named', reply({ kind: 'record', record }));
  assert.deepStrictEqual(await client.getRecord('shop', 'main', 'items', ID1), ROW);
  const request = decodeRequest(sent[1].bytes);
  assert.equal(request.op, 'get_record');
  assert.deepEqual(Array.from(request.key), new Array(16).fill(9));
  assert.equal(request.scopes[0].repo, 'main');
  assert.equal(sent[1].bytes.toString('hex'), hex('get_record'));
});

test('pushes are named and say how many a slow reader lost', async () => {
  const { subscribe } = await builders();
  const { record, pushData } = await codec();
  const client = start('dump_named');
  const data = pushData({
    variant: 'records', table: 'items', op: 'put', key: 'k', value: record.value, valuePresent: true,
    commitVersion: 4n, sourceOrdinal: 0n,
  });
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  pushes = [
    { kind: 'event', seq: 0n, data },
    { kind: 'event', seq: 3n, data },
    { kind: 'slow_consumer', seq: 4n },
  ];
  const seen = [];
  for await (const push of subscription) seen.push(push);
  assert.deepEqual(seen.map(p => [p.kind, p.seq, p.missed]), [['event', 0, 0], ['event', 3, 2], ['slow_consumer', 4, 0]]);
  assert.deepStrictEqual(seen[0].data, {
    variant: 'records', table: 'items', op: 'put', key: 'k', value: { id: 'a', min: 1 },
    commitVersion: 4n, sourceOrdinal: 0,
  });
  assert.deepEqual(subscriptionCalls, [['open', 7n], ['close', 7n]]);
});

// Old SDK router: a released subscription left no mark, so the 256 late pushes
// of each of four subs filled the aggregate early budget; the first event of a
// new subscription then never reached its handler. All routing is synchronous,
// so on the old code the budget is exactly full when sub 50's frame arrives.
test('late pushes of released subscriptions never starve a new one', async () => {
  const client = await connected();
  const router = client.subscriptions;
  const drained = async (id, closes) => {
    for (let i = 0; i < 1000; i += 1) {
      if (subscriptionCalls.filter(([op, j]) => op === 'close' && j === id).length >= closes) {
        return;
      }
      await new Promise(resolve => setImmediate(resolve));
    }
    assert.fail(`pump of ${id} never drained`);
  };
  for (let sub = 1; sub <= 4; sub += 1) {
    router.register(sub, () => {});
    router.unregister(sub);
    // Synchronous: the pump of `register` cannot unregister in between.
    for (let seq = 0; seq < 256; seq += 1) {
      router.route({ push: 'event', sub, seq: BigInt(seq) });
    }
  }
  router.route({ push: 'event', sub: 50n, seq: 7n });
  const received = [];
  router.register(50, ev => received.push(ev));
  assert.equal(router.earlyDropped, 0, 'late pushes consumed the early budget');
  assert.deepEqual(received.map(ev => Number(ev.seq)), [7]);
  // The pumps end when the fake native runs out of pushes.
  for (let sub = 1; sub <= 4; sub += 1) await drained(BigInt(sub), 1);
  await drained(50n, 1);
  assert.deepEqual(
    subscriptionCalls.filter(([op]) => op === 'open'),
    [['open', 1n, true], ['open', 2n, true], ['open', 3n, true], ['open', 4n, true], ['open', 50n, true]],
  );
  assert.deepEqual(
    subscriptionCalls.filter(([op]) => op === 'close'),
    [['close', 1n], ['close', 2n], ['close', 3n], ['close', 4n], ['close', 50n]],
  );
});

test('a commit with no reply is an unknown outcome, never retryable', async () => {
  const client = start(new Error('request_timeout:unknown:request timed out after 1s'));
  await assert.rejects(() => client.txCommit('shop', 5), error =>
    error instanceof wrapper.RequestTimeoutError && error.retryable === false &&
    error.acknowledgement === 'unknown');
});

test('a lost reply leaves a write unknown and a read not', async () => {
  const { Batch, Query, ddl } = await builders();
  const lost = () => new Error('connection_closed:unknown:peer eof');
  const read = Batch.create('r').add('r', Query.from('items')).build();
  await assert.rejects(() => start(lost()).execute('shop', read), error =>
    error instanceof wrapper.ConnectionClosedError && !wrapper.isOutcomeUnknown(error));
  const write = Batch.create('mk').add('mk', ddl.createDb('shop')).build();
  await assert.rejects(() => start(lost()).execute('default', write), error =>
    error instanceof wrapper.ConnectionClosedError && wrapper.isOutcomeUnknown(error));
});

test('an aborted commit rejects with its reason and outcome', async () => {
  const { reply } = await codec();
  const client = start(reply({
    kind: 'tx_committed',
    transaction: { tx_id: 7n, status: 'aborted', reason: { code: 15 }, materialized: false },
  }));
  await assert.rejects(() => client.txCommit('shop', 5), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'tx_conflict' && error.retryable &&
    error.transaction.status === 'aborted' && error.transaction.tx_id === 7n);
});

// The table the TypeScript client is tested against too.
const INTEGERS = require('./golden/transaction-integers.json');

const version = value => (value === null ? undefined : BigInt(value));
const versions = row => ({
  ...(row.snapshot_version === null ? {} : { snapshot_version: BigInt(row.snapshot_version) }),
  ...(row.commit_version === null ? {} : { commit_version: BigInt(row.commit_version) }),
});

test('a transaction has one form of its integers', async () => {
  const { reply } = await codec();
  const aborted = row => reply({
    kind: 'tx_committed',
    transaction: {
      tx_id: BigInt(row.tx_id), status: 'aborted', reason: { code: 15 }, materialized: false,
      ...(row.abort_code === null ? {} : { abort_code: BigInt(row.abort_code) }),
      ...versions(row),
    },
  });
  for (const row of INTEGERS.accepted) {
    const client = start(aborted(row));
    await assert.rejects(() => client.txCommit('shop', 5), error => {
      assert.equal(error.transaction.tx_id, BigInt(row.tx_id), row.name);
      assert.equal(error.transaction.abort_code,
        row.abort_code === null ? undefined : Number(row.abort_code), row.name);
      assert.equal(error.transaction.snapshot_version, version(row.snapshot_version), row.name);
      assert.equal(error.transaction.commit_version, version(row.commit_version), row.name);
      return true;
    });
  }
  for (const row of INTEGERS.refused) {
    const client = start(aborted(row));
    await assert.rejects(() => client.txCommit('shop', 5), /abort_code/, row.name);
  }
});

test('an opened and a committed transaction give bigint versions', async () => {
  const { reply } = await codec();
  for (const row of INTEGERS.accepted.filter(r => r.commit_version !== null)) {
    const client = start(
      reply({
        kind: 'tx_opened', tx_handle: 5n,
        snapshot_version: BigInt(row.snapshot_version), isolation: 'snapshot',
      }),
      reply({
        kind: 'tx_committed',
        transaction: {
          tx_id: BigInt(row.tx_id), status: 'committed', materialized: true, visibility: 'visible',
          ...versions(row),
        },
      }),
    );
    const opened = await client.txBegin('shop', 'main');
    assert.equal(opened.snapshot_version, version(row.snapshot_version), row.name);
    const receipt = await client.txCommit('shop', 5);
    assert.equal(receipt.snapshot_version, version(row.snapshot_version), row.name);
    assert.equal(receipt.commit_version, version(row.commit_version), row.name);
  }
});

test('a pending visibility has bigint positions', async () => {
  const { reply } = await codec();
  for (const floor of [9n, 9007199254740993n]) {
    const visibility = {
      variant: 'pending', visible_through: floor, blocking_version: floor + 1n, reason: 'timeout',
    };
    const expected = {
      state: 'pending', visible_through: floor, blocking_version: floor + 1n, reason: 'timeout',
    };
    const client = start(
      reply({
        kind: 'tx_committed',
        transaction: {
          tx_id: 7n, status: 'committed', commit_version: floor + 1n, materialized: true, visibility,
        },
      }),
      reply({ kind: 'visibility_observed', version: floor + 1n, visibility }),
    );
    const receipt = await client.txCommit('shop', 5);
    assert.deepStrictEqual(receipt.visibility, expected);
    assert.deepStrictEqual(await client.waitForVisibility('shop', 'main', floor + 1n, { mode: 'strict' }), expected);
  }
});

test('a batch reply has one form of tx_id and abort_code', async () => {
  const { Batch, Query } = await builders();
  const { reply } = await codec();
  const batch = row => reply({
    kind: 'batch',
    response: {
      id: 1, results: {}, execution_plan: [], execution_time_us: 0,
      transaction: {
        tx_id: BigInt(row.tx_id), status: 'aborted', materialized: false,
        ...(row.abort_code === null ? {} : { abort_code: BigInt(row.abort_code) }),
      },
    },
  });
  const read = Batch.create('r').transactional().add('r', Query.from('items')).build();
  for (const row of INTEGERS.accepted) {
    const client = start(batch(row));
    const resp = await client.execute('shop', read);
    assert.equal(resp.transaction.tx_id, BigInt(row.tx_id), row.name);
    assert.equal(resp.transaction.abort_code,
      row.abort_code === null ? undefined : Number(row.abort_code), row.name);
  }
  for (const row of INTEGERS.refused) {
    const client = start(batch(row));
    await assert.rejects(() => client.execute('shop', read), /abort_code/, row.name);
  }
});

test('a visibility timeout keeps its positions', async () => {
  const { reply } = await codec();
  const client = start(reply({
    kind: 'as_of_visibility_timeout', fault: { code: 'as_of_visibility_timeout' },
    requested: 12n, visible_through: 10n, blocking_version: 11n,
  }));
  await assert.rejects(() => client.txCommit('shop', 5), error =>
    error instanceof wrapper.VisibilityError && error instanceof wrapper.ShamirDbError &&
    error.code === 'as_of_visibility_timeout' && !error.retryable &&
    error.requested === 12n && error.blocking_version === 11n);
});

test('operator reads are built by the builders and answered by name', async () => {
  const { reply, decodeRequest } = await codec();
  const client = start(
    reply({ kind: 'activity_page', page: { rows: [], continuation: null } }),
    reply({ kind: 'ddl_op_status', status: null }),
    reply({ kind: 'auth_keys_listed', keys: [] }),
  );
  assert.deepStrictEqual(await client.listActivity('shop', { scope: 'own', kind: 'all' }), { rows: [] });
  assert.equal(await client.getDdlOpStatus('shop', 'main', 'items', 'op-1'), null);
  assert.deepStrictEqual((await client.listAuthKeys({ forUser: 'bob' })).keys, []);
  assert.deepEqual(sent.map(s => decodeRequest(s.bytes).op), ['execute', 'get_ddl_op_status', 'list_auth_keys']);
});

test('an operator call answers with the outcome name', async () => {
  const { reply } = await codec();
  const client = start(reply({ kind: 'cancel_outcome', outcome: 'already_finished' }));
  assert.equal(await client.cancelTx('shop', 7), 'already_finished');
});

test('signing and the enrollment transcript hand the native client exact bytes', () => {
  const client = start();
  assert.equal(client.hmacTagHex(Uint8Array.of(1, 2)), '0102');
  const challenge = { challenge_id: 'c', nonce: new Uint8Array(32), expires_at_ns: 1800000000000000000n };
  const args = client.authKeyEnrollmentTranscript(new Uint8Array(32), challenge);
  assert.ok(Buffer.isBuffer(args[0]) && Buffer.isBuffer(args[2]));
  assert.deepEqual([args[1], args[3], args[4]], ['c', 1800000000000000000n, undefined]);
});

/** A connected client, so that `db(name)` has the SDK loaded. */
async function connected(...names) {
  start(...names);
  return wrapper.ShamirClient.connect({});
}

test('db(name) is the facade of the TypeScript client over this client', async () => {
  const { Query, filter } = await builders();
  const { reply, batch, decodeRequest } = await codec();
  const opened = handle => reply({ kind: 'tx_opened', tx_handle: handle, snapshot_version: 9n, isolation: 'snapshot' });
  const client = await connected(
    'dump_named', 'quickstart_row',
    opened(5n),
    reply({ kind: 'tx_batch', response: batch }),
    reply({
      kind: 'tx_committed',
      transaction: {
        tx_id: 7n, status: 'committed', commit_version: 10n, snapshot_version: 9n,
        materialized: true, visibility: 'visible',
      },
    }),
    opened(6n),
    reply({ kind: 'tx_rolled_back', tx_handle: 6n }),
  );
  const db = client.db('shop');
  assert.deepStrictEqual(await db.query('items').where(filter.eq('id', 'a')).rows(), [ROW]);

  const done = await db.tx(tx => tx.rows(Query.from('items').where(filter.eq('id', 'a'))));
  assert.equal(done.status, 'committed');
  assert.deepStrictEqual(done.value, [ROW]);
  await assert.rejects(db.tx(async () => { throw new Error('changed my mind'); }), /changed my mind/);
  assert.equal(decodeRequest(sent.at(-1).bytes).op, 'tx_rollback');
});

test('runLive hands out the handles of the TypeScript client', async () => {
  const { record, pushData } = await codec();
  const client = await connected('dump_named', 'read');
  pushes = [{
    kind: 'event',
    seq: 0n,
    data: pushData({
      variant: 'records', table: 'items', op: 'put', key: 'k', value: record.value, valuePresent: true,
      commitVersion: 4n, sourceOrdinal: 0n,
    }),
  }, { kind: 'slow_consumer', seq: 1n }, { kind: 'event', seq: 2n }];
  const db = client.db('shop');
  const { Query } = await builders();
  const { subs } = await db.runLive(db.batch('read')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' }), { maxQueuedEvents: 8 });
  assert.equal(subs.sub.maxQueuedEvents, 8);
  const first = await subs.sub.next();
  assert.equal(first.done, false);
  assert.equal(first.value.kind, 'event');
  assert.deepStrictEqual((await subs.sub.nameData(first.value)).value, { id: 'a', min: 1 });
  await assert.rejects(subs.sub.next(), error =>
    error instanceof wrapper.SubscriptionEndedError &&
    error.name === 'SubscriptionEndedError' && error.code === 'subscription_ended' &&
    error.reason.kind === 'slow_consumer' && error.reason.seq === 1 &&
    error.retryable === false && error.unknownOutcome === false);
  assert.deepEqual(await subs.sub.next(), { done: true, value: undefined });
  assert.deepEqual(subscriptionCalls.filter(([op]) => op === 'open'), [['open', 7n, true]]);
  assert.deepEqual(subscriptionCalls.filter(([op]) => op === 'close'), [['close', 7n]]);
  assert.deepEqual(pushes.map(frame => frame.seq), [2n]);
});

test('runLive handles a native overflow marker after its retained prefix without another push', async () => {
  const { Query } = await builders();
  const client = await connected('dump_named', 'read', unsubscribeGrantReply);
  const db = client.db('shop');
  pushes = [
    { kind: 'event', seq: 0n },
    { kind: 'event', seq: 1n },
    { kind: 'overflow', seq: 0n },
  ];
  const { subs } = await db.runLive(db.batch('overflow')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' }), { maxQueuedEvents: 512 });

  const retained0 = await subs.sub.next();
  const retained1 = await subs.sub.next();
  assert.deepEqual([retained0.value.kind, retained0.value.seq], ['event', 0]);
  assert.deepEqual([retained1.value.kind, retained1.value.seq], ['event', 1]);
  await assert.rejects(subs.sub.next(), error =>
    error instanceof wrapper.SubscriptionOverflowError && error.maxQueuedEvents === 512);
  assert.equal(subs.sub.dropped, 1);
  assert.deepEqual(pushes, [], 'the marker did not need a later push to trigger overflow');
  assert.deepEqual(subscriptionCalls.slice(0, 2), [['open', 7n, true], ['close', 7n]]);

  // Overflow is subscription-local: a later route still receives native pushes.
  pushes = [{ kind: 'event', seq: 0n }];
  let resolveOther;
  const other = new Promise(resolve => { resolveOther = resolve; });
  client.subscriptions.register(8n, resolveOther);
  assert.equal((await other).seq, 0);
  const beforeUnsubscribe = sent.length;
  await subs.sub.unsubscribe();
  assert.equal(sent.length, beforeUnsubscribe + 1, 'unsubscribe after overflow still sends the server op');
  assert.equal(subscriptionCalls.filter(([op, id]) => op === 'close' && id === 7n).length, 1);
  assert.deepEqual(subscriptionCalls.slice(0, 2), [['open', 7n, true], ['close', 7n]]);
});

test('runLive preserves same-sequence gap and closed frames', async () => {
  const { Query } = await builders();
  const client = await connected('dump_named', 'read');
  const db = client.db('shop');
  pushes = [
    { kind: 'gap', seq: 100n, gapAt: 50n },
    { kind: 'closed', seq: 100n },
  ];
  const { subs } = await db.runLive(db.batch('gap-closed')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' }), { maxQueuedEvents: 512 });

  const gap = await subs.sub.next();
  assert.equal(gap.value.kind, 'gap');
  assert.equal(gap.value.seq, 100);
  assert.equal(gap.value.gap_at, 50);
  await assert.rejects(subs.sub.next(), error =>
    error instanceof wrapper.SubscriptionEndedError && error.reason.kind === 'closed' && error.reason.seq === 100);
  assert.deepEqual(subscriptionCalls, [['open', 7n, true], ['close', 7n]]);
});

test('runLive detects a sequence gap before forwarding the surviving push', async () => {
  const { Query } = await builders();
  const client = await connected('dump_named', 'read');
  const db = client.db('shop');
  pushes = [
    { kind: 'event', seq: 0n },
    { kind: 'event', seq: 2n },
    { kind: 'event', seq: 3n },
  ];
  const { subs } = await db.runLive(db.batch('gap')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' }), { maxQueuedEvents: 512 });

  const retained = await subs.sub.next();
  assert.equal(retained.value.kind, 'event');
  assert.equal(retained.value.seq, 0);
  await assert.rejects(subs.sub.next(), error =>
    error instanceof wrapper.SubscriptionOverflowError && error.maxQueuedEvents === 512);
  assert.deepEqual(pushes.map(frame => frame.seq), [3n], 'the frame after the gap was not forwarded');
  assert.deepEqual(subscriptionCalls, [['open', 7n, true], ['close', 7n]]);
});

test('runLive treats a nonzero first sequence as a gap', async () => {
  const { Query } = await builders();
  const client = await connected('dump_named', 'read');
  const db = client.db('shop');
  pushes = [{ kind: 'event', seq: 4n }, { kind: 'event', seq: 5n }];
  const { subs } = await db.runLive(db.batch('initial-gap')
    .add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' }), { maxQueuedEvents: 512 });

  await assert.rejects(subs.sub.next(), error =>
    error instanceof wrapper.SubscriptionOverflowError && error.maxQueuedEvents === 512);
  assert.deepEqual(pushes.map(frame => frame.seq), [5n], 'the first nonzero frame was not forwarded');
  assert.deepEqual(subscriptionCalls, [['open', 7n, true], ['close', 7n]]);
});

test('runLive accepts the maximum public queue bound and rejects values outside it', async () => {
  const { Query } = await builders();
  const client = await connected('dump_named', 'read');
  const db = client.db('shop');
  const batch = db.batch('bounded').add('rows', Query.from('items'))
    .add('pick', Query.from('items').select(['id', 'max']))
    .subscribe('sub', { store: 'main', table: 'items' });
  const sentBeforeValidation = sent.length;
  for (const maxQueuedEvents of [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, 65_537]) {
    await assert.rejects(db.runLive(batch, { maxQueuedEvents }), RangeError);
  }
  assert.equal(sent.length, sentBeforeValidation);

  const { subs } = await db.runLive(batch, { maxQueuedEvents: 65_536 });
  assert.equal(subs.sub.maxQueuedEvents, 65_536);
});

test('subscription failure constructors are exported with the TypeScript SDK names', async () => {
  const sdk = await builders();
  const ended = new sdk.SubscriptionEndedError({ kind: 'slow_consumer', seq: 3 });
  assert.ok(ended instanceof wrapper.SubscriptionEndedError);
  assert.equal(ended.reason.seq, 3);
  const overflow = new sdk.SubscriptionOverflowError(4);
  assert.ok(overflow instanceof wrapper.SubscriptionOverflowError);
  assert.equal(overflow.maxQueuedEvents, 4);
});

test('a signal ends a call as in TypeScript', async () => {
  const { Batch, ddl } = await builders();
  const write = () => Batch.create('mk').add('mk', ddl.createDb('shop')).build();
  const early = new AbortController();
  early.abort('too late');
  const client = await connected(() => new Promise(() => {}));
  const aborted = error => error instanceof wrapper.ShamirAbortError && error.name === 'AbortError';
  await assert.rejects(client.execute('default', write(), undefined, { signal: early.signal }),
    error => aborted(error) && error.reason === 'too late' && !error.unknownOutcome);
  await assert.rejects(client.cancelTx('shop', 1, { signal: early.signal }), aborted);
  assert.equal(sent.length, 0);

  const late = new AbortController();
  const pending = client.execute('default', write(), undefined, { signal: late.signal });
  while (sent.length === 0) await new Promise(resolve => setImmediate(resolve));
  late.abort();
  await assert.rejects(pending, error => aborted(error) && wrapper.isOutcomeUnknown(error));
});

test('a REST session takes any stateless request and answers by name', async () => {
  const { reply } = await codec();
  const client = start(reply({ kind: 'pong' }));
  const rest = await client.openRestSession('localhost:8443');
  assert.deepStrictEqual(await rest.request({ op: 'ping' }), { kind: 'pong' });
});

test('receipts are reachable from this package', async () => {
  const receipt = {
    alias: 'w', repo: 'main', transaction: { commit_version: 3n },
    visibility: { state: 'pending', reason: 'timeout', visible_through: 2n, blocking_version: 3n },
  };
  const observed = await wrapper.reconcileReceipts([receipt], async () => ({ state: 'visible' }));
  assert.deepStrictEqual(observed, [{ repo: 'main', version: 3n, visibility: { state: 'visible' } }]);
});

test('changesSince and resolvePrincipal run through execute', async () => {
  const client = start();
  const batches = [];
  const answers = [
    { changes_since: { records: [{ changes_since: 4, events: [], gap_at: null, visible_through: 9 }] } },
    { u: { records: [{ users: [{ name: 'bob', principal64: 7 }] }] } },
    { u: { records: [{ users: [] }] } },
  ];
  client.execute = async (db, batch) => {
    batches.push([db, batch]);
    return { results: answers.shift() };
  };
  assert.deepStrictEqual(await client.changesSince('shop', 'main', 4, 10, true),
    { changes_since: 4n, events: [], gap_at: null, visible_through: 9n });
  assert.equal(await client.resolvePrincipal('bob'), 7n);
  await assert.rejects(() => client.resolvePrincipal('nobody'), /no such user/);
  assert.deepEqual(batches.map(([db]) => db), ['shop', 'default', 'default']);
});

test('the backup and export calls are one execute request each', async () => {
  const { decodeRequest } = await codec();
  const refused = faultReply(9);
  const client = start(refused, refused, refused, refused, refused, refused);
  const calls = [
    () => client.startBackup('shop', 'to'), () => client.backupStatus('shop'),
    () => client.cancelBackup('shop'), () => client.startExport('shop'),
    () => client.exportStatus('shop'), () => client.cancelExport('shop'),
  ];
  for (const call of calls) {
    await assert.rejects(call, error =>
      error instanceof wrapper.ShamirDbError && error.code === 'unsupported_operation');
  }
  assert.deepEqual(sent.map(s => decodeRequest(s.bytes).op), new Array(6).fill('execute'));
});

test('the log, the audit log and the metrics of the server are one execute request each', async () => {
  const { reply, decodeRequest } = await codec();
  const line = { level: 'warn', target: 'shamir_server', message: 'refused', truncated: false };
  const counts = { damaged_lines: 0, too_long_lines: 0, bytes_read: 0 };
  const event = { event: 'restore', transport: 'tcp', user: 'alice', ip_subnet: '', result: 'ok' };
  const client = start(
    reply({
      kind: 'read_log', records: [{ ...line, seq: 1n, time_ns: 5n }], continuation: 'next', ring_id: 7n,
      lost: 3n, restarted: false, ...counts, truncated: true,
    }),
    reply({
      kind: 'read_audit',
      // The details are nil as MessagePack.
      records: [{ ...event, seq: 2n, time_ns: 5n, session_id_prefix: new Uint8Array(8).fill(1), details: Uint8Array.of(0xc0) }],
      ...counts, damaged_files: [], unreadable_files: ['audit.log.1'],
    }),
    reply({
      kind: 'server_metrics',
      samples: [{ name: 'shamir_lag', labels: [], kind: 'gauge', value: { variant: 'gauge', 0: 1.5 } }],
      total: 1n, truncated: false,
    }),
  );
  // Identities, positions and times are `bigint` also when small, counters are numbers.
  assert.deepStrictEqual(await client.readLog('shop', { min_level: 'warn', from_time_ns: 5n }), {
    records: [{ ...line, seq: 1n, time_ns: 5n }], continuation: 'next', ring_id: 7n,
    lost: 3, restarted: false, ...counts, truncated: true,
  });
  const audit = await client.readAudit('shop');
  const [{ session_id_prefix: prefix, ...record }] = audit.records;
  assert.deepEqual(Array.from(prefix), new Array(8).fill(1));
  assert.deepStrictEqual({ ...audit, records: [record] }, {
    records: [{ ...event, seq: 2n, time_ns: 5n, details: null }],
    ...counts, damaged_files: [], unreadable_files: ['audit.log.1'],
  });
  assert.deepStrictEqual(await client.serverMetrics('shop', { name_prefix: 'shamir_' }), {
    samples: [{ name: 'shamir_lag', labels: [], kind: 'gauge', value: { gauge: 1.5 } }], total: 1, truncated: false,
  });
  const ops = sent.map(s => decodeRequest(s.bytes).batch.queries['0'].op);
  assert.deepEqual(ops.map(op => op.variant), ['read_log', 'read_audit', 'server_metrics']);
  assert.deepEqual([ops[0].min_level, ops[0].from_time_ns, ops[2].name_prefix], ['warn', 5, 'shamir_']);
});

test('the reads of the server itself are refused where they cannot work', async () => {
  const { reply } = await codec();
  const { readLog, readAudit, Query } = await builders();
  const own = code => error => error instanceof wrapper.ShamirDbError && error.code === code;
  // A stale continuation: the walk begins again without it.
  await assert.rejects(() => start(reply({ kind: 'error', code: 'cursor_expired' })).readAudit('shop', { continuation: 'old' }),
    error => own('cursor_expired')(error) && wrapper.isCursorHandleLost(error) && !wrapper.isOutcomeUnknown(error));
  const client = start();
  await assert.rejects(() => client.readLog('shop', { limit: 0 }), RangeError);
  await assert.rejects(() => client.readLog('shop', { from_time_ns: Date.now() * 1e6 }), RangeError);
  // Joined by hand: `Batch.build` refuses these itself.
  const beside = { id: 1, queries: { a: readLog(), b: Query.from('items').build() } };
  await assert.rejects(() => client.execute('shop', beside), own('validation'));
  await assert.rejects(() => client.txExecute('shop', 1, { id: 1, queries: { a: readAudit() } }), own('validation'));
  assert.equal(sent.length, 0);
});

test('signOp tags an operation with the key of this session', async () => {
  const { ddl, canonicalBatchOp } = await builders();
  await connected();
  const client = start();
  const op = ddl.dropTable({ hmacTagHex: () => 'other' }, 'shop', 'main', 'items');
  const signed = client.signOp('shop', op);
  assert.equal(signed.hmac, Buffer.from(canonicalBatchOp('shop', op)).toString('hex'));
  assert.equal(op.hmac, 'other');
});

test('a raw cursor request, the dictionaries and the REST session facts', async () => {
  const { reply } = await codec();
  const { cancelCursor } = await builders();
  const probing = start(reply({ kind: 'cursor_closed', cursor_id: 3n }));
  assert.equal((await probing.probeCursorOp(cancelCursor(3n))).kind, 'cursor_closed');

  const { Batch } = await builders();
  const client = await connected('dump_named', 'quickstart_row');
  await client.execute('shop', Batch.create('r').add('r', await byId()).build());
  assert.deepStrictEqual(client.dictionaries.repos(), [['shop', 'main']]);

  const rest = await client.openRestSession('localhost:8443');
  assert.equal(rest.authority, 'localhost:8443');
  assert.equal(rest.expiresAtNs, 1800000000000000000n);
  await assert.rejects(() => client.openRestSession('localhost:8443', { requestTimeoutMs: -1 }), TypeError);
});

test('a subscription can be read by callback and counts what it lost', async () => {
  const { subscribe } = await builders();
  const { record, pushData } = await codec();
  const client = start('dump_named');
  const data = pushData({
    variant: 'records', table: 'items', op: 'put', key: 'k', value: record.value, valuePresent: true,
    commitVersion: 4n, sourceOrdinal: 0n,
  });
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  pushes = [{ kind: 'event', seq: 0n, data }, { kind: 'event', seq: 3n, data }];
  const seen = await new Promise(resolve => {
    const got = [];
    subscription.on(push => {
      if (got.push(push.seq) === 2) resolve(got);
    });
  });
  assert.deepEqual(seen, [0, 3]);
  assert.equal(subscription.dropped, 2);
});

// Old code: `close()` and the stop function set the same `#done` that
// `unsubscribe()` early-returned on, so nothing reached the server.
test('unsubscribe after close or stop sends the server op', async () => {
  const { subscribe } = await builders();
  const { decodeBatch } = await codec();
  const client = start('ack');
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  subscription.close();
  // The null a pending local `nextPush` answers after a stop is not a server
  // end: the unsubscribe still has to go out.
  assert.deepEqual(await subscription.next(), { done: true, value: undefined });
  const before = sent.length;
  await subscription.unsubscribe();
  assert.equal(sent.length, before + 1, 'no unsubscribe request after local close');
  // The op targets this subscription's id, not the batch slot of another one:
  // the sole query of the batch is the unsubscribe of sub 7. The decoded
  // `QueryEntry` carries its op as the `BatchOp` object; the Unsubscribe
  // member holds the exact u64 sub id.
  const ops = Object.values(decodeBatch(sent[before].bytes).queries);
  assert.equal(ops.length, 1);
  assert.equal(BigInt(ops[0].op.unsubscribe), 7n);
  // The confirmed success of the first call ends it: no second op.
  await subscription.unsubscribe();
  assert.equal(sent.length, before + 1);
  // `close` is idempotent: one local closeSubscription for every path.
  assert.deepEqual(subscriptionCalls, [['open', 7n], ['close', 7n]]);
});

test('a pending name after local close does not deliver its push', async () => {
  const { Subscription } = require('../../js/facade/subscription.js');
  let resolveStarted;
  const started = new Promise(resolve => { resolveStarted = resolve; });
  let resolveName;
  const naming = new Promise(resolve => { resolveName = resolve; });
  const native = {
    nextPush: () => Promise.resolve({ kind: 'event', seq: 0n, data: Buffer.from([1]) }),
    closeSubscription: () => undefined,
  };
  const subscription = new Subscription({
    native, client: {}, db: 'shop', id: 7n,
    name: () => { resolveStarted(); return naming; },
  });
  const pending = subscription.next();
  await started;
  subscription.close();
  resolveName({ value: 'late' });
  assert.deepEqual(await pending, { done: true, value: undefined });
});

test('a stop between a push and its callback keeps the callback out', async () => {
  const { Subscription } = require('../../js/facade/subscription.js');
  let resolveStarted;
  const started = new Promise(resolve => { resolveStarted = resolve; });
  let resolveName;
  const naming = new Promise(resolve => { resolveName = resolve; });
  const subscription = new Subscription({
    native: {
      nextPush: () => Promise.resolve({ kind: 'event', seq: 0n, data: Buffer.from([1]) }),
      closeSubscription: () => undefined,
    },
    client: {}, db: 'shop', id: 7n,
    name: () => { resolveStarted(); return naming; },
  });
  const seen = [];
  const stop = subscription.on(push => seen.push(push));
  await started;
  // Runs behind the pull that names the push and before the callback loop.
  naming.then(stop);
  resolveName({ value: 'late' });
  assert.deepEqual(await subscription.next(), { done: true, value: undefined });
  await new Promise(resolve => { setImmediate(resolve); });
  assert.deepEqual(seen, []);
});

test('a slow_consumer that arrives after a local close leaves nothing to unsubscribe', async () => {
  const { Subscription } = require('../../js/facade/subscription.js');
  let release;
  let entered;
  const parked = new Promise(resolve => { entered = resolve; });
  const requests = [];
  const subscription = new Subscription({
    native: {
      nextPush: () => { entered(); return new Promise(resolve => { release = resolve; }); },
      closeSubscription: () => undefined,
    },
    client: { execute: async (...args) => { requests.push(args); } },
    db: 'shop', id: 7n, name: () => { throw new Error('no data to name'); },
  });
  const pending = subscription.next();
  await parked;
  subscription.close();
  release({ kind: 'slow_consumer', seq: 0n });
  assert.deepEqual(await pending, { done: true, value: undefined });
  await subscription.unsubscribe();
  assert.deepEqual(requests, []);
});

test('the stop function of on() before unsubscribe() sends the op', async () => {
  const { subscribe } = await builders();
  const { decodeBatch } = await codec();
  const client = start('ack');
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  // The callback loop's first `next()` waits on this push until released, so
  // the test controls when the pump drains instead of spinning on setImmediate.
  let release;
  // `stop()` must only run once the loop's pull is parked INSIDE `#pull`
  // awaiting the held push; earlier, `#done` would already be set when
  // `#pull` runs and it would return DONE without ever seeing the null.
  const parked = new Promise(resolve => {
    holdPush = { entered: resolve, promise: new Promise(r => { release = r; }) };
  });
  const stop = subscription.on(() => {});
  await parked;
  stop();
  // The null releases the parked pull of the callback loop; draining the
  // serialized `#pull` BEFORE `unsubscribe` proves it is a local end, not a
  // server one, so the unsubscribe still has to go out afterwards.
  release(null);
  assert.deepEqual(await subscription.next(), { done: true, value: undefined });
  const before = sent.length;
  await subscription.unsubscribe();
  // Exactly one server op, targeting this subscription's id.
  const ops = Object.values(decodeBatch(sent[before].bytes).queries);
  assert.equal(sent.length, before + 1);
  assert.equal(ops.length, 1);
  assert.equal(BigInt(ops[0].op.unsubscribe), 7n);
  assert.deepEqual(subscriptionCalls, [['open', 7n], ['close', 7n]]);
});

test('concurrent unsubscribe calls send one request', async () => {
  const { subscribe } = await builders();
  const client = start('ack');
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  const before = sent.length;
  await Promise.all([subscription.unsubscribe(), subscription.unsubscribe()]);
  assert.equal(sent.length, before + 1);
});

test('unsubscribe after a server end sends nothing', async () => {
  const { subscribe } = await builders();
  const client = start();
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  pushes = [{ kind: 'closed', seq: 1n }];
  assert.deepEqual(await subscription.next(), { done: true, value: undefined });
  const before = sent.length;
  await subscription.unsubscribe();
  assert.equal(sent.length, before);
});

test('a failed unsubscribe propagates and a retry sends again', async () => {
  const { subscribe } = await builders();
  const { decodeBatch } = await codec();
  const client = start(new Error('connection lost'), 'ack');
  const subscription = await client.subscription('shop', subscribe({ table: 'items' }), 7);
  await assert.rejects(() => subscription.unsubscribe(), /connection lost/);
  await subscription.unsubscribe();
  // The failed attempt and the retry each went out; the old code's retry
  // found the stream closed by the `finally` and sent nothing.
  assert.equal(sent.length, 2);
  // Both attempts target this subscription's id: no stale handle send goes
  // to a replacement that took the route over. Each entry's op is the
  // decoded `BatchOp` object; Unsubscribe carries the exact u64 sub id.
  for (const { bytes } of sent) {
    const ops = Object.values(decodeBatch(bytes).queries);
    assert.equal(ops.length, 1);
    assert.equal(BigInt(ops[0].op.unsubscribe), 7n);
  }
  assert.deepEqual(subscriptionCalls, [['open', 7n], ['close', 7n]]);
});

test('a refused batch that applies operation by operation is unknown, not retryable', async () => {
  const { Batch, ddl } = await builders();
  const one = () => Batch.create('w').add('a', ddl.createDb('a')).build();
  const two = () => Batch.create('w').add('a', ddl.createDb('a')).add('b', ddl.createDb('b')).build();
  await assert.rejects(() => start(faultReply(15)).execute('default', two()), error =>
    error instanceof wrapper.ShamirDbError && wrapper.isOutcomeUnknown(error) && !error.retryable);
  // `server_busy` comes before the first change of an operation, `tx_conflict` may not.
  await assert.rejects(() => start(faultReply(70)).execute('default', one()), error =>
    error.unknownOutcome === false && error.retryable);
  await assert.rejects(() => start(faultReply(15)).execute('default', one()), error =>
    wrapper.isOutcomeUnknown(error) && !error.retryable);
});

test('a numeric dictionary dump refusal leaves every request known not-applied', async () => {
  const { Batch, ddl, write } = await builders();
  const twoWrites = Batch.create('w').add('a', write.insert('items', { age: 1 }))
    .add('b', write.insert('items', { age: 2 })).build();
  const index = Batch.create('i').add('i', ddl.createIndex('by_age', 'items', [['age']])).build();
  for (const batch of [twoWrites, index]) {
    const error = await refused(start(faultReply(0)), client => client.execute('shop', batch));
    assert.equal(error.code, 'invalid_request');
    assert.equal(error.unknownOutcome, false);
    assert.equal(wrapper.isOutcomeUnknown(error), false);
  }
});

test('a refusal is judged by the request it answers', async () => {
  const { Batch, Query, subscribe, write } = await builders();
  const insert = () => Batch.create('w').add('w', write.insert('items', {})).build();
  const beside = { ...Batch.create('w').add('w', write.insert('items', {}))
    .add('s', subscribe({ table: 'items' })).build(), transactional: true };
  const read = Batch.create('r').add('r', Query.from('items')).build();
  for (const [batch, code, unknown] of [
    // The write-ahead log does not say whether the write is there.
    [insert(), 17, true],
    // Subscriptions start when the write beside them is committed.
    [beside, 40, true],
    [beside, 7, false],
    // The deadline is asked for the last time before the commit.
    [insert(), 75, false],
  ]) {
    const error = await refused(start('dump_named', faultReply(code)), client => client.execute('shop', batch));
    assert.equal(error.unknownOutcome, unknown, error.code);
    assert.equal(wrapper.isOutcomeUnknown(error), unknown, error.code);
  }
  const reading = await refused(start(faultReply(10)), client => client.execute('shop', read));
  assert.equal(wrapper.isOutcomeUnknown(reading), false);
  for (const code of [72, 3, 104]) {
    const error = await refused(start(faultReply(code)), client => client.txCommit('shop', 7));
    assert.equal(error.unknownOutcome, true, error.code);
    assert.equal(wrapper.isOutcomeUnknown(error), true, error.code);
  }
});

test('a batch with a stored call is not sent again for a stale dictionary', async () => {
  const { Batch, call } = await builders();
  const client = start(faultReply(2));
  await assert.rejects(() => client.execute('shop', Batch.create('c').add('c', call('report', [])).build()), error =>
    error.code === 'dictionary_mismatch' && wrapper.isOutcomeUnknown(error));
  assert.equal(sent.length, 1);
});

test('a marked dictionary fence dumps and retries a batch with a stored call once', async () => {
  const { Batch, call } = await builders();
  const client = start(
    Buffer.from([0x81, 0x0e, 0x82, 0x00, 0x02, 0x02, 0x00]),
    'dump_named',
    'ack',
  );
  await client.execute('shop', Batch.create('c').add('c', call('report', [])).build());
  assert.equal(sent.length, 3);
  assert.equal(sent[1].bytes.toString('hex'), hex('dump'));
  assert.equal(sent[0].db, 'shop');
  assert.equal(sent[2].db, 'shop');
});

test('a schema that was read is set again with the same bytes', async () => {
  const { Batch, ddl, filter, float } = await builders();
  const rules = [
    ddl.field(['max']).int().default(filter.fn('math/abs', [filter.ref(['blob', 'min'])])).build(),
    ddl.field(['ratio']).f64().min(float(0)).max(5).oneOf([float(1), { min: float(2) }]).default(float(1)).build(),
    ddl.field(['id']).any().default([1, float(2), null]).build(),
    ddl.field(['min']).any().default(filter.cond(filter.eq('id', 1), filter.ref('max'), null)).build(),
  ];
  const setting = schema => Batch.create('s').add('s', ddl.setTableSchema('items', schema)).build();
  const client = start('dump_named', 'ack');
  await client.execute('shop', setting(rules));
  const set = sent[1].bytes.toString('hex');
  // Table and repository stand before the rules, the options of the batch behind them.
  const table = '00a56974656d7301a46d61696e02';
  const [, after] = set.split(table);
  const schema = after.slice(0, after.indexOf('01c308c20a8a'));
  script.push(
    Buffer.from(`81038100840000018100810191811282003701 84${table}${schema}0301 02900400`.replaceAll(' ', ''), 'hex'),
    'ack',
  );
  const { results } = await client.execute('shop', Batch.create('g').add('g', ddl.getTableSchema('items')).build());
  const read = results.g.records[0].schema;
  assert.deepEqual(read[0].default, { $fn: { name: 'math/abs', args: [{ $ref: ['blob', 'min'] }] } });
  // It is a float to the client and a number to everybody else.
  assert.equal(read[1].default + 1, 2);
  assert.equal(JSON.stringify(read[1].one_of), '[1,{"min":2}]');
  await client.execute('shop', setting(read));
  assert.equal(sent.at(-1).bytes.toString('hex'), set);
});

test('an operator write refused after it ran is unknown', async () => {
  const client = start(faultReply(59));
  await assert.rejects(() => client.startBackup('shop', 'to'), error =>
    error instanceof wrapper.ShamirDbError && wrapper.isOutcomeUnknown(error) && !error.retryable);
});
