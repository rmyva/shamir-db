/**
 * Type-level consumer check for the published `@shamir/client-node` package.
 *
 * Compiled with `tsc --noEmit` in CI (`node-binding` job): exercises the
 * package's `.d.ts` (`crates/client/shamir-client-node/js/wrapper.d.ts`) exactly as
 * an external consumer would see it. This file is never executed.
 */

import {
  ShamirClient,
  ShamirDbError,
  UnknownServerError,
  PasswordChangedError,
  VisibilityError,
  ConnectionClosedError,
  RequestTimeoutError,
  ShamirAbortError,
  executeWithReceipts,
  faultCodeClientAction,
  fromNamedReply,
  isRetryableCode,
  reconcileReceipts,
  toNamedRequest,
  type BatchResponse,
  type CursorStream,
  type NamedReply,
  type NamedRequest,
  type Subscription,
  type SubscriptionPush,
  type TransactionInfo,
} from '@shamir/client-node';

async function check(): Promise<void> {
  // Class construction + static factory.
  const client: ShamirClient = await ShamirClient.connect({
    host: '127.0.0.1',
    port: 1,
    serverName: 'localhost',
    username: 'u',
    password: 'p',
    acceptNewHost: true,
  });

  // Instance methods from the wrapper's class declaration.
  const pin: Buffer = client.serverPubKeyPin();
  const sid: Buffer = client.sessionId();
  const expiry: bigint = client.expiresAtNs();
  // Type-only: the batch is never built or sent from this file.
  const batch: Parameters<ShamirClient['execute']>[1] = {};
  await client.execute('default', batch);
  await client.ping();
  await client.close();

  // Typed error surface.
  try {
    await client.execute('nope', batch);
  } catch (e) {
    if (e instanceof ShamirDbError) {
      const code: string = e.code;
      const detail: string = e.detail;
      const retryable: boolean = e.retryable;
      console.log(code, detail, retryable, pin.length, sid.length, expiry);
    }
  }

  // Helper export.
  const retry: boolean = isRetryableCode('timeout');
  console.log(retry);
}

// Connection-matrix API surface: type-level only, never called.
export async function checkMatrix(): Promise<void> {
  const ws: ShamirClient = await ShamirClient.connectWs({
    host: '127.0.0.1',
    port: 1,
    serverName: 'localhost',
    username: 'u',
    password: 'p',
    acceptNewHost: true,
  });
  const plain: ShamirClient = await ShamirClient.connectPlain({
    host: '127.0.0.1',
    port: 1,
    username: 'u',
    password: 'p',
  });
  const local: ShamirClient = await ShamirClient.connectLocal({
    addr: 'shamir.sock',
    username: 'u',
    password: 'p',
  });

  const key = {
    username: 'u',
    kid: 'k',
    privateKey: Buffer.alloc(32),
    trustedPin: Buffer.alloc(32),
  };
  const byKey: ShamirClient = await ShamirClient.connectKey({
    ...key,
    host: '127.0.0.1',
    port: 1,
    serverName: 'localhost',
    authority: '127.0.0.1:1',
  });
  const byKeyLocal: ShamirClient = await ShamirClient.connectKeyLocal({ ...key, addr: 'shamir.sock' });
  const next: ShamirClient = await ws.reconnectWs({ host: '127.0.0.1', port: 1, serverName: 'localhost' });
  const nextPlain: ShamirClient = await plain.reconnectPlain({ host: '127.0.0.1', port: 1 });
  const nextLocal: ShamirClient = await local.reconnectLocal({ addr: 'shamir.sock' });

  const quic: ShamirClient = await ShamirClient.connectQuic({
    host: '127.0.0.1',
    port: 1,
    serverName: 'localhost',
    username: 'u',
    password: 'p',
  });
  const byKeyQuic: ShamirClient = await ShamirClient.connectKeyQuic({
    ...key,
    host: '127.0.0.1',
    port: 1,
    serverName: 'localhost',
  });
  const nextQuic: ShamirClient = await quic.reconnectQuic({ host: '127.0.0.1', port: 1, serverName: 'localhost' });
  const resumed: ShamirClient = await quic
    .reconnectState()
    .reconnectQuic({ host: '127.0.0.1', port: 1, serverName: 'localhost' });

  console.log(ws, plain, local, byKey, byKeyLocal, next, nextPlain, nextLocal);
  console.log(quic, byKeyQuic, nextQuic, resumed);
}

// Password change and server identity: type-level only, never called.
export async function checkPasswordAndIdentity(client: ShamirClient): Promise<void> {
  try {
    await client.changePassword('old password', 'new password', 'keep_active');
    await client.changePassword('old password', 'new password', 'revoke_all');
  } catch (e) {
    if (e instanceof UnknownServerError) {
      const pin: Buffer = e.presentedPin;
      console.log(pin.length, e.code);
    }
    if (e instanceof PasswordChangedError) {
      console.log(e.code, e.retryable);
    }
  }
}

