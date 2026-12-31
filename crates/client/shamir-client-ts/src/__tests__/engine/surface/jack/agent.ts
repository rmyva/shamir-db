/**
 * A server with the mcp-jack listener on, and agents that call it through the
 * npm client of mcp-jack the way the example of `docs/README.md` does.
 */

import { randomBytes } from 'node:crypto';

import type { NamedReply, NamedRequest, ShamirClient } from '../../../../index.js';
import { Ed25519Keypair, fromNamedReply } from '../../../../index.js';
import { FailureRecorder, withFailureDiagnostics } from '../../../connection/support/failure-diagnostics.js';
import {
  ADMIN_PASSWORD,
  ADMIN_USER,
  HOST,
  connectNativeAs,
  startMultiListenerServer,
  type MultiServerHandle,
} from '../../../e2e-harness.js';

const AUDIENCE = 'db.example.test';

/** Small, so that a test gets over it. */
const MAX_REPLY_BYTES = 16 * 1024;

export interface JackAgent {
  /** Id of its login key, which is one of the administrator. */
  kid: string;
  /** What the client of mcp-jack resolves with. */
  call(request: NamedRequest): Promise<unknown>;
  /** The same as the values `ShamirClient` gives; a refusal throws. */
  ask(request: NamedRequest): Promise<NamedReply>;
}

export interface JackServer {
  logs(): string;
  /** The administrator over an ordinary connection. */
  admin: ShamirClient;
  /** An agent with a login key of its own. */
  agent(): Promise<JackAgent>;
  stop(): Promise<void>;
}

async function enroll(admin: ShamirClient, key: Ed25519Keypair): Promise<string> {
  const challenge = await admin.beginAuthKeyEnrollment(key.publicKey, 'ts e2e agent');
  const transcript = admin.authKeyEnrollmentTranscript(key.publicKey, challenge);
  const added = await admin.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
  return added.key.kid;
}

/** The package, with the `fetch` that the setup of vitest hides. */
async function mcpJack(): Promise<typeof import('mcp-jack')> {
  const scope = globalThis as { fetch?: unknown; nodeFetch?: unknown };
  scope.fetch = scope.nodeFetch;
  return import('mcp-jack');
}

async function connectAgent(admin: ShamirClient, listener: { port: number; answerKey: string }): Promise<JackAgent> {
  const { ClientUserKey, client: jack } = await mcpJack();
  const seed = new Uint8Array(randomBytes(32));
  const kid = await enroll(admin, Ed25519Keypair.fromSeed(seed));
  const caller = jack.clientFromProfile(
    { url: `http://${HOST}:${listener.port}/mcp`, aud: AUDIENCE, serverPublicKey: listener.answerKey },
    new ClientUserKey(seed),
    { encryption: 'required' },
  );
  const call = (request: NamedRequest): Promise<unknown> => caller.callTool('request', request);
  return { kid, call, ask: async (request) => fromNamedReply(await call(request), request) };
}

export async function startJackServer(): Promise<JackServer> {
  const server: MultiServerHandle = await startMultiListenerServer({
    jack: { audience: AUDIENCE, maxReplyBytes: MAX_REPLY_BYTES },
  });
  const recorder = new FailureRecorder();
  try {
    return await withFailureDiagnostics(recorder, () => server.logs(), async () => {
      const listener = server.jack;
      if (listener === undefined) throw new Error('the server names no mcp-jack listener and its key');
      recorder.mark('started');
      const admin = await connectNativeAs('tcp', HOST, server.tcpPort, server.caPem, ADMIN_USER, ADMIN_PASSWORD);
      return {
        logs: () => server.logs(),
        admin,
        agent: () => connectAgent(admin, listener),
        stop: async () => {
          try {
            await admin.close();
          } finally {
            await server.stop();
          }
        },
      };
    });
  } catch (error) {
    // Nobody else knows the process.
    await server.stop();
    throw error;
  }
}
