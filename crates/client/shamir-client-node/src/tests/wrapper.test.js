'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const Module = require('node:module');
const codec = require('@msgpack/msgpack');
const { encode } = codec;
const numeric = require('../../js/numeric.js');
const { operations } = require('../../js/operations.js');
let decodedInputs = [];

// These are codec-boundary responses, not examples of query construction.
// `execute` is covered by execute.test.js.
let response;
let nativeCalls = [];
let nativeFailure;
let restFailure;
const restSession = {
  async ping() { if (restFailure) throw new Error(restFailure); },
};
class NativeClient {
  static async connectWs(o) { nativeCalls.push(['connectWs', o]); return new NativeClient(); }
  static async connectQuic(o) { nativeCalls.push(['connectQuic', o]); return new NativeClient(); }
  static async connectPlain(o) {
    nativeCalls.push(['connectPlain', o]);
    if (nativeFailure) throw new Error(nativeFailure);
    return new NativeClient();
  }
  static async connectLocal(o) { nativeCalls.push(['connectLocal', o]); return new NativeClient(); }
  static async connectWsBrowser(o) { nativeCalls.push(['connectWsBrowser', o]); return new NativeClient(); }
  static async connectKey(o) { nativeCalls.push(['connectKey', o]); return new NativeClient(); }
  static async connectKeyWs(o) { nativeCalls.push(['connectKeyWs', o]); return new NativeClient(); }
  static async connectKeyQuic(o) { nativeCalls.push(['connectKeyQuic', o]); return new NativeClient(); }
  static async connectKeyPlain(o) { nativeCalls.push(['connectKeyPlain', o]); return new NativeClient(); }
  static async connectKeyLocal(o) { nativeCalls.push(['connectKeyLocal', o]); return new NativeClient(); }
  static async connectKeyWsBrowser(o) { nativeCalls.push(['connectKeyWsBrowser', o]); return new NativeClient(); }
  async reconnectWsBrowser(o) { nativeCalls.push(['reconnectWsBrowser', o]); return new NativeClient(); }
  async setSuperuser(...args) { nativeCalls.push(['setSuperuser', args]); return response; }
  async cancelTx(...args) { nativeCalls.push(['cancelTx', args]); return response; }
  async reconnect(o) { nativeCalls.push(['reconnect', o]); return new NativeClient(); }
  async reconnectWs(o) { nativeCalls.push(['reconnectWs', o]); return new NativeClient(); }
  async reconnectQuic(o) { nativeCalls.push(['reconnectQuic', o]); return new NativeClient(); }
  async reconnectPlain(o) { nativeCalls.push(['reconnectPlain', o]); return new NativeClient(); }
  async reconnectLocal(o) { nativeCalls.push(['reconnectLocal', o]); return new NativeClient(); }
  reconnectState() {
    return { reconnect: async (o) => { nativeCalls.push(['state.reconnect', o]); return new NativeClient(); } };
  }
  async createScramUser() { return response; }
  async execute() { return response; }
  async repl() { return response; }
  async setReplicator() { return response; }
  async logout(...args) { nativeCalls.push(['logout', args]); return response; }
  async kickSessions(...args) { nativeCalls.push(['kickSessions', args]); return response; }
  async ping() { if (nativeFailure) throw new Error(nativeFailure); }
  async openRestSession(...args) { nativeCalls.push(['openRestSession', ...args]); return restSession; }
  async changePassword(...args) { nativeCalls.push(['changePassword', args]); return response; }
}

const OUTCOME_RULES = path.join(__dirname, '../../../../../docs/guide-docs/client-server-protocol-spec/request_outcome_rules.json');
const load = Module._load;
let wrapper;
try {
  Module._load = function (request, parent, isMain) {
    if (request === '../native/index.js') return {
      ShamirClient: NativeClient,
    };
    if (request === '@msgpack/msgpack') return {
      ...codec,
      decode(input, options) { decodedInputs.push(input); return codec.decode(input, options); },
    };
    return load.call(this, request, parent, isMain);
  };
  wrapper = require('../../js/wrapper.js');
} finally {
  Module._load = load;
}

test('shared request outcome lists match the committed corpus', () => {
  const rules = JSON.parse(fs.readFileSync(OUTCOME_RULES, 'utf8'));
  assert.deepEqual([...wrapper.UNKNOWN_OUTCOME_CODES].sort(), [...rules.unknown_outcome_codes].sort());
  assert.deepEqual([...wrapper.SPENT_REQUESTS].sort(), [...rules.spent_requests].sort());
  assert.equal(wrapper.SPENT_REQUESTS.has('change_password_verify'), true);
});
test('raw user ID colliding with a kind-only error is returned unchanged', async () => {
  response = Buffer.from([0x82, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5, 0x65,
    0x72, 0x72, 0x6f, 0x72, 0xa1, 0x78, 0xa1, 0x79]);
  assert.strictEqual(await new wrapper.ShamirClient().createScramUser('u', 'p', []), response);
});

test('raw response methods preserve successes and throw typed errors', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ repl_kind: 'events', events: new Uint8Array([1, 2]) }));
  assert.strictEqual(await client.repl(Buffer.alloc(0)), response);
  const truncated = Buffer.from([0x83, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5,
    0x65, 0x72, 0x72, 0x6f, 0x72]);
  response = truncated;
  assert.strictEqual(await client.repl(Buffer.alloc(0)), truncated);
  response = errorBuf(10, { 2: 3 });
  for (const call of [() => client.repl(Buffer.alloc(0)),
    () => client.createScramUser('u', 'p', []), () => client.setReplicator('u', true)]) {
    await assert.rejects(call, error => error instanceof wrapper.ShamirDbError &&
      error.code === 'internal' && error.detail === ' repo=3' && !error.retryable);
  }
});

test('raw successes are not decoded', async () => {
  const client = new wrapper.ShamirClient();
  decodedInputs = [];
  response = Buffer.from(encode({ repl_kind: 'events', events: new Uint8Array([1, 2]) }));
  assert.strictEqual(await client.repl(Buffer.alloc(0)), response);
  response = Buffer.alloc(16, 7);
  assert.strictEqual(await client.createScramUser('u', 'p', []), response);
  assert.equal(decodedInputs.length, 0);
});

