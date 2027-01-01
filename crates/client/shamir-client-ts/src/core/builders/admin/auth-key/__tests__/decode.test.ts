import { describe, expect, it } from 'vitest';

import {
  AuthKeyProtocolError,
  decodeAuthKeyAdded,
  decodeAuthKeyEnrollmentChallenge,
  decodeAuthKeyRevoked,
  decodeAuthKeyView,
  decodeAuthKeysListed,
} from '../decode.js';
import type { AuthKeySend } from '../client.js';
import { sendAddAuthKey, sendBeginAuthKeyEnrollment, sendListAuthKeys, sendRevokeAuthKey } from '../client.js';
import type { AuthKeyView } from '../model.js';

const pub32 = Uint8Array.from({ length: 32 }, (_, i) => i + 1);
const sig64 = Uint8Array.from({ length: 64 }, (_, i) => i + 1);
const nonce = Uint8Array.of(7, 8, 9);

const viewSource = {
  kid: 'k-1', algorithm: 'ed25519', public_key: pub32, fingerprint: 'fp',
  label: 'lab', created_at_ns: 1000, revoked_at_ns: null, credential_version: 4,
};
const typedView: AuthKeyView = {
  kid: 'k-1', algorithm: 'ed25519', public_key: pub32, fingerprint: 'fp',
  label: 'lab', created_at_ns: 1000n, revoked_at_ns: null, credential_version: 4n,
};

function expectShapeMismatch(decode: () => unknown): void {
  expect(decode).toThrow(AuthKeyProtocolError);
  expect(decode).toThrow(expect.objectContaining({ code: 'shape_mismatch', retryable: false }));
}

describe('decodeAuthKeyView', () => {
  it('normalizes number u64 fields to bigint', () => {
    expect(decodeAuthKeyView(viewSource)).toStrictEqual(typedView);
    expect(Array.from(decodeAuthKeyView(viewSource).public_key)).toEqual(Array.from(pub32));
  });

  it('accepts bigint u64 fields unchanged', () => {
    expect(decodeAuthKeyView({ ...viewSource, created_at_ns: 1000n, credential_version: 4n }))
      .toStrictEqual(typedView);
  });

  it('decodes a revoked key', () => {
    expect(decodeAuthKeyView({ ...viewSource, revoked_at_ns: 42 })).toStrictEqual({ ...typedView, revoked_at_ns: 42n });
    expect(decodeAuthKeyView({ ...viewSource, revoked_at_ns: 42n }).revoked_at_ns).toBe(42n);
  });

  it('projects exactly the 8 fields and drops extras', () => {
    const view = decodeAuthKeyView({ ...viewSource, extra: 'drop' });
    expect(Object.keys(view).sort()).toEqual([
      'algorithm', 'created_at_ns', 'credential_version', 'fingerprint',
      'kid', 'label', 'public_key', 'revoked_at_ns',
    ]);
    expect('extra' in view).toBe(false);
  });

  it.each([
    { name: 'kid 1', patch: { kid: 1 } },
    { name: "algorithm 'p256'", patch: { algorithm: 'p256' } },
    { name: 'algorithm 0', patch: { algorithm: 0 } },
    { name: "public_key '01'", patch: { public_key: '01' } },
    { name: 'public_key [1]', patch: { public_key: [1] } },
    { name: 'fingerprint null', patch: { fingerprint: null } },
    { name: 'label false', patch: { label: false } },
    { name: 'created_at_ns -1', patch: { created_at_ns: -1 } },
    { name: 'created_at_ns 1.5', patch: { created_at_ns: 1.5 } },
    { name: 'created_at_ns NaN', patch: { created_at_ns: Number.NaN } },
    { name: 'created_at_ns above MAX_SAFE_INTEGER', patch: { created_at_ns: Number.MAX_SAFE_INTEGER + 1 } },
    { name: 'created_at_ns above u64', patch: { created_at_ns: 0x1_0000_0000_0000_0000n } },
    { name: 'revoked_at_ns undefined', patch: { revoked_at_ns: undefined } },
    { name: "revoked_at_ns '1'", patch: { revoked_at_ns: '1' } },
    { name: 'credential_version null', patch: { credential_version: null } },
  ])('rejects $name', ({ patch }) => {
    expectShapeMismatch(() => decodeAuthKeyView({ ...viewSource, ...patch }));
  });

  it.each([{ value: null }, { value: undefined }, { value: false }, { value: [] }])(
    'rejects non-object input $value',
    ({ value }) => {
      expectShapeMismatch(() => decodeAuthKeyView(value));
      expectShapeMismatch(() => decodeAuthKeysListed(value));
      expectShapeMismatch(() => decodeAuthKeyEnrollmentChallenge(value));
      expectShapeMismatch(() => decodeAuthKeyAdded(value));
      expectShapeMismatch(() => decodeAuthKeyRevoked(value));
    },
  );
});

