/**
 * Negative tests, part 2 — key-login verify-before-sign (pin + rotation
 * chains) and reconnect negatives (verify-before-sign, successor checks,
 * lost peer).
 */

import { describe, expect, it } from 'vitest';
import {
  decodeKeyLoginHello,
  buildRotationProofInput,
} from '../../../session-wire/key_login.js';
import { ROTATION_MAX_TRANSITION_NS } from '../../../session-wire/transcript.js';
import {
  decodeReconnectChallengeFrame,
  decodeReconnectProofFrame,
  decodeReconnectRequest,
  encodeReconnectGrantFrame,
} from '../../../session-wire/reconnect.js';
import { decodeProofRequestFrame } from '../../../session-wire/proof.js';
import { SessionHandle } from '../../../session-wire/proof.js';
import type { SessionGrant } from '../../../session-wire/session.js';
import {
  ReconnectRequiredError,
  ServerIdentityChangedError,
  SessionAuthError,
} from '../../../core/support/errors.js';
import { ShamirClient } from '../../../core/client/client.js';
import type { KeyLoginConnectOptions } from '../../../core/protocol/session/key-login.js';
import type { ReconnectOptions } from '../../../core/protocol/session/open.js';
import { FakePeerSocket, testPlatform } from './session-peer.js';
import { ed25519Sign } from '../../../session-wire/credential.js';
import {
  FUTURE_NS,
  OLD_SEED,
  connectKey,
  credentialSpyKey,
  keyLoginFixture,
  oldPub,
  platform,
  reconnectChallenge,
  reconnectFixture,
  reconnectOpts,
  sampleGrant,
  scriptedChallenge,
  serverPub,
  hex32,
  sig64,
} from './negative-helpers.js';

/** Sign a rotation proof input with the given seed (fixture helper). */
function ed25519SignOf(
  previousPub: Uint8Array,
  currentPub: Uint8Array,
  transitionUntilNs: bigint,
  seed: Uint8Array,
): Uint8Array {
  return ed25519Sign(buildRotationProofInput(platform, previousPub, currentPub, transitionUntilNs), seed);
}

// ── 3. key login: verify-before-sign ─────────────────────────────────────────