const SECRET = 'S3CR3T-distinct-value';
const SECRET_BYTES = Buffer.from(SECRET);
const PIN = Buffer.alloc(32, 1);
// 32-byte seed that spells the secret marker, so a leak is recognisable.
const SEED = Buffer.concat([SECRET_BYTES, Buffer.alloc(32 - SECRET_BYTES.length, 7)]);
const KEY = { username: 'u', kid: 'k', privateKey: SEED, trustedPin: PIN };
// DbResponse::Error with numeric-key markers: {14: {0: faultCode, ...}}, as the Rust encoder emits them.
const errorBuf = (code, extra = {}) => {
  const members = { 0: code, ...extra };
  const faultKeys = Object.keys(members).sort((a, b) => a - b);
  const fault = Buffer.concat(faultKeys.flatMap(k => {
    const value = members[k];
    const key = Number(k) < 16 ? Buffer.from([Number(k)]) : Buffer.from([0xcc, Number(k)]);
    const payload = typeof value === 'string'
      ? Buffer.from([0xa0 + value.length, ...Buffer.from(value)])
      : value < 0x80 ? Buffer.from([value])
        : value < 0x100 ? Buffer.from([0xcc, value]) : Buffer.from([0xcd, value >> 8, value & 0xff]);
    return [key, payload];
  }));
  return Buffer.concat([Buffer.from([0x81, 0x0e, 0x80 + faultKeys.length]), fault]);
};
test('a numeric code of a newer server keeps its number', async () => {
  response = errorBuf(65535);
  const client = new wrapper.ShamirClient();
  for (const [call, unknown] of [[() => client.repl(Buffer.alloc(0)), false], [() => client.setReplicator('u', true), true]]) {
    await assert.rejects(call, error => error instanceof wrapper.ShamirDbError
      && error.code === 'unknown_fault(65535)' && error.detail === 'unknown fault code 65535 of a newer server'
      && error.retryable === false && wrapper.isOutcomeUnknown(error) === unknown);
  }
});
test('a named code of a newer server is not retryable, and its reply states the outcome', async () => {
  await assert.rejects(() => wrapper.fromNamedReply({
    kind: 'error',
    code: 'unknown_fault(65535)',
    message: 'unknown server fault',
    outcome: 'not_applied',
    retryable: true,
    fault: { code: 'unknown_fault(65535)' },
  }), error => error instanceof wrapper.ShamirDbError && error.code === 'unknown_fault(65535)'
    && error.retryable === false && error.unknownOutcome === false);
});
test('repl preserves abort reason identity before dispatch', async () => {
  const reason = { marker: 'abort reason identity' };
  const controller = new AbortController();
  controller.abort(reason);
  await assert.rejects(() => new wrapper.ShamirClient().repl(Buffer.alloc(0), { signal: controller.signal }),
    error => error instanceof wrapper.ShamirAbortError && error.reason === reason && !error.unknownOutcome);
});
test('raw createScramUser keeps the native unknown outcome without the peer', async () => {
  response = errorBuf(70, { 11: 'unknown' });
  await assert.rejects(() => new wrapper.ShamirClient().createScramUser('u', 'p', ['roles']), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'server_busy'
      && error.unknownOutcome === true && error.retryable === false && error.clientAction === undefined);
});

test('native txCommit marker remains unknown without peer or native executor', async () => {
  response = errorBuf(72, { 11: 'unknown' });
  let error;
  await assert.rejects(() => new wrapper.ShamirClient().createScramUser('u', 'p', ['roles']), caught => {
    error = caught;
    return caught instanceof wrapper.ShamirDbError && caught.code === 'tx_not_found'
      && caught.unknownOutcome === true;
  });
  const executor = { withSignal() { return this; }, txCommit: () => Promise.reject(error) };
  const txCommit = operations({
    native: {},
    executorFor: async () => executor,
    ownError: caught => caught,
    throwIfError: () => {},
    faultError: () => {},
  }).txCommit;
  await assert.rejects(() => txCommit.call({}, 'db', 7), caught =>
    caught === error && caught.unknownOutcome === true && wrapper.isOutcomeUnknown(caught));
});

test('raw createScramUser does not infer unknown from unknown fault code 128', async () => {
  response = errorBuf(128);
  await assert.rejects(() => new wrapper.ShamirClient().createScramUser('u', 'p', ['roles']), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'unknown_fault(128)'
      && wrapper.isOutcomeUnknown(error));
});
test('native refusal metadata keeps spent challenges and marked dictionary controls safe', async () => {
  const { Batch, Query, call } = await import('@shamir/client');
  const callRequest = {
    op: 'execute',
    batch: Batch.create('c').add('c', call('report', [])).build(),
  };
  const readRequest = {
    op: 'execute',
    batch: Batch.create('r').add('r', Query.from('items')).build(),
  };

  response = errorBuf(70, { 11: 'not_applied' });
  await assert.rejects(() => new wrapper.ShamirClient().createScramUser('u', 'p', ['roles']), error =>
    error instanceof wrapper.ShamirDbError && error.unknownOutcome === false
      && error.retryable === true && error.clientAction === 'retry_with_backoff');

  await assert.rejects(() => new wrapper.ShamirClient().changePassword('old', 'new', 'keep_active'), error =>
    error instanceof wrapper.ShamirDbError && error.unknownOutcome === false && error.retryable === false);

  response = errorBuf(2, { 11: 'not_applied', 2: 0 });
  let dictionary;
  await assert.rejects(() => new wrapper.ShamirClient().createScramUser('u', 'p', ['roles']), error => {
    dictionary = error;
    return error instanceof wrapper.ShamirDbError && error.unknownOutcome === false;
  });
  assert.strictEqual(await numeric.refused(dictionary, callRequest), dictionary);
  assert.equal(dictionary.repo, 0);
  assert.equal(dictionary.unknownOutcome, false);

  response = errorBuf(2, { 11: 'not_applied' });
  let unmarked;
  await assert.rejects(() => new wrapper.ShamirClient().createScramUser('u', 'p', ['roles']), error => {
    unmarked = error;
    return error instanceof wrapper.ShamirDbError && error.unknownOutcome === false;
  });
  assert.strictEqual(await numeric.refused(unmarked, callRequest), unmarked);
  assert.equal(unmarked.unknownOutcome, false);

  const markedFence = new wrapper.ShamirDbError('dictionary_mismatch', '');
  numeric.serverRefusals.set(markedFence, { repo: 0 });
  assert.strictEqual(await numeric.refused(markedFence, callRequest), markedFence);
  assert.equal(markedFence.repo, 0);
  assert.equal(markedFence.unknownOutcome, false);

  const unmarkedCall = new wrapper.ShamirDbError('dictionary_mismatch', '');
  numeric.serverRefusals.set(unmarkedCall, {});
  assert.strictEqual(await numeric.refused(unmarkedCall, callRequest), unmarkedCall);
  assert.equal(unmarkedCall.repo, undefined);
  assert.equal(unmarkedCall.unknownOutcome, true);
  assert.equal(unmarkedCall.retryable, false);

  const unmarkedRead = new wrapper.ShamirDbError('dictionary_mismatch', '');
  numeric.serverRefusals.set(unmarkedRead, {});
  assert.strictEqual(await numeric.refused(unmarkedRead, readRequest), unmarkedRead);
  assert.equal(unmarkedRead.unknownOutcome, false);

  const unknown = Object.assign(new wrapper.ShamirDbError('server_busy', ''), {
    unknownOutcome: true,
    clientAction: 'retry_with_backoff',
  });
  numeric.serverRefusals.set(unknown, []);
  assert.strictEqual(await numeric.refused(unknown, { op: 'execute', batch: {} }), unknown);
  assert.equal(unknown.retryable, false);
  assert.equal(unknown.clientAction, undefined);

  assert.strictEqual(wrapper.SPENT_REQUESTS, numeric.SPENT_REQUESTS);
  for (const op of numeric.SPENT_REQUESTS) {
    const retry = Object.assign(new wrapper.ShamirDbError('server_busy', ''), {
      unknownOutcome: false,
      clientAction: 'retry_with_backoff',
    });
    numeric.serverRefusals.set(retry, []);
    assert.strictEqual(await numeric.refused(retry, { op }), retry);
    assert.equal(retry.unknownOutcome, false);
    assert.equal(retry.retryable, false);
    assert.equal(retry.clientAction, undefined);
  }
});
test('a nesting refusal keeps its limit and is not retryable', async () => {
  response = errorBuf(85, { 9: 64 });
  const batch = { id: 'n', queries: {} };
  for (const call of [() => new wrapper.ShamirClient().repl(Buffer.alloc(0)),
    () => new wrapper.ShamirClient().execute('db', batch)]) {
    await assert.rejects(call, error =>
      error instanceof wrapper.ShamirDbError && error.code === 'nesting_too_deep' &&
      error.retryable === false && error.detail.includes('limit=64'));
  }
});
test('new statics return wrapped instances and forward options', async () => {
  const opts = {
    connectWs: { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET },
    connectQuic: { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET },
    connectPlain: { host: '127.0.0.1', port: 1, username: 'u', password: SECRET },
    connectLocal: { addr: '/tmp/s', username: 'u', password: SECRET },
    connectWsBrowser: { host: 'h', port: 1, serverName: 's', origin: 'https://app.test', username: 'u', password: SECRET },
    connectKey: { ...KEY, host: 'h', port: 1, serverName: 's', authority: 'h:1' },
    connectKeyWs: { ...KEY, host: 'h', port: 1, serverName: 's', authority: 'h:1' },
    connectKeyQuic: { ...KEY, host: 'h', port: 1, serverName: 's', authority: 'h:1' },
    connectKeyPlain: { ...KEY, host: '127.0.0.1', port: 1 },
    connectKeyLocal: { ...KEY, addr: '/tmp/s' },
    connectKeyWsBrowser: { ...KEY, host: 'h', port: 1, serverName: 's', origin: 'https://app.test' },
  };
  for (const [name, o] of Object.entries(opts)) {
    nativeCalls = [];
    const client = await wrapper.ShamirClient[name](o);
    assert.ok(client instanceof wrapper.ShamirClient, name);
    assert.deepEqual(nativeCalls.map(c => c[0]), [name]);
    assert.strictEqual(nativeCalls[0][1], o);
  }
});

