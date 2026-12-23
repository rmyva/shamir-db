import { describe, expect, it } from 'vitest';

import { admin as adminFlat } from '../../index.js';
import { admin } from '../../admin.js';
import {
  MAX_AUTH_KEY_KID_BYTES,
  MAX_AUTH_KEY_LABEL_BYTES,
  type AddAuthKeyOp,
  type BeginAuthKeyEnrollmentOp,
  type ListAuthKeysOp,
  type RevokeAuthKeyOp,
} from '../model.js';
import { addAuthKey, beginAuthKeyEnrollment, listAuthKeys, revokeAuthKey } from '../wire.js';

const pub = Uint8Array.from({ length: 32 }, (_, i) => i + 1);
const sig = Uint8Array.from({ length: 64 }, (_, i) => i + 1);

describe('listAuthKeys', () => {
  it('defaults to for_user null', () => {
    expect(listAuthKeys()).toStrictEqual({ op: 'list_auth_keys', for_user: null } satisfies ListAuthKeysOp);
  });

  it('passes a given forUser through', () => {
    expect(listAuthKeys({ forUser: 'alice' })).toStrictEqual({ op: 'list_auth_keys', for_user: 'alice' });
  });

  it('maps an explicit undefined forUser to null', () => {
    expect(listAuthKeys({ forUser: undefined })).toStrictEqual({ op: 'list_auth_keys', for_user: null });
  });
});

describe('beginAuthKeyEnrollment', () => {
  it('builds the canonical op with a null for_user', () => {
    expect(beginAuthKeyEnrollment(pub, 'lab')).toStrictEqual({
      op: 'begin_auth_key_enrollment', for_user: null, algorithm: 'ed25519', public_key: pub, label: 'lab',
    } satisfies BeginAuthKeyEnrollmentOp);
  });

  it('honors forUser and explicit algorithm options', () => {
    expect(beginAuthKeyEnrollment(pub, 'lab', { forUser: 'bob', algorithm: 'ed25519' }))
      .toStrictEqual({
        op: 'begin_auth_key_enrollment', for_user: 'bob', algorithm: 'ed25519', public_key: pub, label: 'lab',
      });
  });

  it('passes the same Uint8Array through and accepts any length (wire level)', () => {
    const sample = Uint8Array.of(1, 2, 3);
    const op = beginAuthKeyEnrollment(sample, 'lab');
    expect(op.public_key).toBe(sample);
    expect(Array.from(op.public_key)).toEqual([1, 2, 3]);
  });

  it('rejects a hex string or array as the public key (bytes, never hex)', () => {
    expect(() => beginAuthKeyEnrollment('010203' as never, 'lab')).toThrow(TypeError);
    expect(() => beginAuthKeyEnrollment([1, 2, 3] as never, 'lab')).toThrow(TypeError);
  });
});

describe('addAuthKey', () => {
  it('builds the canonical op', () => {
    expect(addAuthKey('ch-1', pub, sig)).toStrictEqual({
      op: 'add_auth_key', for_user: null, challenge_id: 'ch-1', public_key: pub, signature: sig,
    } satisfies AddAuthKeyOp);
  });

  it('honors forUser', () => {
    expect(addAuthKey('ch-1', pub, sig, { forUser: 'carol' }).for_user).toBe('carol');
  });

  it('accepts short sample bytes', () => {
    expect(Array.from(addAuthKey('c', Uint8Array.of(9), Uint8Array.of(8, 7)).signature)).toEqual([8, 7]);
  });

  it('rejects a non-Uint8Array signature', () => {
    expect(() => addAuthKey('ch-1', pub, '00ff' as never)).toThrow(TypeError);
    expect(() => addAuthKey('ch-1', pub, [1] as never)).toThrow(TypeError);
  });
});

