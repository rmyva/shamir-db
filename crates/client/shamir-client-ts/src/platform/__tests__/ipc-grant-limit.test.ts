/**
 * Key login and reconnect over the real local-IPC socket class: the grant
 * carries the dictionaries and is larger than the 4 KiB pre-login limit, so
 * the limit must be raised once the server is verified (the password path is
 * in `core/protocol/session/__tests__/identity.test.ts`).
 */

import { describe, expect, it } from 'vitest';
import {
  openKeyLoginSession,
  openReconnectSession,
  browserWsBinding,
  ipcBinding,
} from '../../core/protocol/session/index.js';
import {
  buildKeyLoginReceiptTranscript,
  decodeKeyLoginHello,
  decodeKeyLoginProofsFrame,
  encodeKeyLoginGrantFrame,
} from '../../session-wire/key_login.js';
import {
  decodeReconnectChallengeFrame,
  decodeReconnectRequest,
  encodeReconnectGrantFrame,
} from '../../session-wire/reconnect.js';
import { Ed25519Keypair, createMacHolderSigner } from '../../session-wire/credential.js';
import { SessionHandle } from '../../session-wire/proof.js';
import {
  FakePeerSocket,
  ipcSocketOver,
  largeDictionaries,
  testPlatform,
} from '../../__tests__/connection/session-wire/session-peer.js';
import {
  HANDLE,
  INTERNAL_IDENTITY,
  SERVER_SEED,
  ed25519Sign,
  hex32,
  platform,
  reconnectChallenge,
  reconnectFixture,
  sampleGrant,
  scriptedChallenge,
  serverPub,
} from '../../__tests__/connection/session-wire/negative-helpers.js';

const trustedPin = platform.sha256(serverPub);

describe('a grant above 4 KiB on NodeIpcSocket', () => {
  it('is read after key login', async () => {
    const peer = new FakePeerSocket();
    let hello: ReturnType<typeof decodeKeyLoginHello>;
    peer.onSend = (body) => {
      if (peer.bodySent.length === 1) {
        hello = decodeKeyLoginHello(body);
        peer.pushFrame(scriptedChallenge(hello));
        return;
      }
      const { proofs } = decodeKeyLoginProofsFrame(body);
      const session = sampleGrant({ dictionaries: largeDictionaries() });
      const receiptSig = ed25519Sign(
        buildKeyLoginReceiptTranscript(
          platform, proofs.challengeTranscriptHash, session.handle,
          session.internalIdentity, session.generation, session.generationNonce,
        ),
        SERVER_SEED,
      );
      peer.pushFrame(encodeKeyLoginGrantFrame({
        grant: {
          username: hello.username,
          kid: hello.kid,
          sessionSigningKey: hello.sessionSigningKey,
          audience: hello.audience,
          serverIdentityKey: serverPub,
          serverIdentityVersion: 7n,
          challengeTranscriptHash: proofs.challengeTranscriptHash,
        },
        receiptSig,
        session,
      }));
    };

    // The binding and authority are those the scripted challenge is signed for.
    const opened = await openKeyLoginSession(
      testPlatform(peer),
      { socket: ipcSocketOver(peer), binding: browserWsBinding() },
      {
        username: 'alice',
        kid: 'kid-1',
        credentialKey: Ed25519Keypair.fromSeed(hex32(0x44)),
        canonicalAuthority: 'shamir.test:443',
        origin: 'https://shamir.test',
        trustedPin,
      },
    );
    expect(Array.from(opened.internalIdentity)).toEqual(Array.from(INTERNAL_IDENTITY));
  });

  it('is read after reconnect', async () => {
    const peer: FakePeerSocket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request),
      onProof: () => {
        const challenge = decodeReconnectChallengeFrame(
          reconnectChallenge(decodeReconnectRequest(peer.bodySent[0]!)),
        );
        peer.pushFrame(encodeReconnectGrantFrame({
          session: sampleGrant({
            generation: challenge.generation + 1n,
            connectionNonce: challenge.newConnectionNonce,
            handle: SessionHandle.fromBytes(hex32(0x66)),
            dictionaries: largeDictionaries(),
          }),
        }));
      },
    });

    const opened = await openReconnectSession(
      testPlatform(peer),
      { socket: ipcSocketOver(peer), binding: ipcBinding() },
      {
        handle: HANDLE,
        holder: createMacHolderSigner(platform, hex32(0x51)),
        trustedPin,
        internalIdentity: INTERNAL_IDENTITY,
      },
    );
    expect(opened.generation).toBe(3n);
  });
});
