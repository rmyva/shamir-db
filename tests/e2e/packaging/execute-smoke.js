'use strict';

// Clean-consumer check of `execute` without a server. Run from a directory where
// the packed tarballs are installed: `node execute-smoke.js without-peer|with-peer`.

const assert = require('node:assert/strict');
const Module = require('node:module');
const process = require('node:process');

// `DbResponse::Batch` with no results.
const EMPTY_REPLY = Buffer.from('81038100840000018002900400', 'hex');

// Only the Node tarball: the real binding is loaded, nothing reaches it.
async function withoutPeer() {
  const { ShamirClient } = require('@shamir/client-node');
  const client = Object.create(ShamirClient.prototype);
  await assert.rejects(() => client.execute('db', {}), /npm install @shamir\/client@/);
}

// Both tarballs: the installed wrapper and `@shamir/client` lower a batch and
// name the reply; only the native call is replaced.
async function withPeer() {
  const sent = [];
  class NativeClient {
    async execute(db) {
      sent.push(db);
      return EMPTY_REPLY;
    }
  }
  const load = Module._load;
  Module._load = function (request, parent, isMain) {
    if (request === '../native/index.js') return { ShamirClient: NativeClient };
    return load.call(this, request, parent, isMain);
  };
  const { ShamirClient } = require('@shamir/client-node');
  const { Batch, ddl } = await import('@shamir/client');
  const batch = Batch.create('mk').add('mk', ddl.createDb('shop')).build();
  const reply = await new ShamirClient().execute('default', batch);
  assert.equal(reply.id, 'mk');
  assert.deepEqual(sent, ['default']);
  await namedForm(batch);
}

// Without a client: the named form a mcp-jack client carries.
async function namedForm(batch) {
  const { fromNamedReply, toNamedRequest, ShamirDbError } = require('@shamir/client-node');
  const named = await toNamedRequest(batch, { db: 'default' });
  assert.deepEqual(named.batch.queries, { mk: { create_db: 'shop' } });
  await assert.rejects(
    () => fromNamedReply({ kind: 'error', code: 'exists', message: 'Exists', outcome: 'not_applied', retryable: false }),
    (error) => error instanceof ShamirDbError && error.code === 'exists' && error.outcome === 'not_applied',
  );
}

const mode = process.argv[2];
const checks = { 'without-peer': withoutPeer, 'with-peer': withPeer };
checks[mode]().then(() => console.log(`execute smoke ${mode} OK`));