test('validation rejects with TypeError, leaks no secret, skips native', async () => {
  const cases = [
    ['connectKey', { ...KEY, privateKey: SECRET_BYTES, host: 'h', port: 1, serverName: 's', authority: 'h:1' }],
    ['connectKey', { ...KEY, privateKey: SECRET, host: 'h', port: 1, serverName: 's', authority: 'h:1' }],
    ['connectKey', { ...KEY, trustedPin: undefined, host: 'h', port: 1, serverName: 's', authority: 'h:1' }],
    ['connectKeyWs', { ...KEY, host: 'h', port: 1, serverName: 's', authority: 5 }],
    ['connectKeyWs', { ...KEY, host: 'h', port: 1, authority: 'h:1' }],
    ['connectKeyPlain', { ...KEY, kid: 5, host: 'h', port: 1, authority: 'h:1' }],
    ['connectKeyLocal', { ...KEY, addr: 5 }],
    ['connectKeyLocal', { ...KEY, addr: '/tmp/s', authority: 5 }],
    ['connectKeyWsBrowser', { ...KEY, host: 'h', port: 1, serverName: 's' }],
    ['connectKeyWsBrowser', { ...KEY, host: 'h', port: 1, serverName: 's', origin: 'https://app.test', caPem: 7 }],
    ['connectPlain', { host: '127.0.0.1', port: 1, username: 'u', password: 5 }],
    ['connectPlain', { host: '127.0.0.1', port: 1, username: 'u', password: SECRET, trustedPin: SECRET_BYTES }],
    ['connectLocal', { addr: 5, username: 'u', password: SECRET }],
    ['connectWs', null],
    ['connectQuic', { host: 'h', port: 1, username: 'u', password: SECRET }],
    ['connectKeyQuic', { ...KEY, host: 'h', port: 1, authority: 'h:1' }],
    ['connectWsBrowser', { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET }],
    ['connectWsBrowser', { host: 'h', port: 1, serverName: 's', origin: 42, username: 'u', password: SECRET }],
    ['connectWsBrowser', { host: 'h', port: 1, serverName: 's', origin: 'https://app.test', username: 'u', password: SECRET, caPem: 7 }],
  ];
  for (const [name, o] of cases) {
    nativeCalls = [];
    await assert.rejects(() => wrapper.ShamirClient[name](o), error => {
      assert.ok(error instanceof TypeError);
      assert.ok(!error.message.includes(SECRET));
      return true;
    });
    assert.equal(nativeCalls.length, 0);
  }
  await assert.rejects(() => wrapper.ShamirClient.connectKey(
    { ...KEY, privateKey: Buffer.alloc(31), host: 'h', port: 1, serverName: 's', authority: 'h:1' }),
  { message: 'privateKey must be 32 bytes' });
  await assert.rejects(() => wrapper.ShamirClient.connectKeyLocal(
    { ...KEY, trustedPin: Buffer.alloc(31), addr: '/tmp/s' }),
  { message: 'trustedPin must be 32 bytes' });
  await assert.rejects(() => wrapper.ShamirClient.connectWsBrowser(
    { host: 'h', port: 1, serverName: 's', username: 'u', password: SECRET }),
  { message: 'origin must be a string' });
});

test('reconnect methods validate, forward options and return wrapped instances', async () => {
  const good = {
    reconnect: { host: 'h', port: 1, serverName: 's' },
    reconnectWs: { host: 'h', port: 1, serverName: 's' },
    reconnectQuic: { host: 'h', port: 1, serverName: 's' },
    reconnectPlain: { host: '127.0.0.1', port: 1 },
    reconnectLocal: { addr: '/tmp/s' },
    reconnectWsBrowser: { host: 'h', port: 1, serverName: 's' },
  };
  const client = await wrapper.ShamirClient.connectKeyLocal({ ...KEY, addr: '/tmp/s' });
  for (const [name, o] of Object.entries(good)) {
    nativeCalls = [];
    const next = await client[name](o);
    assert.ok(next instanceof wrapper.ShamirClient, name);
    assert.notStrictEqual(next, client);
    assert.deepEqual(nativeCalls, [[name, o]]);
  }
  const bad = [
    ['reconnect', null],
    ['reconnect', { host: 'h', port: 1 }],
    ['reconnectWs', { host: 'h', port: '1', serverName: 's' }],
    ['reconnectQuic', { host: 'h', port: 1 }],
    ['reconnectPlain', { host: 5, port: 1 }],
    ['reconnectLocal', {}],
  ];
  for (const [name, o] of bad) {
    nativeCalls = [];
    await assert.rejects(() => client[name](o), TypeError);
    assert.equal(nativeCalls.length, 0);
  }
});