describe('decodeAuthKeysListed', () => {
  it('decodes keys and drops extra fields', () => {
    expect(decodeAuthKeysListed({ keys: [viewSource], user: 'alice', extra: true })).toStrictEqual({ keys: [typedView], user: 'alice' });
  });

  it.each([
    { name: 'keys not an array', page: { keys: viewSource } },
    { name: 'key element not an object', page: { keys: [7] } },
    { name: 'keys missing', page: {} },
  ])('rejects $name', ({ page }) => {
    expectShapeMismatch(() => decodeAuthKeysListed(page));
  });
});

describe('decodeAuthKeyEnrollmentChallenge', () => {
  it('decodes a challenge', () => {
    expect(decodeAuthKeyEnrollmentChallenge({ challenge_id: 'ch-1', nonce, expires_at_ns: 5000, user: 'alice' }))
      .toStrictEqual({ challenge_id: 'ch-1', nonce, expires_at_ns: 5000n, user: 'alice' });
  });

  it.each([
    { name: 'missing challenge_id', source: { nonce, expires_at_ns: 5000 } },
    { name: 'numeric challenge_id', source: { challenge_id: 1, nonce, expires_at_ns: 5000 } },
    { name: 'missing nonce', source: { challenge_id: 'ch-1', expires_at_ns: 5000 } },
    { name: 'string nonce', source: { challenge_id: 'ch-1', nonce: '070809', expires_at_ns: 5000 } },
    { name: 'missing expires_at_ns', source: { challenge_id: 'ch-1', nonce } },
    { name: 'negative expires_at_ns', source: { challenge_id: 'ch-1', nonce, expires_at_ns: -1 } },
  ])('rejects $name', ({ source }) => {
    expectShapeMismatch(() => decodeAuthKeyEnrollmentChallenge(source));
  });
});

describe('decodeAuthKeyAdded and decodeAuthKeyRevoked', () => {
  it('decodes auth_key_added', () => {
    expect(decodeAuthKeyAdded({ key: viewSource, user: 'alice' })).toStrictEqual({ key: typedView, user: 'alice' });
    expectShapeMismatch(() => decodeAuthKeyAdded({ key: { ...viewSource, kid: 1 } }));
    expectShapeMismatch(() => decodeAuthKeyAdded({}));
  });

  it('decodes auth_key_revoked', () => {
    expect(decodeAuthKeyRevoked({ kid: 'k-1', user: 'alice' })).toStrictEqual({ kid: 'k-1', user: 'alice' });
    expectShapeMismatch(() => decodeAuthKeyRevoked({ kid: 1 }));
  });

  it('decodes legacy replies without their appended user member and validates present values', () => {
    expect(decodeAuthKeysListed({ keys: [] }).user).toBeNull();
    expect(decodeAuthKeyEnrollmentChallenge({ challenge_id: 'ch-1', nonce, expires_at_ns: 5000 }).user).toBeNull();
    expect(decodeAuthKeyAdded({ key: viewSource }).user).toBeNull();
    expect(decodeAuthKeyRevoked({ kid: 'k-1' }).user).toBeNull();
    expectShapeMismatch(() => decodeAuthKeysListed({ keys: [], user: false }));
    expectShapeMismatch(() => decodeAuthKeyEnrollmentChallenge({ challenge_id: 'ch-1', nonce, expires_at_ns: 5000, user: false }));
    expectShapeMismatch(() => decodeAuthKeyAdded({ key: viewSource, user: false }));
    expectShapeMismatch(() => decodeAuthKeyRevoked({ kid: 'k-1', user: false }));
  });
});