// The facade, signals and receipts: type-level only, never called.
export async function checkFacade(client: ShamirClient): Promise<void> {
  const signal = new AbortController().signal;
  await client.ping({ signal });
  await client.execute('db', {}, undefined, { signal });
  const db = client.db('db');
  const done = await db.tx(async (tx) => tx.rows(tx.query('items')));
  const { subs } = await db.runLive(db.batch());
  const rest = await client.openRestSession('localhost:8443');
  await rest.request({ op: 'ping' });
  const { receipts } = await executeWithReceipts(client, 'db', {});
  await client.executeWithReceipts('db', {});
  await reconcileReceipts(receipts, async () => ({ state: 'visible' }));
  const error = new ShamirDbError();
  console.log(done.value, subs, error.clientAction, faultCodeClientAction('not_found'), ShamirAbortError);
}

// The rest of the server surface: type-level only, never called.
export async function checkParity(client: ShamirClient): Promise<void> {
  const tx = await client.txBegin('db', 'main', 'serializable');
  await client.txExecute('db', tx.tx_handle, {});
  const receipt: TransactionInfo = await client.txCommit('db', tx.tx_handle, { mode: 'bounded', timeout_ms: 1 });
  await client.txRollback('db', tx.tx_handle);
  await client.waitForVisibility('db', 'main', receipt.tx_id, { mode: 'strict' });

  const stream: CursorStream = await client.streamCursor('db', {}, 10);
  const first = await client.createCursor('db', {}, 10);
  await client.fetchNext(first.cursor_id ?? 0, 5);
  await client.cancelCursor(first.cursor_id ?? 0);

  const subscription: Subscription = await client.subscribe('db', {});
  const push: IteratorResult<SubscriptionPush> = await subscription.next();
  await subscription.unsubscribe();

  await client.getRecord('db', 'main', 'items', 'id');
  await client.operatorStatus();
  await client.getDdlOpStatus('db', 'main', 'items', 'op');
  await client.setSuperuser('u', true);
  await client.listActivity('db', { scope: 'own', kind: 'all' });
  const outcome: string = await client.cancelTx('db', 1n);
  await client.cancelRequest('db', 1);
  await client.cancelCursorAdmin('db', 1);
  await client.listShapeStats('db', { repo: 'main' });
  await client.resetShapeStats('db', { repo: 'main' });
  await client.readLog('db');
  await client.readAudit('db', { user: 'u', from_time_ns: 1n, limit: 10 });
  await client.serverMetrics('db', { name_prefix: 'shamir_' }, { signal: new AbortController().signal });
  const holds: string[] = (await client.listJournalHolds('db', { repo: 'main' })).map((hold) => hold.id);
  await client.cancelJournalHold('db', { repo: 'main', id: holds[0] ?? 'id' });

  const tag: string = client.hmacTagHex(Buffer.alloc(0));
  const challenge = await client.beginAuthKeyEnrollment(Buffer.alloc(32), 'label');
  const transcript: Buffer = client.authKeyEnrollmentTranscript(Buffer.alloc(32), challenge);
  await client.addAuthKey(challenge.challenge_id, Buffer.alloc(32), Buffer.alloc(64));
  await client.listAuthKeys({ forUser: 'u' });
  await client.revokeAuthKey('kid');
  console.log(client.serverQueryVersion(), client.kdfUpgradeRequired(), client.rotationInProgress());

  const browser = { host: 'h', port: 1, serverName: 's' };
  const byKey = await ShamirClient.connectKeyWsBrowser({
    ...browser,
    origin: 'https://app.test',
    username: 'u',
    kid: 'k',
    privateKey: Buffer.alloc(32),
    trustedPin: Buffer.alloc(32),
  });
  await byKey.reconnectWsBrowser(browser);

  for (const error of [new VisibilityError(), new ConnectionClosedError(), new RequestTimeoutError()]) {
    console.log(error.retryable);
  }
  console.log(stream, push, outcome, tag, transcript);
}