test('key login with a signer: its bytes are passed on, its error is the cause', async () => {
  const options = { username: 'u', kid: 'k', trustedPin: PIN, addr: '/tmp/s', publicKey: Buffer.alloc(32, 2) };
  nativeCalls = [];
  await wrapper.ShamirClient.connectKeyLocal({ ...options, sign: (m) => new Uint8Array(m) });
  const signed = await nativeCalls[0][1].sign(Buffer.from([1, 2]));
  assert.ok(Buffer.isBuffer(signed));
  assert.deepEqual([...signed], [1, 2]);

  const failure = new Error('the key service is down');
  const native = NativeClient.connectKeyLocal;
  NativeClient.connectKeyLocal = async (o) => o.sign(Buffer.alloc(1));
  try {
    await assert.rejects(
      () => wrapper.ShamirClient.connectKeyLocal({ ...options, sign: () => { throw failure; } }),
      (error) => error === failure && error.cause === failure);
  } finally {
    NativeClient.connectKeyLocal = native;
  }
  nativeCalls = [];
  for (const bad of [
    { ...options },
    { ...options, sign: 'no' },
    { ...options, sign: () => null, publicKey: Buffer.alloc(31) },
    { ...options, sign: () => null, privateKey: SEED },
  ]) {
    await assert.rejects(() => wrapper.ShamirClient.connectKeyLocal(bad), TypeError);
  }
  assert.equal(nativeCalls.length, 0);
});

test('an exported state validates, wraps its client and shows nothing', async () => {
  const state = new wrapper.ShamirClient().reconnectState();
  assert.ok(state instanceof wrapper.ReconnectState);
  assert.equal(String(state), 'ReconnectState(<REDACTED>)');
  assert.equal(JSON.stringify({ state }), '{"state":"<REDACTED>"}');
  nativeCalls = [];
  await assert.rejects(() => state.reconnect({ host: 'h', port: 1 }), TypeError);
  assert.equal(nativeCalls.length, 0);
  const next = await state.reconnect({ host: 'h', port: 1, serverName: 's' });
  assert.ok(next instanceof wrapper.ShamirClient);
});

test('a logged-out client exports no state', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ 0: 1 }));
  await client.logout().catch(() => undefined);
  assert.throws(() => client.reconnectState(), wrapper.LoggedOutError);
});

test('the ticket API is gone', () => {
  for (const name of ['resume', 'resumeWs', 'resumeWsBrowser', 'resumePlain', 'resumeLocal']) {
    assert.equal(wrapper.ShamirClient[name], undefined, name);
  }
  assert.equal(wrapper.ShamirClient.prototype.resumptionTicket, undefined);
});

test('exports are the wrapped classes and functions', () => {
  assert.ok(wrapper.ShamirClient.prototype instanceof NativeClient);
  assert.notEqual(wrapper.ShamirClient, NativeClient);
});

test('changePassword sends nothing without an explicit key choice', async () => {
  const client = new wrapper.ShamirClient();
  for (const args of [
    [SECRET, SECRET], [SECRET, SECRET, undefined], [SECRET, SECRET, 'keep'],
    [SECRET, SECRET, 'KEEP_ACTIVE'], [5, SECRET, 'keep_active'], [SECRET, 5, 'revoke_all'],
  ]) {
    nativeCalls = [];
    await assert.rejects(() => client.changePassword(...args), error => {
      assert.ok(error instanceof TypeError);
      assert.ok(!error.message.includes(SECRET));
      return true;
    });
    assert.equal(nativeCalls.length, 0);
  }
  await assert.rejects(() => client.changePassword('o', 'n'), /keep_active.*revoke_all/);
});

test('changePassword forwards the choice and throws the server refusal', async () => {
  const client = new wrapper.ShamirClient();
  for (const choice of ['keep_active', 'revoke_all']) {
    nativeCalls = [];
    response = Buffer.from([0x15]);
    assert.equal(await client.changePassword('old', 'new', choice), undefined);
    assert.deepEqual(nativeCalls, [['changePassword', ['old', 'new', choice]]]);
  }
  response = errorBuf(3);
  await assert.rejects(() => client.changePassword('old', 'new', 'keep_active'), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'access_denied');
});

test('unknown server and changed password are typed errors', async () => {
  const pin = Buffer.alloc(32, 0xab);
  const options = { host: '127.0.0.1', port: 1, username: 'u', password: SECRET };
  try {
    nativeFailure = `unknown_server:${pin.toString('hex')}`;
    await assert.rejects(() => wrapper.ShamirClient.connectPlain(options), error =>
      error instanceof wrapper.UnknownServerError && error.code === 'unknown_server' &&
      error.presentedPin.equals(pin));
    nativeFailure = 'password_changed';
    await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
      error instanceof wrapper.PasswordChangedError && error.code === 'password_changed');
    nativeFailure = 'connection refused';
    await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
      error.constructor === Error && error.message === 'connection refused');
  } finally {
    nativeFailure = undefined;
  }
});

test('logout forwards the choice and resolves to the ended count', async () => {
  response = Buffer.from(encode({ 32: { 0: 3 } }));
  for (const [options, expected] of [[undefined, false], [{ otherSessions: true }, true]]) {
    const client = new wrapper.ShamirClient();
    nativeCalls = [];
    assert.equal(await client.logout(options), 3);
    assert.deepEqual(nativeCalls, [['logout', [expected]]]);
  }
  nativeCalls = [];
  await assert.rejects(() => new wrapper.ShamirClient().logout({ otherSessions: 'yes' }), TypeError);
  assert.equal(nativeCalls.length, 0);
});

test('a logged-out client refuses every server call', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ 32: { 0: 1 } }));
  await client.logout();
  nativeCalls = [];
  const calls = [
    () => client.ping(), () => client.execute('db', {}), () => client.logout(),
    () => client.changesSince('db', 'main', 0), () => client.startBackup('db', 'to'),
  ];
  for (const call of calls) {
    await assert.rejects(call, error =>
      error instanceof wrapper.LoggedOutError && error.code === 'logged_out');
  }
  assert.equal(nativeCalls.length, 0);
});

test('the TypeScript error names are the same classes', () => {
  assert.equal(wrapper.ConnectionLostError, wrapper.ConnectionClosedError);
  assert.equal(wrapper.ShamirServerError, wrapper.ServerEnvelopeError);
  assert.equal(wrapper.HandshakeVersionMismatchError, wrapper.LoginRefusedError);
  assert.ok(new wrapper.RequestTimeoutError('late') instanceof wrapper.ShamirTimeoutError);
  assert.ok(new wrapper.ConnectTimeoutError('connect', 'late') instanceof wrapper.ShamirTimeoutError);
});

test('only a login refused before the challenge is retryable', () => {
  assert.equal(new wrapper.LoginRefusedError('before the challenge').retryable, true);
  assert.equal(new wrapper.LoginRefusedError('after the proof').retryable, false);
});

