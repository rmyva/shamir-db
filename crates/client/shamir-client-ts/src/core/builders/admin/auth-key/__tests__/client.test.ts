import { describe, expect, it } from 'vitest';

import {
  AuthKeyChannelError,
  AuthKeyProtocolError,
  MAX_AUTH_KEY_LABEL_BYTES,
  type AuthKeyEnrollmentChallenge,
  type AuthKeyAdded,
  type AuthKeyRevoked,
  type AuthKeyView,
  type AuthKeysListed,
} from '../../../../../browser.js';
import { WireStrictError } from '../../../../support/wire-dict/primitives/errors.js';
import { encodeDbResponse } from '../../../../support/wire-dict/root/response.js';
import { ShamirDbError } from '../../../../support/errors.js';
import { fixture } from '../../../../visibility/__tests__/fixture.js';

const pub32 = Uint8Array.from({ length: 32 }, (_, i) => i + 1);
const sig64 = Uint8Array.from({ length: 64 }, (_, i) => i + 1);

const viewWire = {
  kid: 'k-1', algorithm: 'ed25519', public_key: pub32, fingerprint: 'fp',
  label: 'lab', created_at_ns: 1000, revoked_at_ns: null, credential_version: 4,
};
const typedView: AuthKeyView = {
  kid: 'k-1', algorithm: 'ed25519', public_key: pub32, fingerprint: 'fp',
  label: 'lab', created_at_ns: 1000n, revoked_at_ns: null, credential_version: 4n,
};

describe('auth-key methods over an allowed (IPC) channel', () => {
  it('listAuthKeys sends for_user and decodes AuthKeysListed', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.listAuthKeys({ forUser: 'alice' });
      const sent = await f.nextRequest();
      f.respond({ kind: 'auth_keys_listed', keys: [viewWire], user: 'alice' });
      const result: AuthKeysListed = await pending;
      expect(sent).toStrictEqual({ op: 'list_auth_keys', for_user: 'alice' });
      expect(result).toStrictEqual({ keys: [typedView], user: 'alice' });
      expect(Array.from(result.keys[0]!.public_key)).toEqual(Array.from(pub32));
    } finally {
      await f.client.close();
    }
  });

  it('listAuthKeys defaults to for_user null', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.listAuthKeys();
      const sent = await f.nextRequest();
      f.respond({ kind: 'auth_keys_listed', keys: [] });
      const result = await pending;
      expect(result.user).toBeNull();
      expect(sent).toStrictEqual({ op: 'list_auth_keys', for_user: null });
    } finally {
      await f.client.close();
    }
  });

  it('beginAuthKeyEnrollment decodes the enrollment challenge', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.beginAuthKeyEnrollment(pub32, 'lab');
      const sent = await f.nextRequest();
      f.respond({ kind: 'auth_key_enrollment_challenge', challenge_id: 'ch-1', nonce: Uint8Array.of(7, 8, 9), expires_at_ns: 5000, user: 'alice' });
      const result: AuthKeyEnrollmentChallenge = await pending;
      expect(sent.op).toBe('begin_auth_key_enrollment');
      expect(sent.for_user).toBeNull();
      expect(sent.algorithm).toBe('ed25519');
      expect(sent.label).toBe('lab');
      expect(Array.from(sent.public_key as Uint8Array)).toEqual(Array.from(pub32));
      expect(result.challenge_id).toBe('ch-1');
      expect(Array.from(result.nonce)).toEqual([7, 8, 9]);
      expect(result.expires_at_ns).toBe(5000n);
      expect(result.user).toBe('alice');
    } finally {
      await f.client.close();
    }
  });

  it('addAuthKey sends the signed completion and decodes AuthKeyAdded', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.addAuthKey('ch-1', pub32, sig64);
      const sent = await f.nextRequest();
      f.respond({ kind: 'auth_key_added', key: viewWire, user: 'alice' });
      const result: AuthKeyAdded = await pending;
      expect(sent.op).toBe('add_auth_key');
      expect(sent.for_user).toBeNull();
      expect(sent.challenge_id).toBe('ch-1');
      expect(Array.from(sent.public_key as Uint8Array)).toEqual(Array.from(pub32));
      expect(Array.from(sent.signature as Uint8Array)).toEqual(Array.from(sig64));
      expect(result).toStrictEqual({ key: typedView, user: 'alice' });
    } finally {
      await f.client.close();
    }
  });

  it('revokeAuthKey sends the kid and decodes AuthKeyRevoked', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.revokeAuthKey('k-1');
      const sent = await f.nextRequest();
      f.respond({ kind: 'auth_key_revoked', kid: 'k-1', user: 'alice' });
      const result: AuthKeyRevoked = await pending;
      expect(sent).toStrictEqual({ op: 'revoke_auth_key', for_user: null, kid: 'k-1' });
      expect(result).toStrictEqual({ kid: 'k-1', user: 'alice' });
    } finally {
      await f.client.close();
    }
  });
});