// Results are typed: each line fails to compile where one is `object` or
// `unknown`. Type-level only, never called.
export async function checkResults(client: ShamirClient): Promise<void> {
  const reply: BatchResponse = await client.execute('db', {});
  const ids: (string | undefined)[] = reply.results.r.records.map((row) => row._id);
  const status: 'committed' | 'aborted' | 'indeterminate' | undefined = reply.transaction?.status;
  // One form each: no `number | bigint` for the caller to tell apart.
  const txId: bigint | undefined = reply.transaction?.tx_id;
  const abortCode: number | undefined = reply.transaction?.abort_code;
  const touched: BatchResponse = await client.executeWithTouch('db', {});

  const tx = await client.txBegin('db', 'main');
  const pending: BatchResponse = await client.txExecute('db', tx.tx_handle, {});
  const commit = await client.txCommit('db', tx.tx_handle);
  const version: bigint | undefined = commit.commit_version;
  const snapshot: bigint = tx.snapshot_version;
  await client.waitForVisibility('db', 'main', commit.commit_version ?? 0, { mode: 'strict' });
  const visible: 'visible' | 'pending' = commit.visibility.state;
  const floor: bigint | undefined =
    commit.visibility.state === 'pending' ? commit.visibility.visible_through : undefined;
  const observed = await client.waitForVisibility('db', 'main', 1n, { mode: 'strict' });
  const blocker: bigint | undefined = observed.state === 'pending' ? observed.blocking_version : undefined;

  const rest = await client.openRestSession('localhost:8443');
  const restReply: BatchResponse = await rest.execute('db', {});
  const restKind: string = (await rest.request({ op: 'ping' })).kind;

  const page = await client.createCursor('db', {}, 10);
  const more: boolean = (await client.fetchNext(page.cursor_id)).has_more;
  const rows: number = page.page.records.length;
  await client.cancelCursor(page.cursor_id);

  const subscription = await client.subscribe('db', {});
  const push = await subscription.next();
  const changed: 'put' | 'delete' | undefined = push.done ? undefined : push.value.data?.op;
  const data = push.done ? undefined : push.value.data;
  const changedAt: bigint | undefined =
    data?.variant === 'records' || data?.variant === 'keys' ? data.commitVersion : undefined;

  const database = client.db('db');
  const found: (string | undefined)[] = (await database.rows({})).map((row) => row._id);
  const ran: number = (await database.run({})).records.length;

  const { response, receipts } = await client.executeWithReceipts('db', {});
  const aliases: string[] = Object.keys(response.results);
  const settled: bigint | undefined = receipts[0].transaction.commit_version;

  const operator = await client.operatorStatus();
  const serverVersion: string = operator.server_version;
  const ddl = await client.getDdlOpStatus('db', 'main', 'items', 'op');
  const opId: string | undefined = ddl?.op_id;
  const activity = await client.listActivity('db', { scope: 'own', kind: 'all' });
  const users: string[] = activity.rows.map((row) => row.user);
  const shapes: number = (await client.listShapeStats('db', { repo: 'main' })).tracked;
  const backupStage: string = (await client.backupStatus('db')).progress.stage;
  const log = await client.readLog('db', { source: 'file', min_level: 'warn' });
  const seqs: (bigint | undefined)[] = log.records.map((line) => line.seq);
  const next: string | undefined = log.continuation;
  const audit = await client.readAudit('db');
  const auditTimes: bigint[] = audit.records.map((record) => record.time_ns);
  const metric = (await client.serverMetrics('db')).samples[0]?.value;
  const gauge: number | undefined = metric !== undefined && 'gauge' in metric ? metric.gauge : undefined;

  const listed = await client.listAuthKeys();
  const labels: string[] = listed.keys.map((key) => key.label);
  const added = await client.addAuthKey('c', Buffer.alloc(32), Buffer.alloc(64));
  await client.revokeAuthKey(added.kid);

  console.log(ids, status, touched, pending, version, visible, restReply, restKind, more, rows);
  console.log(changed, changedAt, found, ran, aliases, settled, serverVersion, opId, users, shapes);
  console.log(backupStage, labels, txId, abortCode, snapshot, floor, blocker);
  console.log(seqs, next, log.truncated, auditTimes, gauge);
}

// The named form, for a caller without a connection: type-level only, never called.
export async function checkNamedForm(
  callTool: (tool: string, args: Record<string, unknown>) => Promise<unknown>,
): Promise<void> {
  const args: NamedRequest = await toNamedRequest({}, { db: 'db', confirm: true });
  const reply: NamedReply = await fromNamedReply(await callTool('request', args), args);
  if (reply.kind === 'batch') {
    const ids: (string | undefined)[] = reply.response.results.r.records.map((row) => row._id);
    console.log(ids);
  } else if (reply.kind === 'tx_opened') {
    const snapshot: bigint = reply.snapshot_version;
    console.log(snapshot, reply.tx_handle);
  }
  const error = new ShamirDbError();
  const outcome: 'not_applied' | 'applied' | 'unknown' | undefined = error.outcome;
  const names: readonly string[] | undefined = error.faults[0]?.fields;
  const status: 'committed' | 'aborted' | 'indeterminate' | undefined = error.transaction?.status;
  console.log(args.op, outcome, names, status, error.reply?.request_id);
}

void check();