test('reasons of the Rust client become the errors TypeScript throws', async () => {
  const cases = [
    ['handshake: ', 'login refused ', 'before the challenge', wrapper.LoginRefusedError, 'login_refused'],
    ['handshake: ', 'invalid challenge layout', '', wrapper.ChallengeLayoutError, 'challenge_layout'],
    ['handshake: ', 'invalid v1 challenge layout', '', wrapper.ChallengeLayoutError, 'challenge_layout'],
    ['handshake: ', 'activation session identity mismatch', '', wrapper.SessionAuthError, 'activation_mismatch'],
    ['handshake: ', 'activation challenge expired', '', wrapper.SessionAuthError, 'challenge_expired'],
    ['handshake: ', 'key login grant mismatch', '', wrapper.SessionAuthError, 'grant_mismatch'],
    ['handshake: ', 'reconnect binding mismatch', '', wrapper.SessionAuthError, 'reconnect_rejected'],
    ['not sent: ', 'REST authority must be a lowercase host[:port]', '', wrapper.RestConfigError, 'invalid_rest_config'],
    ['', 'client closed', '', wrapper.ConnectionLostError, 'connection_closed'],
  ];
  // The words are matched as the Rust sources spell them.
  const rust = root => fs.readdirSync(root, { withFileTypes: true }).map(entry => {
    const file = path.join(root, entry.name);
    if (entry.isDirectory()) return rust(file);
    return file.endsWith('.rs') ? fs.readFileSync(file, 'utf8') : '';
  }).join('');
  const sources = rust(path.join(__dirname, '..')) + rust(path.join(__dirname, '../../../shamir-client/src'));
  try {
    for (const [prefix, words, rest, type, code] of cases) {
      assert.ok(sources.includes(words), words);
      nativeFailure = prefix + words + rest;
      await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
        error instanceof type && error.code === code && !wrapper.isOutcomeUnknown(error), nativeFailure);
    }
    // The Rust client appends the cause to the stage.
    for (const [stage, retryable] of [['before the challenge', true], ['after the proof', false]]) {
      nativeFailure = `handshake: login refused ${stage}: login refused: the server closed the connection`;
      await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
        error instanceof wrapper.LoginRefusedError && error.retryable === retryable, nativeFailure);
    }
  } finally {
    nativeFailure = undefined;
  }
});