describe('key login verifies the challenge before any signing', () => {
  const cases: Array<{
    name: string;
    challenge: (hello: ReturnType<typeof decodeKeyLoginHello>) => Uint8Array;
    pin?: () => Uint8Array;
    expectName: 'ServerIdentityChangedError' | 'SessionAuthError';
    reason?: 'pin_mismatch' | 'identity_sig_invalid';
    code?: string;
  }> = [
    {
      name: 'invalid challenge signature',
      challenge: (hello) => scriptedChallenge(hello, { challengeSig: sig64(0xde) }),
      expectName: 'ServerIdentityChangedError',
      reason: 'identity_sig_invalid',
    },
    {
      name: 'expired challenge',
      challenge: (hello) => scriptedChallenge(hello, { expiresAtNs: BigInt(Date.now()) * 1_000_000n - 1n }),
      expectName: 'SessionAuthError',
      code: 'challenge_expired',
    },
    {
      name: 'pin mismatch without rotation chain',
      challenge: (hello) => scriptedChallenge(hello),
      pin: () => platform.sha256(hex32(0x99)),
      expectName: 'ServerIdentityChangedError',
      reason: 'pin_mismatch',
    },
    {
      name: 'rotation chain whose previousPub does not hash to the pin',
      challenge: (hello) => {
        const ghost = hex32(0x77);
        return scriptedChallenge(hello, {
          rotation: {
            previousPub: ghost,
            transitionUntilNs: FUTURE_NS(),
            rotationProof: ed25519SignOf(ghost, serverPub, FUTURE_NS(), ghost),
          },
        });
      },
      pin: () => platform.sha256(oldPub),
      expectName: 'ServerIdentityChangedError',
      reason: 'pin_mismatch',
    },
    {
      name: 'rotation chain with an invalid rotation proof',
      challenge: (hello) =>
        scriptedChallenge(hello, {
          rotation: { previousPub: oldPub, transitionUntilNs: FUTURE_NS(), rotationProof: sig64(0x33) },
        }),
      pin: () => platform.sha256(oldPub),
      expectName: 'ServerIdentityChangedError',
      reason: 'pin_mismatch',
    },
    {
      name: 'rotation chain with an expired transition window',
      challenge: (hello) => {
        const transitionUntil = BigInt(Date.now()) * 1_000_000n - 1n;
        return scriptedChallenge(hello, {
          rotation: {
            previousPub: oldPub,
            transitionUntilNs: transitionUntil,
            rotationProof: ed25519SignOf(oldPub, serverPub, transitionUntil, OLD_SEED),
          },
        });
      },
      pin: () => platform.sha256(oldPub),
      expectName: 'ServerIdentityChangedError',
      reason: 'pin_mismatch',
    },
    {
      name: 'rotation chain with a transition window beyond ROTATION_MAX_TRANSITION_NS',
      challenge: (hello) => {
        const transitionUntil = FUTURE_NS() + ROTATION_MAX_TRANSITION_NS + 1n;
        return scriptedChallenge(hello, {
          rotation: {
            previousPub: oldPub,
            transitionUntilNs: transitionUntil,
            rotationProof: ed25519SignOf(oldPub, serverPub, transitionUntil, OLD_SEED),
          },
        });
      },
      pin: () => platform.sha256(oldPub),
      expectName: 'ServerIdentityChangedError',
      reason: 'pin_mismatch',
    },
  ];

  for (const c of cases) {
    it(`rejects: ${c.name} — 0 credential signatures, only the hello on the wire`, async () => {
      const { key, signCalls } = credentialSpyKey(OLD_SEED);
      const socket = keyLoginFixture(c.challenge);
      let failure: unknown;
      try {
        await connectKey(socket, key, c.pin?.());
        throw new Error('expected connectWithKey to reject');
      } catch (err) {
        failure = err;
      }
      expect(failure).toBeInstanceOf(
        c.expectName === 'ServerIdentityChangedError' ? ServerIdentityChangedError : SessionAuthError,
      );
      if (c.reason !== undefined) {
        expect((failure as ServerIdentityChangedError).reason).toBe(c.reason);
      }
      if (c.code !== undefined) {
        expect((failure as SessionAuthError).code).toBe(c.code);
      }
      // Verification happened BEFORE signing: the credential key never signed
      // and only the hello frame left the client.
      expect(signCalls()).toBe(0);
      expect(socket.bodySent.length).toBe(1);
      expect(() => decodeKeyLoginHello(socket.bodySent[0]!)).not.toThrow();
    });
  }

  it('a valid rotation chain is refused like password login: nothing signed, the new pin reported', async () => {
    const { key, signCalls } = credentialSpyKey(OLD_SEED);
    const transitionUntil = FUTURE_NS();
    const socket = keyLoginFixture((hello) =>
      scriptedChallenge(hello, {
        rotation: {
          previousPub: oldPub,
          transitionUntilNs: transitionUntil,
          rotationProof: ed25519SignOf(oldPub, serverPub, transitionUntil, OLD_SEED),
        },
      }),
    );

    const failure = await connectKey(socket, key, platform.sha256(oldPub)).then(
      () => undefined,
      (error: unknown) => error,
    );

    expect(failure).toBeInstanceOf(ServerIdentityChangedError);
    expect((failure as ServerIdentityChangedError).reason).toBe('pin_mismatch');
    expect(Array.from((failure as ServerIdentityChangedError).presentedPin!)).toEqual(
      Array.from(platform.sha256(serverPub)),
    );
    const rotation = (failure as ServerIdentityChangedError).rotation!;
    expect(Array.from(rotation.previousPin)).toEqual(Array.from(platform.sha256(oldPub)));
    expect(Array.from(rotation.newPin)).toEqual(Array.from(platform.sha256(serverPub)));
    expect(rotation.transitionUntilNs).toBe(transitionUntil);
    expect(signCalls()).toBe(0);
    expect(socket.bodySent.length).toBe(1);
  });

  it('without a pin key login is refused before a byte is sent, even with acceptNewHost', async () => {
    const { key, signCalls } = credentialSpyKey(OLD_SEED);
    const socket = keyLoginFixture((hello) => scriptedChallenge(hello));
    const unpinned = {
      host: 'shamir.test',
      port: 443,
      username: 'alice',
      kid: 'kid-1',
      credentialKey: key,
      acceptNewHost: true,
    } as unknown as KeyLoginConnectOptions;

    await expect(ShamirClient.connectWithKey(testPlatform(socket), unpinned)).rejects.toMatchObject({
      code: 'invalid_request',
    });

    expect(socket.sent.length).toBe(0);
    expect(signCalls()).toBe(0);
  });
});