describe('send helpers', () => {
  function spy(reply: Record<string, unknown>): { send: AuthKeySend; calls: object[] } {
    const calls: object[] = [];
    return { calls, send: async (request: object) => { calls.push(request); return reply; } };
  }

  it('sendListAuthKeys sends exactly the builder output and decodes', async () => {
    const { send, calls } = spy({ kind: 'auth_keys_listed', keys: [viewSource], user: 'alice' });
    const result = await sendListAuthKeys(send, { forUser: 'alice' });
    expect(result).toStrictEqual({ keys: [typedView], user: 'alice' });
    expect(calls).toStrictEqual([{ op: 'list_auth_keys', for_user: 'alice' }]);
  });

  it('sendListAuthKeys rejects a wrong response kind', async () => {
    const { send } = spy({ kind: 'pong' });
    await expect(sendListAuthKeys(send)).rejects.toMatchObject({
      name: 'AuthKeyProtocolError', code: 'unexpected_response', retryable: false,
    });
  });

  it('sendBeginAuthKeyEnrollment sends once and decodes the challenge', async () => {
    const { send, calls } = spy({ kind: 'auth_key_enrollment_challenge', challenge_id: 'ch-1', nonce, expires_at_ns: 5000, user: 'alice' });
    const result = await sendBeginAuthKeyEnrollment(send, pub32, 'lab');
    expect(result).toStrictEqual({ challenge_id: 'ch-1', nonce, expires_at_ns: 5000n, user: 'alice' });
    expect(calls).toHaveLength(1);
  });

  it('sendBeginAuthKeyEnrollment rejects a wrong kind without protocol confusion', async () => {
    const { send } = spy({ kind: 'auth_key_added' });
    await expect(sendBeginAuthKeyEnrollment(send, pub32, 'lab')).rejects.toMatchObject({ code: 'unexpected_response' });
  });

  it.each([31, 33])('sendBeginAuthKeyEnrollment rejects %s-byte keys before sending', async (length) => {
    const { send, calls } = spy({ kind: 'auth_key_enrollment_challenge', challenge_id: 'c', nonce, expires_at_ns: 1 });
    await expect(sendBeginAuthKeyEnrollment(send, new Uint8Array(length), 'lab')).rejects.toThrow(RangeError);
    expect(calls).toHaveLength(0);
  });

  it('sendAddAuthKey sends once and decodes the added key', async () => {
    const { send, calls } = spy({ kind: 'auth_key_added', key: viewSource, user: 'alice' });
    const result = await sendAddAuthKey(send, 'ch-1', pub32, sig64);
    expect(result).toStrictEqual({ key: typedView, user: 'alice' });
    expect(calls).toStrictEqual([{
      op: 'add_auth_key', for_user: null, challenge_id: 'ch-1', public_key: pub32, signature: sig64,
    }]);
  });

  it('sendAddAuthKey rejects a wrong response kind', async () => {
    const { send } = spy({ kind: 'pong' });
    await expect(sendAddAuthKey(send, 'ch-1', pub32, sig64)).rejects.toMatchObject({ code: 'unexpected_response' });
  });

  it.each([{ pubLength: 31 }, { sigLength: 63 }, { sigLength: 65 }])(
    'sendAddAuthKey rejects bad key material $pubLength/$sigLength before sending',
    async ({ pubLength, sigLength }) => {
      const { send, calls } = spy({ kind: 'auth_key_added', key: viewSource });
      await expect(sendAddAuthKey(
        send, 'ch-1', new Uint8Array(pubLength ?? 32), new Uint8Array(sigLength ?? 64),
      )).rejects.toThrow(RangeError);
      expect(calls).toHaveLength(0);
    },
  );

  it('sendRevokeAuthKey sends and decodes', async () => {
    const { send, calls } = spy({ kind: 'auth_key_revoked', kid: 'k-1', user: 'alice' });
    await expect(sendRevokeAuthKey(send, 'k-1')).resolves.toStrictEqual({ kid: 'k-1', user: 'alice' });
    expect(calls).toStrictEqual([{ op: 'revoke_auth_key', for_user: null, kid: 'k-1' }]);
  });

  it('sendRevokeAuthKey rejects a wrong response kind', async () => {
    const { send } = spy({ kind: 'pong' });
    await expect(sendRevokeAuthKey(send, 'k-1')).rejects.toMatchObject({ code: 'unexpected_response' });
  });

  it('rejects wrong key material types before sending', async () => {
    const { send, calls } = spy({ kind: 'auth_key_added', key: viewSource });
    await expect(sendAddAuthKey(send, 'ch-1', '00ff' as never, sig64)).rejects.toThrow(TypeError);
    await expect(sendAddAuthKey(send, 'ch-1', pub32, '00ff' as never)).rejects.toThrow(TypeError);
    expect(calls).toHaveLength(0);
  });
});
