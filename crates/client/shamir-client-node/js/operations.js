// What a client offers beyond a batch: transactions, cursors, subscriptions,
// point reads, operator calls, login keys and signing. Requests are built and
// lowered by `@shamir/client`; nothing here spells a name or a field id.

'use strict';

const { typed } = require('./errors.js');
const {
  snapshot, publicNumbers, loadNumeric, loadSdk, requireSdk, requireNumeric, refused, answered,
} = require('./numeric.js');
const { abortable } = require('./facade/abort.js');
const { cursorStream } = require('./facade/cursor.js');
const { database } = require('./facade/database.js');
const { Subscription } = require('./facade/subscription.js');
const { isBytes, requireText, toU64, toBuffer } = require('./validate.js');

/** A builder or its built object, copied before the first `await`. */
function built(value) {
  return snapshot(typeof value?.build === 'function' ? value.build() : value);
}

function bytes(value, name) {
  if (!isBytes(value)) throw new TypeError(`${name} must be bytes`);
  return toBuffer(value);
}

/**
 * The methods added to `ShamirClient`. The argument is what `wrapper.js` owns: the
 * native methods, the executor of a client and the reply errors.
 */
function operations({ native, executorFor, ownError, throwIfError, faultError }) {
  /**
   * One executor call with public numbers out and this package's errors. A
   * refusal is judged by `request`, its named form or only its name as `op`.
   */
  async function run(client, operation, options, request) {
    const executor = (await executorFor(client)).withSignal(options?.signal);
    try {
      return publicNumbers(await operation(executor));
    } catch (error) {
      throw await refused(ownError(error), request);
    }
  }

  /** One builder request answered by its `DbResponse`. */
  async function send(client, make, options) {
    const request = make(await loadSdk());
    return run(client, (executor) => executor.request(request), options, request);
  }

  /** One operator call of `@shamir/client`, sent through the executor's `request`. */
  async function operator(client, options, call) {
    const numeric = await loadNumeric();
    const sdk = await loadSdk();
    let sent;
    // A refusal can follow the operation, as for `execute`.
    const send = (executor) => (request) => {
      sent = request;
      return executor.request(request);
    };
    const executor = (await executorFor(client)).withSignal(options?.signal);
    try {
      return publicNumbers(await call(numeric, sdk, send(executor)));
    } catch (error) {
      throw await refused(ownError(error), sent);
    }
  }

  /** A cursor of `client`; `query` is copied before anything is awaited. */
  function cursorOf(client, db, query, pageSize, options) {
    const copy = built(query);
    const { CursorIterator } = requireSdk();
    const executor = executorFor(client);
    // The first fetch reports why the executor could not be made.
    executor.catch(() => undefined);
    return cursorStream({
      CursorIterator, executor, ownError, db, query: copy, pageSize, signal: options?.signal,
    });
  }

  /** The key options of a builder, without the call's signal. */
  function builderOptions(options) {
    if (options === undefined) return undefined;
    const { signal, ...rest } = options;
    return snapshot(rest);
  }

  /** A native call of the one operation `name`, whose numeric reply carries no names. */
  async function reply(client, name, pending) {
    const buf = await typed(pending);
    try {
      throwIfError(buf);
    } catch (error) {
      throw await refused(error, { op: 'execute', batch: { queries: { [name]: { [name]: true } } } });
    }
    const { decodeDbReply } = await loadNumeric();
    return publicNumbers(decodeDbReply(buf));
  }

  const call = (client, method, ...args) => native[method].call(client, ...args);

  return {
    // ── interactive transactions ──────────────────────────────────────
    txBegin(db, repo, isolation, options) {
      return run(this, (executor) => executor.txBegin(db, repo, isolation), options, { op: 'tx_begin' });
    },
    async txExecute(db, txHandle, batch, options) {
      const copy = snapshot(batch);
      // As `execute`: administrative writes of the batch may be behind a refusal.
      return run(this, (executor) => executor.txExecute(db, txHandle, copy), options, { op: 'tx_execute', batch: copy });
    },
    async txCommit(db, txHandle, visibilityWait, options) {
      const wait = snapshot(visibilityWait);
      return run(this, (executor) => executor.txCommit(db, txHandle, wait), options, { op: 'tx_commit' });
    },
    txRollback(db, txHandle, options) {
      return run(this, (executor) => executor.txRollback(db, txHandle), options, { op: 'tx_rollback' });
    },
    async waitForVisibility(db, repo, version, wait, options) {
      const copy = snapshot(wait);
      const request = { op: 'wait_for_visibility' };
      return run(this, (executor) => executor.waitForVisibility(db, repo, version, copy), options, request);
    },

    // ── the database facade ───────────────────────────────────────────
    /** `run`, `query`, `batch`, `tx` and `runLive`, as `client.db` of `@shamir/client`. */
    db(name) {
      requireText(name, 'name');
      return database({ sdk: requireSdk(), client: this, name, cursorOf });
    },
    /** Names the pushes of a granted `subscribe(...)` op of this client. */
    pushNamer(db, op) {
      const entry = built(op);
      const namer = executorFor(this).then((executor) => executor.subscription(db, entry));
      namer.catch(() => undefined);
      return async (data) => {
        try {
          return publicNumbers(await (await namer)(data));
        } catch (error) {
          throw ownError(error);
        }
      };
    },

    // ── cursors ───────────────────────────────────────────────────────
    async createCursor(db, query, pageSize, options) {
      const copy = built(query);
      return send(this, ({ createCursor }) => createCursor(db, copy, pageSize), options);
    },
    fetchNext(cursorId, pageSize, options) {
      return send(this, ({ fetchNext }) => fetchNext(cursorId, pageSize), options);
    },
    cancelCursor(cursorId, options) {
      return send(this, ({ cancelCursor }) => cancelCursor(cursorId), options);
    },
    /** One raw cursor request of the builders; resolves to its reply. */
    async probeCursorOp(request, options) {
      const copy = snapshot(request);
      return run(this, (executor) => executor.request(copy), options, copy);
    },
    /** One record at a time; leaving a `for await` loop cancels the cursor. */
    async streamCursor(db, query, pageSize, options) {
      const copy = built(query);
      await loadSdk();
      return cursorOf(this, db, copy, pageSize, options);
    },

    // ── subscriptions ─────────────────────────────────────────────────
    /** Subscribe with one `subscribe(...)` op of `@shamir/client`. */
    async subscribe(db, op, options) {
      const entry = built(op);
      const { Batch } = await loadSdk();
      const batch = Batch.create('subscribe').add('subscribe', entry).build();
      const grant = (await this.execute(db, batch, undefined, options)).results.subscribe.value;
      if (grant.error !== undefined) throw faultError(grant.error.code);
      return this.subscription(db, entry, grant.sub);
    },
    /** The pushes of a subscription an `execute` of this client was granted. */
    async subscription(db, op, subId) {
      requireText(db, 'db');
      const id = toU64(subId, 'subId');
      const entry = built(op);
      const executor = await executorFor(this);
      const name = executor.subscription(db, entry);
      call(this, 'openSubscription', id);
      return new Subscription({
        native,
        client: this,
        db,
        id,
        name: (data) => name(data).catch((error) => {
          throw ownError(error);
        }),
      });
    },

    // ── point reads and status ────────────────────────────────────────
    /** `id` is the `_id` of a row, or its 16 bytes; a missing record throws `not_found`. */
    async getRecord(db, repo, table, id, options) {
      const key = typeof id === 'string' ? call(this, 'recordIdBytes', id) : Buffer.from(bytes(id, 'id'));
      const request = { op: 'get_record' };
      return run(this, (executor) => executor.getRecord(db, repo, table, new Uint8Array(key)), options, request);
    },
    operatorStatus(options) {
      return run(this, (executor) => executor.status(), options, { op: 'status' });
    },
    getDdlOpStatus(db, repo, table, opId, options) {
      const request = { op: 'get_ddl_op_status' };
      return run(this, (executor) => executor.ddlOpStatus(db, repo, table, opId), options, request);
    },

    // ── operator calls (superuser) ────────────────────────────────────
    async setSuperuser(user, on, options) {
      requireText(user, 'user');
      if (typeof on !== 'boolean') throw new TypeError('on must be a boolean');
      const resp = await abortable(options, () => typed(call(this, 'setSuperuser', user, on)));
      await answered('set_superuser', () => throwIfError(resp));
    },
    async listActivity(db, request, options) {
      const copy = snapshot(request);
      const { activityRequest } = await loadNumeric();
      const activity = activityRequest(db, copy);
      return (await run(this, (executor) => executor.request(activity), options, activity)).page;
    },
    async cancelRequest(db, requestExecId, options) {
      const id = toU64(requestExecId, 'requestExecId');
      const pending = () => reply(this, 'cancel_request', call(this, 'cancelRequest', db, id));
      return (await abortable(options, pending, { repeatable: true })).outcome;
    },
    async cancelTx(db, txHandle, options) {
      const handle = toU64(txHandle, 'txHandle');
      const pending = () => reply(this, 'cancel_tx', call(this, 'cancelTx', db, handle));
      return (await abortable(options, pending, { repeatable: true })).outcome;
    },
    async cancelCursorAdmin(db, cursorId, options) {
      const id = toU64(cursorId, 'cursorId');
      const pending = () => reply(this, 'cancel_cursor_admin', call(this, 'cancelCursorAdmin', db, id));
      return (await abortable(options, pending, { repeatable: true })).outcome;
    },
    async listShapeStats(db, { repo, limit } = {}, options) {
      requireText(repo, 'repo');
      const pending = () => reply(this, 'list_shape_stats', call(this, 'listShapeStats', db, repo, limit));
      return (await abortable(options, pending, { repeatable: true })).page;
    },
    async resetShapeStats(db, { repo } = {}, options) {
      requireText(repo, 'repo');
      const pending = () => reply(this, 'reset_shape_stats', call(this, 'resetShapeStats', db, repo));
      await abortable(options, pending);
    },
    /** One page of the server's log; to follow it send back the `continuation`. */
    async readLog(db, request, options) {
      const copy = snapshot(request);
      return operator(this, options, (numeric, sdk, dispatch) => numeric.readLog(dispatch, db, sdk.readLog(copy)));
    },
    /** One page of the audit log, newest first. */
    async readAudit(db, request, options) {
      const copy = snapshot(request);
      return operator(this, options, (numeric, sdk, dispatch) => numeric.readAudit(dispatch, db, sdk.readAudit(copy)));
    },
    /** The current metrics of the server. */
    async serverMetrics(db, request, options) {
      const copy = snapshot(request);
      return operator(this, options, (numeric, sdk, dispatch) =>
        numeric.serverMetrics(dispatch, db, sdk.serverMetrics(copy)));
    },
    /** The journal holds of `repo`, kept for replicas' first loads. */
    async listJournalHolds(db, { repo } = {}, options) {
      requireText(repo, 'repo');
      const { Batch, listJournalHolds } = await loadSdk();
      const batch = Batch.create('journal_holds').add('holds', listJournalHolds(repo)).build();
      return (await this.execute(db, batch, undefined, options)).results.holds.records[0].journal_holds;
    },
    async cancelJournalHold(db, { repo, id } = {}, options) {
      requireText(repo, 'repo');
      requireText(id, 'id');
      const { Batch, cancelJournalHold } = await loadSdk();
      const batch = Batch.create('journal_holds').add('cancel', cancelJournalHold(repo, id)).build();
      await this.execute(db, batch, undefined, options);
    },

    // ── the change journal and principals ─────────────────────────────
    async changesSince(db, repo, cursor, limit, incarnations) {
      const { requestChangesSince } = await loadNumeric();
      return requestChangesSince(this, db, repo, cursor, limit, incarnations);
    },
    /** The `principal64` of a user name, for `chown` and group membership. */
    async resolvePrincipal(username, options) {
      const { resolvePrincipal } = await loadNumeric();
      return resolvePrincipal(username, (db, batch) => this.execute(db, batch, undefined, options));
    },

    // ── online backup and logical export (superuser) ──────────────────
    startBackup(db, to, options) {
      return operator(this, options, (numeric, sdk, request) =>
        numeric.backupReceipt(request, db, sdk.startBackup(to), 'start'));
    },
    backupStatus(db, options) {
      return operator(this, options, (numeric, sdk, request) =>
        numeric.backupReceipt(request, db, sdk.backupStatus(), 'status'));
    },
    cancelBackup(db, options) {
      return operator(this, options, (numeric, sdk, request) =>
        numeric.backupReceipt(request, db, sdk.cancelBackup(), 'cancel'));
    },
    /** After a lost reply read `exportStatus`; do not send the start again. */
    async startExport(db, scope, options) {
      const copy = snapshot(scope);
      return operator(this, options, (numeric, sdk, request) =>
        numeric.exportStarted(request, db, sdk.startExport(db, copy)));
    },
    exportStatus(db, options) {
      return operator(this, options, (numeric, sdk, request) =>
        numeric.exportState(request, db, sdk.exportStatus()));
    },
    cancelExport(db, options) {
      return operator(this, options, (numeric, sdk, request) =>
        numeric.exportCancelled(request, db, sdk.cancelExport()));
    },

    // ── signing and login keys ────────────────────────────────────────
    /** The signer the destructive builders of `@shamir/client` take. */
    hmacTagHex(canonical) {
      return call(this, 'hmacTagHex', bytes(canonical, 'canonical'));
    },
    /** A copy of `op` tagged for `db`, as `signOp` of `@shamir/client`. */
    signOp(db, op) {
      return requireNumeric().signBatchOp(this, db, op);
    },
    async listAuthKeys(options) {
      const copy = builderOptions(options);
      return send(this, ({ listAuthKeys }) => listAuthKeys(copy), options);
    },
    async beginAuthKeyEnrollment(publicKey, label, options) {
      const key = snapshot(publicKey);
      const copy = builderOptions(options);
      return send(this, ({ beginAuthKeyEnrollment }) => beginAuthKeyEnrollment(key, label, copy), options);
    },
    /** What the new key signs for `addAuthKey`. */
    authKeyEnrollmentTranscript(publicKey, challenge, { forUser } = {}) {
      return call(
        this,
        'authKeyEnrollmentTranscript',
        bytes(publicKey, 'publicKey'),
        challenge.challenge_id,
        bytes(challenge.nonce, 'challenge.nonce'),
        toU64(challenge.expires_at_ns, 'challenge.expires_at_ns'),
        forUser,
      );
    },
    async addAuthKey(challengeId, publicKey, signature, options) {
      const key = snapshot(publicKey);
      const tag = snapshot(signature);
      const copy = builderOptions(options);
      const added = await send(this, ({ addAuthKey }) => addAuthKey(challengeId, key, tag, copy), options);
      return added.key;
    },
    async revokeAuthKey(kid, options) {
      const copy = builderOptions(options);
      return (await send(this, ({ revokeAuthKey }) => revokeAuthKey(kid, copy), options)).kid;
    },
  };
}

module.exports = { operations };
