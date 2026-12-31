/**
 * A server with the mcp-jack listener on, and an agent that calls it through the
 * npm client of mcp-jack the way the example of `docs/README.md` does.
 */

import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import * as path from 'node:path';

import type { NamedReply, NamedRequest, ShamirClient } from '../../../../index.js';
import { Ed25519Keypair, fromNamedReply } from '../../../../index.js';
import {
  ADMIN_PASSWORD,
  ADMIN_USER,
  HOST,
  SERVER_BIN,
  connectNativeAs,
  startMultiListenerServer,
  type MultiServerHandle,
} from '../../../e2e-harness.js';

const AUDIENCE = 'db.example.test';

/** Small, so that a test gets over it. */
const MAX_REPLY_BYTES = 16 * 1024;

export interface JackAgent {
  server: MultiServerHandle;
  /** The administrator over an ordinary connection. */
  admin: ShamirClient;
  /** Id of the login key of the agent, which is one of the administrator. */
  kid: string;
  /** What the client of mcp-jack resolves with. */
  call(request: NamedRequest): Promise<unknown>;
  /** The same as the values `ShamirClient` gives; a refusal throws. */
  ask(request: NamedRequest): Promise<NamedReply>;
  stop(): Promise<void>;
}

/** The key the agent pins, by the command an operator uses on a stopped server. */
function answerKey(dataDir: string): string {
  const printed = execFileSync(
    SERVER_BIN,
    ['--config', path.join(dataDir, 'server.ktav'), 'jack-public-key'],
    { encoding: 'utf8', timeout: 60_000 },
  );
  const key = /^public key \(base64url\): (\S+)$/m.exec(printed);
  if (key === null) throw new Error(`jack-public-key printed no key:\n${printed}`);
  return key[1]!;
}

async function enroll(admin: ShamirClient, key: Ed25519Keypair): Promise<string> {
  const challenge = await admin.beginAuthKeyEnrollment(key.publicKey, 'ts e2e agent');
  const transcript = admin.authKeyEnrollmentTranscript(key.publicKey, challenge);
  const added = await admin.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
  return added.key.kid;
}

export async function startJackAgent(): Promise<JackAgent> {
  // The key of the answers belongs to the data directory, which the first start makes.
  const first = await startMultiListenerServer();
  await first.end();
  const serverPublicKey = answerKey(first.dataDir);
  const server = await startMultiListenerServer({
    dataDir: first.dataDir,
    jack: { audience: AUDIENCE, maxReplyBytes: MAX_REPLY_BYTES },
  });
  const admin = await connectNativeAs('tcp', HOST, server.tcpPort, server.caPem, ADMIN_USER, ADMIN_PASSWORD);
  const seed = new Uint8Array(randomBytes(32));
  const kid = await enroll(admin, Ed25519Keypair.fromSeed(seed));

  // The setup of vitest hides `fetch`; imported afterwards, so that mcp-jack finds it.
  const scope = globalThis as { fetch?: unknown; nodeFetch?: unknown };
  scope.fetch = scope.nodeFetch;
  const { ClientUserKey, client: jack } = await import('mcp-jack');
  const caller = jack.clientFromProfile(
    { url: `http://${HOST}:${server.jackPort}/mcp`, aud: AUDIENCE, serverPublicKey },
    new ClientUserKey(seed),
    { encryption: 'required' },
  );
  const call = (request: NamedRequest): Promise<unknown> => caller.callTool('request', request);
  return {
    server,
    admin,
    kid,
    call,
    ask: async (request) => fromNamedReply(await call(request), request),
    stop: async () => {
      await admin.close();
      await server.stop();
    },
  };
}