describe('channel-policy refusal over the browser profile', () => {
  it('refuses all four methods with AuthKeyChannelError before anything is sent', async () => {
    const f = await fixture();
    try {
      await expect(f.client.listAuthKeys()).rejects.toBeInstanceOf(AuthKeyChannelError);
      await expect(f.client.beginAuthKeyEnrollment(pub32, 'lab')).rejects.toBeInstanceOf(AuthKeyChannelError);
      await expect(f.client.addAuthKey('ch-1', pub32, sig64)).rejects.toBeInstanceOf(AuthKeyChannelError);
      await expect(f.client.revokeAuthKey('k-1')).rejects.toBeInstanceOf(AuthKeyChannelError);
      await expect(f.client.listAuthKeys()).rejects.toMatchObject({
        code: 'auth_key_channel_forbidden', channel: 'browser', retryable: false,
      });
      expect(f.requests).toEqual([]);
    } finally {
      await f.client.close();
    }
  });
});

describe('client-side validation before sending', () => {
  it.each([0, 31, 33])('rejects a %s-byte public key with nothing sent', async (length) => {
    const f = await fixture(0, 'ipc');
    try {
      await expect(f.client.beginAuthKeyEnrollment(new Uint8Array(length), 'lab')).rejects.toThrow(RangeError);
      expect(f.requests).toEqual([]);
    } finally {
      await f.client.close();
    }
  });

  it.each([0, 63, 65])('rejects a %s-byte signature with nothing sent', async (length) => {
    const f = await fixture(0, 'ipc');
    try {
      await expect(f.client.addAuthKey('ch-1', pub32, new Uint8Array(length))).rejects.toThrow(RangeError);
      expect(f.requests).toEqual([]);
    } finally {
      await f.client.close();
    }
  });

  it('rejects an oversize label with nothing sent', async () => {
    const f = await fixture(0, 'ipc');
    try {
      await expect(f.client.beginAuthKeyEnrollment(pub32, 'a'.repeat(MAX_AUTH_KEY_LABEL_BYTES + 1)))
        .rejects.toThrow(RangeError);
      expect(f.requests).toEqual([]);
    } finally {
      await f.client.close();
    }
  });

  it('rejects a control-character label with nothing sent', async () => {
    const f = await fixture(0, 'ipc');
    try {
      await expect(f.client.beginAuthKeyEnrollment(pub32, 'lab\n')).rejects.toThrow(RangeError);
      expect(f.requests).toEqual([]);
    } finally {
      await f.client.close();
    }
  });
});

describe('server-side failures', () => {
  it('surfaces ShamirDbError access_denied with locally rendered detail', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.listAuthKeys();
      await f.nextRequest();
      f.respondNumeric({ kind: 'error', code: 'access_denied' });
      await expect(pending).rejects.toBeInstanceOf(ShamirDbError);
      await expect(pending).rejects.toMatchObject({ code: 'access_denied', detail: 'Access denied' });
    } finally {
      await f.client.close();
    }
  });

  it('rejects an unexpected response kind as AuthKeyProtocolError', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.listAuthKeys();
      await f.nextRequest();
      f.respond({ kind: 'pong' });
      await expect(pending).rejects.toBeInstanceOf(AuthKeyProtocolError);
      await expect(pending).rejects.toMatchObject({ code: 'unexpected_response', retryable: false });
    } finally {
      await f.client.close();
    }
  });

  it('rejects a truncated response frame with WireStrictError', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.listAuthKeys();
      await f.nextRequest();
      const bytes = encodeDbResponse({ kind: 'auth_keys_listed', keys: [] });
      f.respondNumeric(bytes.slice(0, -1));
      await expect(pending).rejects.toBeInstanceOf(WireStrictError);
    } finally {
      await f.client.close();
    }
  });
});