test('what the declarations offer exists', () => {
  const read = file => fs.readFileSync(path.join(__dirname, '../..', file), 'utf8');
  const declared = read('js/wrapper.d.ts');
  for (const [, name] of declared.matchAll(/^export declare (?:class|function|const) (\w+)/gm)) {
    assert.notEqual(wrapper[name], undefined, name);
  }
  // A member is one of the wrapper's, or of the native class behind it.
  const body = (text, name) =>
    new RegExp(`^export declare class ${name} \\{\r?$([\\s\\S]*?)^\\}`, 'm').exec(text)[1];
  const addonTypes = read('native/index.d.ts');
  for (const name of ['ShamirClient', 'RestSession']) {
    const addon = body(addonTypes, name);
    const members = body(declared, name).matchAll(/^  (static )?(?:readonly )?(\w+)(?:<[^>]*>)?[(:]/gm);
    for (const [, isStatic, member] of members) {
      const owner = isStatic ? wrapper[name] : wrapper[name].prototype;
      assert.ok(member in owner || new RegExp(`^  (?:static )?${member}[(<]`, 'm').test(addon),
        `${name}.${member}`);
    }
  }
});

test('kickSessions sends the handle as a bigint and throws the server refusal', async () => {
  const client = new wrapper.ShamirClient();
  response = Buffer.from(encode({ 32: { 0: 1 } }));
  nativeCalls = [];
  assert.equal(await client.kickSessions('bob'), 1);
  assert.equal(await client.kickSessions('bob', 7), 1);
  assert.equal(await client.kickSessions('bob', (1n << 64n) - 1n), 1);
  assert.deepEqual(nativeCalls, [
    ['kickSessions', ['bob', undefined]],
    ['kickSessions', ['bob', 7n]],
    ['kickSessions', ['bob', (1n << 64n) - 1n]],
  ]);
  nativeCalls = [];
  for (const bad of [-1, 1n << 64n, 1.5, '7']) {
    await assert.rejects(() => client.kickSessions('bob', bad));
  }
  assert.equal(nativeCalls.length, 0);
  response = errorBuf(79);
  await assert.rejects(() => client.kickSessions('bob'), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'permission_denied');
});

test('openRestSession wraps the native session and types its failures', async () => {
  const client = await wrapper.ShamirClient.connectPlain(
    { host: '127.0.0.1', port: 1, username: 'u', password: 'p' });
  nativeCalls = [];
  const rest = await client.openRestSession('localhost:8443');
  assert.deepStrictEqual(nativeCalls, [['openRestSession', 'localhost:8443', undefined, undefined]]);
  await rest.ping();
  restFailure = 'rest_status:none:429';
  await assert.rejects(rest.ping(), error => error instanceof wrapper.RestHttpError &&
    error.status === 429 && error.retryable && !wrapper.isOutcomeUnknown(error));
  restFailure = 'rest_unknown_outcome:none:reply lost';
  await assert.rejects(rest.ping(), error =>
    error instanceof wrapper.RestUnknownOutcomeError && !error.retryable &&
    !wrapper.isOutcomeUnknown(error));
  restFailure = 'rest_not_sent:connection refused';
  await assert.rejects(rest.ping(), error =>
    error instanceof wrapper.RestNotSentError && error.retryable && !wrapper.isOutcomeUnknown(error));
  restFailure = undefined;
});

test('a changed identity is one error, a signed rotation riding on it', async () => {
  const [presented, previous, next] = ['ab', 'cd', 'ef'].map(pair => pair.repeat(32));
  const fail = async reason => {
    nativeFailure = reason;
    try {
      await new wrapper.ShamirClient().ping();
    } catch (error) {
      return error;
    } finally {
      nativeFailure = undefined;
    }
    throw new Error('no refusal');
  };

  const rotated = await fail(`server_identity_changed:pin_mismatch:${presented}:${previous}:${next}:7`);
  assert.ok(rotated instanceof wrapper.ServerIdentityChangedError);
  assert.equal(rotated.reason, 'pin_mismatch');
  assert.deepStrictEqual(rotated.presentedPin, Buffer.from(presented, 'hex'));
  assert.deepStrictEqual(rotated.rotation, {
    previousPin: Buffer.from(previous, 'hex'),
    newPin: Buffer.from(next, 'hex'),
    transitionUntilNs: 7n,
  });

  const changed = await fail('server_identity_changed:identity_sig_invalid::');
  assert.ok(changed instanceof wrapper.ServerIdentityChangedError);
  assert.equal(changed.reason, 'identity_sig_invalid');
  assert.equal(changed.presentedPin, undefined);
  assert.equal(changed.rotation, undefined);
});

test('session, envelope and deadline reasons are typed; only a refusal before execution retries', async () => {
  const pin = 'ab'.repeat(32);
  const cases = [
    ['connection_closed:unknown:peer eof', wrapper.ConnectionClosedError, 'connection_closed'],
    ['server_error:unknown:rate_limited', wrapper.ServerEnvelopeError, 'rate_limited', true],
    ['reconnect_required', wrapper.ReconnectRequiredError, 'reconnect_required'],
    [`server_identity_changed:pin_mismatch:${pin}:${pin}:${pin}:7`, wrapper.ServerIdentityChangedError, 'server_identity_changed'],
    ['request_timeout:unknown:request timed out after 1s', wrapper.RequestTimeoutError, 'client_timeout'],
    ['request_timeout:none:request timed out after 1s', wrapper.RequestTimeoutError, 'client_timeout', true],
  ];
  try {
    for (const [reason, type, code, retryable = false] of cases) {
      nativeFailure = reason;
      await assert.rejects(() => new wrapper.ShamirClient().ping(), error =>
        error instanceof type && error.code === code && error.retryable === retryable);
    }
  } finally {
    nativeFailure = undefined;
  }
});

test('a query_version_incompatible refusal converts to the typed error with both ranges; a missing bound is null', async () => {
  const options = { host: '127.0.0.1', port: 1, username: 'u', password: SECRET };
  // The stub supplies the refusal reason; this tests error conversion only.
  // Negotiation coverage in crates/client/shamir-client/src/client/:
  //   handshake/tests/negotiate_tests.rs (overlap, disjoint, unannounced)
  //   session/tests/login/key_login_tests.rs and
  //   session/tests/resume/reconnect_tests.rs (legacy grant refusals)
  //   api/admin/rest/tests/negotiate_tests.rs (compatible and disjoint grants)
  const cases = [
    ['query_version_incompatible:2:4:5:6', 2, 4, 5, 6],
    ['query_version_incompatible:2:4:none:3', 2, 4, null, 3],
    ['query_version_incompatible:2:4:none:none', 2, 4, null, null],
  ];
  try {
    for (const [reason, clientMin, clientMax, serverMin, serverMax] of cases) {
      nativeFailure = reason;
      await assert.rejects(() => wrapper.ShamirClient.connectPlain(options), error => {
        assert.ok(error instanceof wrapper.QueryVersionIncompatibleError);
        assert.equal(error.name, 'QueryVersionIncompatibleError');
        assert.equal(error.code, 'query_version_incompatible');
        assert.equal(error.retryable, false);
        assert.equal(error.clientMin, clientMin);
        assert.equal(error.clientMax, clientMax);
        assert.equal(error.serverMin, serverMin);
        assert.equal(error.serverMax, serverMax);
        assert.match(error.message, /this client supports 2–4/);
        const serverText = serverMin === null && serverMax === null
          ? 'none–none'
          : `${serverMin === null ? 'none' : serverMin}–${serverMax === null ? 'none' : serverMax}`;
        assert.ok(error.message.includes(`the server supports ${serverText}`));
        return true;
      });
    }
  } finally {
    nativeFailure = undefined;
  }
});

test('the Node cursor wrapper reports a lost create reply on close and never retries', async () => {
  const { CursorIterator, Query } = await import('@shamir/client');
  const { cursorStream } = require('../../js/facade/cursor.js');
  const lost = new wrapper.ConnectionClosedError('peer eof');
  let requestCount = 0;
  const send = () => {
    requestCount += 1;
    return Promise.reject(lost);
  };
  const cursor = cursorStream({
    CursorIterator,
    executor: Promise.resolve({ withSignal() { return this; }, request: send }),
    ownError: error => error,
    db: 'db', query: Query.from('items'), pageSize: 1,
  });

  await assert.rejects(cursor.next(), error => error === lost && error.unknownOutcome === true && error.retryable === false);
  await assert.rejects(cursor.next(), error => error === lost && error.unknownOutcome === true && error.retryable === false);
  await assert.rejects(cursor.close(), error => error === lost && error.unknownOutcome === true && error.retryable === false);
  assert.equal(lost.unknownOutcome, true);
  assert.equal(lost.retryable, false);
  assert.equal(requestCount, 1);
});

test('the Node cursor wrapper retries a definite open refusal', async () => {
  const { CursorIterator, Query } = await import('@shamir/client');
  const { cursorStream } = require('../../js/facade/cursor.js');
  const refused = new wrapper.ShamirDbError('cursor_limit_exceeded', 'cursor limit exceeded');
  let requestCount = 0;
  const send = () => {
    requestCount += 1;
    if (requestCount === 1) return Promise.reject(refused);
    return Promise.resolve({
      kind: 'cursor_page', cursor_id: 8, page: { records: [{ id: 'retried' }] }, has_more: false,
    });
  };
  const cursor = cursorStream({
    CursorIterator,
    executor: Promise.resolve({ withSignal() { return this; }, request: send }),
    ownError: error => error,
    db: 'db', query: Query.from('items'), pageSize: 1,
  });

  await assert.rejects(cursor.next(), error => error === refused && error.unknownOutcome === undefined);
  assert.deepEqual(await cursor.next(), { done: false, value: { id: 'retried' } });
  assert.deepEqual(await cursor.next(), { done: true, value: undefined });
  await assert.doesNotReject(cursor.close());
  assert.equal(requestCount, 2);
});

test('the questions about an error have the TypeScript meaning', async () => {
  const db = code => new wrapper.ShamirDbError(code, '');
  assert.ok(wrapper.isOutcomeUnknown(new wrapper.ConnectionClosedError('peer eof')));
  assert.ok(wrapper.isOutcomeUnknown(new wrapper.ServerEnvelopeError('application_error')));
  assert.ok(!wrapper.isOutcomeUnknown(new wrapper.ServerEnvelopeError('rate_limited')));
  // A code this client does not know may follow the execution.
  assert.ok(wrapper.isOutcomeUnknown(new wrapper.ServerEnvelopeError('code_of_a_newer_server')));
  assert.ok(!wrapper.isOutcomeUnknown(new wrapper.ServerEnvelopeError('session_expired')));
  assert.ok(wrapper.isOutcomeUnknown(db('wal_outcome_unknown')));
  assert.ok(wrapper.isOutcomeUnknown(db('wal_requires_reopen')));
  assert.ok(!wrapper.isOutcomeUnknown(db('timeout')));
  assert.ok(!wrapper.isOutcomeUnknown(db('validation')));
  assert.ok(wrapper.isVersionConflict(db('version_conflict')));
  assert.ok(!wrapper.isVersionConflict(db('tx_conflict')));
  assert.ok(wrapper.isCursorHandleLost(db('cursor_expired')));
  assert.equal(db('not_found').clientAction, 'refresh_handle');
  assert.equal(db('not_found').clientAction, wrapper.faultCodeClientAction('not_found'));
  assert.equal(db('validation').clientAction, undefined);
  try {
    // The native client knows that a ping changes nothing.
    nativeFailure = 'connection_closed:none:peer eof';
    await assert.rejects(() => new wrapper.ShamirClient().ping(),
      error => !wrapper.isOutcomeUnknown(error));
    nativeFailure = 'handshake_timeout:handshake timed out after 30s (phase: scram)';
    const opts = { host: '127.0.0.1', port: 1, username: 'u', password: SECRET };
    await assert.rejects(() => wrapper.ShamirClient.connectPlain(opts), error =>
      error instanceof wrapper.ConnectTimeoutError && error.phase === 'handshake' &&
      error.retryable && !wrapper.isOutcomeUnknown(error));
  } finally {
    nativeFailure = undefined;
  }
});

test('superuser calls check their arguments and throw the refusal', async () => {
  const client = new wrapper.ShamirClient();
  nativeCalls = [];
  await assert.rejects(() => client.setSuperuser('bob', 'yes'), TypeError);
  await assert.rejects(() => client.cancelTx('db', -1), RangeError);
  assert.equal(nativeCalls.length, 0);
  response = errorBuf(79);
  await assert.rejects(() => client.setSuperuser('bob', true), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'permission_denied');
  await assert.rejects(() => client.cancelTx('db', 4), error => error.code === 'permission_denied');
  assert.deepEqual(nativeCalls, [['setSuperuser', ['bob', true]], ['cancelTx', ['db', 4n]]]);
});

test('a transient REST status that may follow a forwarded write is not retryable', () => {
  assert.ok(new wrapper.RestHttpError(503).retryable);
  const proxied = new wrapper.RestHttpError(503, true);
  assert.ok(!proxied.retryable && wrapper.isOutcomeUnknown(proxied));
});

// The native side sends a code of a newer server as `{14: {0: N}}`.
test('unknown future fault keeps its number', async () => {
  const [, hex, code] = fs.readFileSync(path.join(__dirname,
    '../../../../../docs/guide-docs/client-server-protocol-spec/future-replies.txt'), 'utf8')
    .split(/\r?\n/).find((line) => line.startsWith('unknown_code\t')).split('\t');
  assert.ok(hex);
  // The number comes from the shared vector: a registered code is not "unknown".
  response = errorBuf(Number(/\((\d+)\)/.exec(code)[1]));
  const client = new wrapper.ShamirClient();
  for (const [call, unknown] of [
    [() => client.createScramUser('u', 'p', []), true],
    // It changes nothing.
    [() => client.repl(Buffer.alloc(0)), false],
  ]) {
    await assert.rejects(call, (error) =>
      error instanceof wrapper.ShamirDbError && error.code === code
      && !error.retryable && wrapper.isOutcomeUnknown(error) === unknown);
  }
});

test('a call that has several steps is unknown when it can have stopped between them', async () => {
  const client = new wrapper.ShamirClient();
  // `invalid_request` may stand behind the new user, whose roles were refused.
  response = errorBuf(0);
  await assert.rejects(() => client.createScramUser('u', 'p', ['clerk']), error => error.unknownOutcome === true);
  // `user_exists` and `not_found` come before the first change.
  response = errorBuf(71);
  await assert.rejects(() => client.createScramUser('u', 'p', ['clerk']), error => error.unknownOutcome === false);
  response = errorBuf(42);
  await assert.rejects(() => client.setReplicator('u', true), error => error.unknownOutcome === false);
});

// The native side sends newer success replies with added optional fields.
test('future tx_opened reply skips trailing fields and keeps known values', async () => {
  const { decodeDbReply } = await import('@shamir/client/numeric');
  const [, hex] = fs.readFileSync(path.join(__dirname,
    '../../../../../docs/guide-docs/client-server-protocol-spec/future-replies.txt'), 'utf8')
    .split(/\r?\n/).find((line) => line.startsWith('future_tx_opened\t')).split('\t');
  const body = Buffer.from(hex, 'hex');
  assert.deepEqual(decodeDbReply(body), {
    kind: 'tx_opened', tx_handle: 5, snapshot_version: 9n, isolation: 'snapshot',
    idle_timeout_secs: 30n, lifetime_secs: 300n,
  });
});
test('future changes_since reply skips trailing fields and keeps known values', async () => {
  const { decodeDbReply } = await import('@shamir/client/numeric');
  const [, hex] = fs.readFileSync(path.join(__dirname,
    '../../../../../docs/guide-docs/client-server-protocol-spec/future-replies.txt'), 'utf8')
    .split(/\r?\n/).find((line) => line.startsWith('future_changes_since\t')).split('\t');
  const decoded = decodeDbReply(Buffer.from(hex, 'hex'));
  const record = decoded.response.results['0'].records[0];
  assert.deepEqual(record, {
    typedReply: 4, changes_since: 7, events: [], gap_at: null, visible_through: 8,
    lineage_id: '00112233445566778899aabbccddeeff', history_epoch: 9n,
  });
});

test('the named bridge preserves optional tx_opened timing as bigint', async () => {
  const opened = {
    kind: 'tx_opened',
    tx_handle: 5n,
    snapshot_version: 9n,
    isolation: 'snapshot',
    idle_timeout_secs: 30n,
    lifetime_secs: 300n,
  };
  assert.deepEqual(await wrapper.fromNamedReply(opened), {
    ...opened,
    tx_handle: 5,
    snapshot_version: 9n,
  });
  assert.deepEqual(await wrapper.fromNamedReply({
    kind: 'tx_opened',
    tx_handle: 5n,
    snapshot_version: 9n,
    isolation: 'snapshot',
  }), { kind: 'tx_opened', tx_handle: 5, snapshot_version: 9n, isolation: 'snapshot' });
});

test('a request becomes the named form without a client', async () => {
  const { Batch, ddl, offlineSigner, Query, write } = await import('@shamir/client');
  const query = Query.from('items');
  assert.deepEqual(await wrapper.toNamedRequest(query, { db: 'shop' }), {
    op: 'execute', query_version: 5, db: 'shop', batch: { id: 1, queries: { _: { from: 'items' } } },
  });
  // The caller may go on with its objects: they are copied before the first await.
  const row = { qty: 1n << 60n, body: Buffer.from([251, 255]) };
  const pending = wrapper.toNamedRequest(write.insert('items', row), { db: 'shop' });
  row.qty = 0n;
  assert.deepEqual((await pending).batch.queries._.values, [
    { qty: { $i64: '1152921504606846976' }, body: { $bin: '-_8' } },
  ]);
  const drop = Batch.create().add('gone', ddl.dropTable(offlineSigner, 'shop', 'main', 'old'));
  assert.equal((await wrapper.toNamedRequest(drop, { db: 'shop' })).batch.queries.gone.hmac, undefined);
  assert.equal((await wrapper.toNamedRequest(drop, { db: 'shop', confirm: true })).batch.queries.gone.hmac, 'confirm');
  // The options are copied, too: nobody confirmed this one.
  const options = { db: 'shop' };
  const unconfirmed = wrapper.toNamedRequest(drop, options);
  Object.assign(options, { db: 'other', confirm: true });
  const named = await unconfirmed;
  assert.equal(named.db, 'shop');
  assert.equal(named.batch.queries.gone.hmac, undefined);
  await assert.rejects(() => wrapper.toNamedRequest(query), { code: 'named_form', place: '$.db' });
});

test('the named reply bridge leaves a colliding ordinary row alone without its request', async () => {
  const row = { typedReply: 4, lineage_id: 'not-a-lineage', history_epoch: 'not-a-position' };
  const reply = {
    kind: 'batch',
    response: {
      id: 1,
      results: { rows: { records: [row] } },
      execution_plan: [['rows']],
      execution_time_us: 1,
    },
  };
  const normalized = await wrapper.fromNamedReply(reply);
  assert.deepEqual(normalized.response.results.rows.records[0], row);
  const { Batch, Query } = await import('@shamir/client');
  const request = await wrapper.toNamedRequest(Batch.create().add('rows', Query.from('users')), { db: 'shop' });
  const withOrdinaryRequest = await wrapper.fromNamedReply(reply, request);
  assert.deepEqual(withOrdinaryRequest.response.results.rows.records[0], row);
});

test('the named reply bridge keeps changes_since identity when given its request', async () => {
  const { Batch, ddl } = await import('@shamir/client');
  const request = await wrapper.toNamedRequest(
    Batch.create().add('changes', ddl.changesSince(3)),
    { db: 'shop' },
  );
  const identity = {
    typedReply: 4,
    changes_since: 3,
    events: [],
    gap_at: null,
    visible_through: null,
    lineage_id: '00112233445566778899aabbccddeeff',
    history_epoch: 9,
  };
  const reply = {
    kind: 'batch',
    response: {
      id: 1,
      results: { changes: { records: [identity] } },
      execution_plan: [['changes']],
      execution_time_us: 1,
    },
  };
  const normalized = await wrapper.fromNamedReply(reply, request);
  assert.deepEqual(normalized.response.results.changes.records[0], {
    ...identity,
    history_epoch: 9n,
  });
});

test('the named form takes and refuses the same values as in TypeScript', async () => {
  const { ddl, filter, float, migrationFloat, Query, write } = await import('@shamir/client');
  const operation = async body => (await wrapper.toNamedRequest(body, { db: 'shop' })).batch.queries._;
  await assert.rejects(() => operation(write.insert('items', { qty: 2 ** 53 })), {
    name: 'NamedFormError', code: 'named_form', place: '$.batch.queries._.values[0].qty',
  });
  await assert.rejects(() => operation(write.insert('items', { qty: 1n << 64n })), {
    name: 'NamedFormError', code: 'named_form', place: '$.batch.queries._.values[0].qty',
  });
  assert.deepEqual((await operation(Query.from('items').where(filter.eq('n', 1n << 64n)))).where.value,
    { $big: '18446744073709551616' });
  assert.deepEqual((await operation(Query.from('items').where(filter.vectorSimilarity('v', [1, 2 ** 60], 3)))).where.query,
    [1, { $f64: '1152921504606847000' }]);
  const rule = { path: ['score'], type: 'f64', min: migrationFloat(2), one_of: [migrationFloat(2)] };
  assert.deepEqual((await operation(ddl.addSchemaRule('items', rule))).rule,
    { ...rule, min: { $f64: '2' }, one_of: [{ $f64: '2' }] });
  assert.deepEqual((await operation(write.insert('items', { qty: [float(5), float(1e300), -0] }))).values,
    [{ qty: [{ $f64: '5' }, { $f64: '1e+300' }, 0] }]);

  const row = '$.batch.queries._.values[0]';
  const refused = (body, place, message) => assert.rejects(() => operation(body), error =>
    error.name === 'NamedFormError' && error.code === 'named_form' && error.place === place && message.test(error.reason));
  const looped = [];
  looped.push(looped, looped);
  await refused(write.insert('items', { qty: looped }), `${row}.qty${'[0]'.repeat(256 - 6)}`, /nested deeper than 256/);
  let deep = 1;
  for (let level = 0; level < 5_000; level += 1) deep = [deep];
  await refused(write.insert('items', { qty: deep }), `${row}.qty${'[0]'.repeat(256 - 6)}`, /nested deeper than 256/);
  // A deep copy that keeps the class.
  const copy = Object.assign(Object.create(Object.getPrototypeOf(float(5))), { value: 5 });
  await refused(write.insert('items', { qty: copy }), `${row}.qty`, /call float after copying/);
  await refused(write.insert('items', [{ qty: 1 }, undefined]), '$.batch.queries._.values[1]', /cannot be undefined/);
  await refused(write.upsert('items', { id: undefined }, { qty: 1 }), '$.batch.queries._.key.id', /cannot be undefined/);
  // The same value twice is no loop.
  const shared = { n: 1 };
  assert.deepEqual((await operation(write.insert('items', { a: shared, b: [shared] }))).values, [{ a: { n: 1 }, b: [{ n: 1 }] }]);
});

test('a named reply has the numbers and the errors of this package', async () => {
  const committed = {
    tx_id: 1, status: 'committed', snapshot_version: 41, commit_version: 42, materialized: true, visibility: { state: 'visible' },
  };
  const reply = await wrapper.fromNamedReply(JSON.stringify({ kind: 'tx_committed', transaction: committed }));
  assert.deepEqual(reply.transaction, { ...committed, tx_id: 1n, snapshot_version: 41n, commit_version: 42n });
  const keys = [{
    kid: 'k', algorithm: 'ed25519', public_key: { $bin: 'AQI' }, fingerprint: 'fp', label: 'l',
    created_at_ns: 1000, revoked_at_ns: null, credential_version: 4,
  }];
  assert.equal((await wrapper.fromNamedReply({ kind: 'auth_keys_listed', keys })).keys[0].credential_version, 4);

  const { Batch, write } = await import('@shamir/client');
  const nested = Batch.create().subBatch('inner', Batch.create().add('add', write.insert('items', { qty: 1 })));
  const batch = {
    kind: 'batch',
    response: {
      id: 1,
      results: { inner: { records: [], value: { add: { records: [], receipt: committed } } } },
      execution_plan: [['inner']],
      execution_time_us: 5,
    },
  };
  const versionIn = answer => answer.response.results.inner.value.add.receipt.commit_version;
  assert.equal(versionIn(await wrapper.fromNamedReply(batch, await wrapper.toNamedRequest(nested, { db: 'shop' }))), 42n);
  assert.equal(versionIn(await wrapper.fromNamedReply(batch)), 42);

  const refusal = {
    kind: 'error',
    code: 'validation',
    message: 'Validation failed',
    outcome: 'unknown',
    retryable: false,
    details: [{ code: 'type_mismatch', repo: 'main', path: ['age'] }],
  };
  await assert.rejects(() => wrapper.fromNamedReply(refusal), error =>
    error instanceof wrapper.ShamirDbError && error.code === 'validation' && error.unknownOutcome === true
    && !error.retryable && wrapper.isOutcomeUnknown(error)
    && error.faults[0].fields[0] === 'age' && error.reply.details.length === 1);
  await assert.rejects(() => wrapper.fromNamedReply('{'), error =>
    error.code === 'named_form' && wrapper.isOutcomeUnknown(error));
});