// ── 4. reconnect negatives ───────────────────────────────────────────────────

describe('reconnect rejects before sending any proof frame', () => {
  async function expectFailure(
    script: Parameters<typeof reconnectFixture>[0],
    extra: Parameters<typeof reconnectOpts>[0],
    expectIdentity: boolean,
  ): Promise<FakePeerSocket> {
    const socket = reconnectFixture(script);
    let failure: unknown;
    try {
      await ShamirClient.reconnect(testPlatform(socket), reconnectOpts(extra));
      throw new Error('expected reconnect to reject');
    } catch (err) {
      failure = err;
    }
    expect(failure).toBeInstanceOf(expectIdentity ? ServerIdentityChangedError : ReconnectRequiredError);
    return socket;
  }

  it('pin mismatch → ServerIdentityChangedError, only the request frame sent', async () => {
    const socket = await expectFailure(
      { challenge: (request) => reconnectChallenge(request) },
      { trustedPin: platform.sha256(hex32(0x99)) },
      true,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('without a pin nothing is dialled or sent', async () => {
    const socket = reconnectFixture({ challenge: (request) => reconnectChallenge(request) });
    let dials = 0;
    const counting = testPlatform(socket, {
      openSocket: async () => {
        dials += 1;
        return socket;
      },
    });
    const unpinned = { ...reconnectOpts(), trustedPin: undefined } as unknown as ReconnectOptions;

    await expect(ShamirClient.reconnect(counting, unpinned)).rejects.toMatchObject({
      code: 'invalid_request',
    });

    expect(dials).toBe(0);
    expect(socket.sent.length).toBe(0);
  });

  it('a wrong trustedPin is not masked by a matching expectedServerIdentityKey', async () => {
    const socket: FakePeerSocket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request),
      onProof: () => void socket.close(),
    });

    await expect(
      ShamirClient.reconnect(
        testPlatform(socket),
        reconnectOpts({ trustedPin: platform.sha256(hex32(0x99)), expectedServerIdentityKey: serverPub }),
      ),
    ).rejects.toBeInstanceOf(ServerIdentityChangedError);

    expect(socket.bodySent.length).toBe(1);
  });

  it('a challenge naming an Origin is refused when none was sent (IPC)', async () => {
    const socket: FakePeerSocket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request, { origin: 'https://other.example' }),
      onProof: () => void socket.close(),
    });

    await expect(
      ShamirClient.reconnectLocal(testPlatform(socket, { ipc: true }), {
        ...reconnectOpts(),
        addr: '\\\\.\\pipe\\shamir-test',
      }),
    ).rejects.toBeInstanceOf(ReconnectRequiredError);

    expect(socket.bodySent.length).toBe(1);
  });

  it('expected server identity version mismatch → ServerIdentityChangedError, no proof frame', async () => {
    const socket = await expectFailure(
      { challenge: (request) => reconnectChallenge(request, { serverIdentityVersion: 9n }) },
      { expectedServerIdentityVersion: 7n },
      true,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('invalid challenge signature → ServerIdentityChangedError, no proof frame', async () => {
    const socket = await expectFailure(
      {
        challenge: (request) => {
          const bytes = reconnectChallenge(request);
          bytes[bytes.length - 1] ^= 0xff;
          return bytes;
        },
      },
      {},
      true,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('expired challenge → ReconnectRequiredError, no proof frame', async () => {
    const socket = await expectFailure(
      {
        challenge: (request) =>
          reconnectChallenge(request, { expiresAtNs: BigInt(Date.now()) * 1_000_000n - 1n }),
      },
      {},
      false,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('audience mismatch → ReconnectRequiredError, no proof frame', async () => {
    const socket = await expectFailure(
      { challenge: (request) => reconnectChallenge(request, { audience: 'other-db' }) },
      { audience: 'shamir-db' },
      false,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('binding-mode mismatch → ReconnectRequiredError, no proof frame', async () => {
    const socket = await expectFailure(
      { challenge: (request) => reconnectChallenge(request, { bindingMode: 1 }) },
      {},
      false,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('mismatched handle digest → ReconnectRequiredError, no proof frame', async () => {
    const socket = await expectFailure(
      { challenge: (request) => reconnectChallenge(request, { handleDigest: hex32(0x77) }) },
      {},
      false,
    );
    expect(socket.bodySent.length).toBe(1);
  });

  it('mismatched client nonce echo → ReconnectRequiredError, no proof frame', async () => {
    const socket = await expectFailure(
      { challenge: (request) => reconnectChallenge(request, { clientNonce: hex32(0x33) }) },
      {},
      false,
    );
    expect(socket.bodySent.length).toBe(1);
  });
});

describe('reconnect successor checks and lost peer', () => {
  function grantForWith(
    overrides: Partial<SessionGrant>,
  ): (challenge: ReturnType<typeof decodeReconnectChallengeFrame>) => Uint8Array {
    return (challenge) => {
      const session = sampleGrant({
        generation: challenge.generation + 1n,
        connectionNonce: challenge.newConnectionNonce,
        handle: HANDLE_ROTATED,
        ...overrides,
      });
      return encodeReconnectGrantFrame({ session });
    };
  }

  async function expectSuccessorFailure(
    grantFor: (challenge: ReturnType<typeof decodeReconnectChallengeFrame>) => Uint8Array,
  ): Promise<FakePeerSocket> {
    const socket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request),
      onProof: () => {
        const challenge = decodeReconnectChallengeFrame(
          reconnectChallenge(decodeReconnectRequest(socket.bodySent[0]!)),
        );
        socket.pushFrame(grantFor(challenge));
      },
    });
    let failure: unknown;
    try {
      await ShamirClient.reconnect(testPlatform(socket), reconnectOpts());
      throw new Error('expected reconnect to reject');
    } catch (err) {
      failure = err;
    }
    expect(failure).toBeInstanceOf(ReconnectRequiredError);
    return socket;
  }

  it('grant with a wrong generation → ReconnectRequiredError after the proof was sent', async () => {
    const socket = await expectSuccessorFailure(grantForWith({ generation: 99n }));
    expect(socket.bodySent.length).toBe(2);
    expect(() => decodeReconnectProofFrame(socket.bodySent[1]!)).not.toThrow();
  });

  it('grant echoing the OLD handle → ReconnectRequiredError', async () => {
    const socket = await expectSuccessorFailure(grantForWith({ handle: HANDLE_OLD }));
    expect(socket.bodySent.length).toBe(2);
  });

  it('grant naming another session identity → ReconnectRequiredError', async () => {
    const socket = await expectSuccessorFailure(grantForWith({ internalIdentity: hex32(0x64) }));
    expect(socket.bodySent.length).toBe(2);
  });

  it('grant with a wrong connectionNonce → ReconnectRequiredError', async () => {
    const socket = await expectSuccessorFailure(grantForWith({ connectionNonce: hex32(0x11) }));
    expect(socket.bodySent.length).toBe(2);
  });

  it('lost peer after the proof → ReconnectRequiredError, exactly one request frame, no automatic retry', async () => {
    const socket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request),
      onProof: () => {
        // The peer disappears right after receiving the proof.
        void socket.close();
      },
    });
    let failure: unknown;
    try {
      await ShamirClient.reconnect(testPlatform(socket), reconnectOpts());
      throw new Error('expected reconnect to reject');
    } catch (err) {
      failure = err;
    }
    expect(failure).toBeInstanceOf(ReconnectRequiredError);
    // Exactly one request + one proof frame — no automatic retry.
    expect(socket.bodySent.length).toBe(2);
    expect(() => decodeReconnectRequest(socket.bodySent[0]!)).not.toThrow();
    expect(() => decodeReconnectProofFrame(socket.bodySent[1]!)).not.toThrow();
  });
});

describe('reconnect identity version', () => {
  it('a server-stated version is accepted when the client knows none', async () => {
    const socket = reconnectFixture({
      challenge: (request) => reconnectChallenge(request, { serverIdentityVersion: 7n }),
      onProof: () => {
        void socket.close();
      },
    });
    await expect(
      ShamirClient.reconnect(testPlatform(socket), reconnectOpts()),
    ).rejects.toBeInstanceOf(ReconnectRequiredError);
    // The proof left: the version alone did not refuse the challenge.
    expect(socket.bodySent.length).toBe(2);
    expect(() => decodeReconnectProofFrame(socket.bodySent[1]!)).not.toThrow();
  });
});

// Local handle aliases for the successor checks.
const HANDLE_OLD = SessionHandle.fromBytes(hex32(0x62));
const HANDLE_ROTATED = SessionHandle.fromBytes(hex32(0x66));