describe('revokeAuthKey', () => {
  it('builds the canonical op', () => {
    expect(revokeAuthKey('k-1')).toStrictEqual({ op: 'revoke_auth_key', for_user: null, kid: 'k-1' } satisfies RevokeAuthKeyOp);
  });

  it('honors forUser', () => {
    expect(revokeAuthKey('k-1', { forUser: 'dave' })).toStrictEqual({ op: 'revoke_auth_key', for_user: 'dave', kid: 'k-1' });
  });
});

describe('label validation', () => {
  it.each([
    { name: '128 ASCII chars', label: 'a'.repeat(128), ok: true },
    { name: '129 ASCII chars', label: 'a'.repeat(129), ok: false },
    { name: "64 'é' (128 UTF-8 bytes)", label: 'é'.repeat(64), ok: true },
    { name: "65 'é' (130 UTF-8 bytes)", label: 'é'.repeat(65), ok: false },
    { name: 'newline', label: 'lab\n', ok: false },
    { name: 'NUL', label: 'lab\u0000', ok: false },
    { name: 'DEL', label: 'lab\u007f', ok: false },
    { name: 'NEL', label: 'lab\u0085', ok: false },
  ])('$name -> $ok', ({ label, ok }) => {
    const build = () => beginAuthKeyEnrollment(pub, label);
    if (ok) expect(() => build()).not.toThrow();
    else expect(build).toThrow(RangeError);
  });

  it('rejects a non-string label with TypeError', () => {
    expect(() => beginAuthKeyEnrollment(pub, 42 as never)).toThrow(TypeError);
  });

  it('exports the documented byte cap', () => {
    expect(MAX_AUTH_KEY_LABEL_BYTES).toBe(128);
  });
});

describe('kid validation', () => {
  it.each([
    { name: 'empty string', kid: '' },
    { name: '65 chars', kid: 'a'.repeat(65) },
    { name: 'space', kid: 'a b' },
    { name: 'slash', kid: 'a/b' },
  ])('rejects $name with RangeError', ({ kid }) => {
    expect(() => revokeAuthKey(kid)).toThrow(RangeError);
  });

  it('accepts a 64-char kid', () => {
    expect(revokeAuthKey('a'.repeat(MAX_AUTH_KEY_KID_BYTES)).kid).toBe('a'.repeat(64));
  });

  it('rejects a non-string kid with TypeError', () => {
    expect(() => revokeAuthKey(7 as never)).toThrow(TypeError);
  });
});

describe('option validation', () => {
  it('rejects a non-string forUser', () => {
    expect(() => listAuthKeys({ forUser: 7 } as never)).toThrow(TypeError);
  });

  it.each([
    { name: 'null', options: null },
    { name: 'false', options: false },
    { name: 'array', options: [] },
  ])('rejects $name options', ({ options }) => {
    expect(() => listAuthKeys(options as never)).toThrow(TypeError);
  });

  it('rejects unknown option keys and bad algorithm values', () => {
    expect(() => listAuthKeys({ forUser: 'a', bogus: 1 } as never)).toThrow(TypeError);
    expect(() => beginAuthKeyEnrollment(pub, 'lab', { algorithm: 'p256' as never })).toThrow(TypeError);
  });

  it('rejects a non-string challengeId', () => {
    expect(() => addAuthKey(1 as never, pub, sig)).toThrow(TypeError);
  });
});

describe('admin namespace', () => {
  it('exposes the four auth-key builders with identical behavior', () => {
    expect(admin.listAuthKeys({ forUser: 'alice' })).toStrictEqual(listAuthKeys({ forUser: 'alice' }));
    expect(admin.beginAuthKeyEnrollment(pub, 'lab')).toStrictEqual(beginAuthKeyEnrollment(pub, 'lab'));
    expect(admin.addAuthKey('ch-1', pub, sig)).toStrictEqual(addAuthKey('ch-1', pub, sig));
    expect(admin.revokeAuthKey('k-1')).toStrictEqual(revokeAuthKey('k-1'));
  });

  it('is also reachable from the flat builders index', () => {
    expect(adminFlat.listAuthKeys({ forUser: 'alice' })).toStrictEqual(listAuthKeys({ forUser: 'alice' }));
  });
});
