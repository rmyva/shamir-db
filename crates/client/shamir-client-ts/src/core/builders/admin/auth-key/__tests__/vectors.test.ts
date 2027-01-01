import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import { encodeDbRequest, decodeDbRequest } from '../../../../support/wire-dict/root/request.js';
import { encodeDbResponse, decodeDbResponse } from '../../../../support/wire-dict/root/response.js';
import { WireStrictError } from '../../../../support/wire-dict/primitives/errors.js';
import {
  decodeAuthKeyAdded,
  decodeAuthKeyEnrollmentChallenge,
  decodeAuthKeyRevoked,
  decodeAuthKeysListed,
} from '../decode.js';
import type { AuthKeyView } from '../model.js';
import { addAuthKey, beginAuthKeyEnrollment, listAuthKeys, revokeAuthKey } from '../wire.js';

/** The typed op interfaces have no index signature; bridge to `DbRequestValue`. */
function encodeRequest(value: object): Uint8Array {
  return encodeDbRequest(value as { op: string } & Record<string, unknown>);
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function bytesOfHex(hex: string): Uint8Array {
  return Uint8Array.from(hex.match(/../g)!.map((pair) => parseInt(pair, 16)));
}

const sharedVectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly { readonly name: string; readonly kind: string; readonly hex: string }[];

// ── Samples ──────────────────────────────────────────────────────────────

const pub32 = Uint8Array.from({ length: 32 }, (_, i) => i + 1);
const sig64 = Uint8Array.from({ length: 64 }, (_, i) => i + 1);
const nonce = Uint8Array.of(7, 8, 9);

const activeView = {
  kid: 'k-1', algorithm: 'ed25519' as const, public_key: pub32, fingerprint: 'fp',
  label: 'lab', created_at_ns: 1000n, revoked_at_ns: null, credential_version: 4n,
};
const revokedView: AuthKeyView = { ...activeView, kid: 'k-2', revoked_at_ns: 9999n };

// ── Literal frozen Rust-layout wire frames (ids 28-31) ───────────────────

const LIST_ALICE = '811c8100a5616c696365';
const LIST_NULL = '811c8100c0';
const BEGIN_NULL = '811d8400c0010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a36c6162';
const BEGIN_BOB = '811d8400a3626f62010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a36c6162';
const ADD_CAROL = '811e8400a56361726f6c01a463682d3102c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003c4400102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f40';
const ADD_NULL = '811e8400c001a463682d3102c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003c4400102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f40';
const REVOKE_NULL = '811f8200c001a36b2d31';
const REVOKE_DAVE = '811f8200a46461766501a36b2d31';
const VIEW_ACTIVE = '8800a36b2d31010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806c00704';
const VIEW_REVOKED = '8800a36b2d32010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806cd270f0704';
const RESP_LISTED = '811c8100928800a36b2d31010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806c007048800a36b2d32010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806cd270f0704';
const RESP_LISTED_WITH_USER = '811c8200928800a36b2d31010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806c007048800a36b2d32010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806cd270f070401a5616c696365';
const RESP_CHALLENGE = '811d8300a463682d3101c40307080902cd1388';
const RESP_CHALLENGE_WITH_USER = '811d8400a463682d3101c40307080902cd138803a5616c696365';
const RESP_ADDED = '811e81008800a36b2d31010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806c00704';
const RESP_ADDED_WITH_USER = '811e82008800a36b2d31010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806c0070401a5616c696365';
const RESP_REVOKED = '811f8100a36b2d31';
const RESP_REVOKED_WITH_USER = '811f8200a36b2d3101a5616c696365';

describe('literal Rust-layout frames (frozen ids 28-31)', () => {
  it('encodes list_auth_keys byte-exactly (id 28)', () => {
    const named = listAuthKeys({ forUser: 'alice' });
    expect(hexOf(encodeRequest(named))).toBe(LIST_ALICE);
    const decoded = decodeDbRequest(bytesOfHex(LIST_ALICE));
    expect(decoded.op).toBe('list_auth_keys');
    expect(decoded).toStrictEqual(named);
    expect(hexOf(encodeRequest(decoded))).toBe(LIST_ALICE);

    const def = listAuthKeys();
    expect(hexOf(encodeRequest(def))).toBe(LIST_NULL);
    const defDecoded = decodeDbRequest(bytesOfHex(LIST_NULL));
    expect(defDecoded.op).toBe('list_auth_keys');
    expect(defDecoded).toStrictEqual(def);
    expect(hexOf(encodeRequest(defDecoded))).toBe(LIST_NULL);
  });

  it('encodes begin_auth_key_enrollment byte-exactly (id 29)', () => {
    const named = beginAuthKeyEnrollment(pub32, 'lab');
    expect(hexOf(encodeRequest(named))).toBe(BEGIN_NULL);
    const decoded = decodeDbRequest(bytesOfHex(BEGIN_NULL)) as unknown as { op: string; for_user: string | null; public_key: Uint8Array; label: string };
    expect(decoded.op).toBe('begin_auth_key_enrollment');
    expect(decoded.for_user).toBeNull();
    expect(Array.from(decoded.public_key)).toEqual(Array.from(pub32));
    expect(decoded.label).toBe('lab');
    expect(hexOf(encodeRequest(decoded))).toBe(BEGIN_NULL);

    const delegated = beginAuthKeyEnrollment(pub32, 'lab', { forUser: 'bob' });
    expect(hexOf(encodeRequest(delegated))).toBe(BEGIN_BOB);
    const bobDecoded = decodeDbRequest(bytesOfHex(BEGIN_BOB)) as unknown as typeof decoded;
    expect(bobDecoded.op).toBe('begin_auth_key_enrollment');
    expect(bobDecoded.for_user).toBe('bob');
    expect(Array.from(bobDecoded.public_key)).toEqual(Array.from(pub32));
    expect(bobDecoded.label).toBe('lab');
    expect(hexOf(encodeRequest(bobDecoded))).toBe(BEGIN_BOB);
  });

  it('encodes add_auth_key byte-exactly (id 30)', () => {
    const named = addAuthKey('ch-1', pub32, sig64, { forUser: 'carol' });
    expect(hexOf(encodeRequest(named))).toBe(ADD_CAROL);
    const decoded = decodeDbRequest(bytesOfHex(ADD_CAROL)) as unknown as { op: string; for_user: string | null; challenge_id: string; public_key: Uint8Array; signature: Uint8Array };
    expect(decoded.op).toBe('add_auth_key');
    expect(decoded.for_user).toBe('carol');
    expect(decoded.challenge_id).toBe('ch-1');
    expect(Array.from(decoded.public_key)).toEqual(Array.from(pub32));
    expect(Array.from(decoded.signature)).toEqual(Array.from(sig64));
    expect(hexOf(encodeRequest(decoded))).toBe(ADD_CAROL);

    const own = addAuthKey('ch-1', pub32, sig64);
    expect(hexOf(encodeRequest(own))).toBe(ADD_NULL);
    const nullDecoded = decodeDbRequest(bytesOfHex(ADD_NULL)) as unknown as typeof decoded;
    expect(nullDecoded.op).toBe('add_auth_key');
    expect(nullDecoded.for_user).toBeNull();
    expect(nullDecoded.challenge_id).toBe('ch-1');
    expect(Array.from(nullDecoded.public_key)).toEqual(Array.from(pub32));
    expect(Array.from(nullDecoded.signature)).toEqual(Array.from(sig64));
    expect(hexOf(encodeRequest(nullDecoded))).toBe(ADD_NULL);
  });

  it('encodes revoke_auth_key byte-exactly (id 31)', () => {
    const named = revokeAuthKey('k-1');
    expect(hexOf(encodeRequest(named))).toBe(REVOKE_NULL);
    const decoded = decodeDbRequest(bytesOfHex(REVOKE_NULL));
    expect(decoded.op).toBe('revoke_auth_key');
    expect(decoded).toStrictEqual(named);
    expect(hexOf(encodeRequest(decoded))).toBe(REVOKE_NULL);

    const delegated = revokeAuthKey('k-1', { forUser: 'dave' });
    expect(hexOf(encodeRequest(delegated))).toBe(REVOKE_DAVE);
    const daveDecoded = decodeDbRequest(bytesOfHex(REVOKE_DAVE));
    expect(daveDecoded.op).toBe('revoke_auth_key');
    expect(daveDecoded).toStrictEqual(delegated);
    expect(hexOf(encodeRequest(daveDecoded))).toBe(REVOKE_DAVE);
  });

  it('encodes auth_keys_listed byte-exactly (id 28)', () => {
    const named = { kind: 'auth_keys_listed', keys: [activeView, revokedView], user: null };
    expect(hexOf(encodeDbResponse(named as never))).toBe(RESP_LISTED);
    const decoded = decodeDbResponse(bytesOfHex(RESP_LISTED));
    expect((decoded as { kind: unknown }).kind).toBe('auth_keys_listed');
    expect(hexOf(encodeDbResponse(decoded))).toBe(RESP_LISTED);
    const typed = decodeAuthKeysListed(decoded);
    expect(typed.keys).toHaveLength(2);
    expect(typed.user).toBeNull();
    for (const view of typed.keys) {
      expect(typeof view.created_at_ns).toBe('bigint');
      expect(Object.keys(view).sort()).toEqual([
        'algorithm', 'created_at_ns', 'credential_version', 'fingerprint',
        'kid', 'label', 'public_key', 'revoked_at_ns',
      ]);
    }
    expect(typed.keys[0]!.created_at_ns).toBe(1000n);
    expect(typed.keys[0]!.credential_version).toBe(4n);
    expect(typed.keys[0]!.revoked_at_ns).toBeNull();
    expect(Array.from(typed.keys[0]!.public_key)).toEqual(Array.from(pub32));
    expect(typed.keys[1]!.revoked_at_ns).toBe(9999n);
  });

  it('encodes auth_keys_listed with the appended user slot', () => {
    const response = { kind: 'auth_keys_listed', keys: [activeView, revokedView], user: 'alice' };
    expect(hexOf(encodeDbResponse(response as never))).toBe(RESP_LISTED_WITH_USER);
    const typed = decodeAuthKeysListed(decodeDbResponse(bytesOfHex(RESP_LISTED_WITH_USER)));
    expect(typed.user).toBe('alice');
    expect(typed.keys.map((view) => view.kid)).toEqual(['k-1', 'k-2']);
  });

  it('decodes the legacy auth_keys_listed frame without its appended user slot', () => {
    const decoded = decodeDbResponse(bytesOfHex('811c8100928800a36b2d31010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806c007048800a36b2d32010002c4200102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f2003a2667004a36c616205cd03e806cd270f0704'));
    expect(decodeAuthKeysListed(decoded).user).toBeNull();
  });

  it('encodes auth_key_enrollment_challenge byte-exactly (id 29)', () => {
    const named = { kind: 'auth_key_enrollment_challenge', challenge_id: 'ch-1', nonce, expires_at_ns: 5000n, user: null };
    expect(hexOf(encodeDbResponse(named as never))).toBe(RESP_CHALLENGE);
    const decoded = decodeDbResponse(bytesOfHex(RESP_CHALLENGE));
    expect((decoded as { kind: unknown }).kind).toBe('auth_key_enrollment_challenge');
    expect(hexOf(encodeDbResponse(decoded))).toBe(RESP_CHALLENGE);
    const typed = decodeAuthKeyEnrollmentChallenge(decoded);
    expect(typed.challenge_id).toBe('ch-1');
    expect(Array.from(typed.nonce)).toEqual([7, 8, 9]);
    expect(typed.expires_at_ns).toBe(5000n);
    expect(typed.user).toBeNull();
  });

  it('encodes auth_key_enrollment_challenge with the appended user slot', () => {
    const response = { kind: 'auth_key_enrollment_challenge', challenge_id: 'ch-1', nonce, expires_at_ns: 5000n, user: 'alice' };
    expect(hexOf(encodeDbResponse(response as never))).toBe(RESP_CHALLENGE_WITH_USER);
    expect(decodeAuthKeyEnrollmentChallenge(decodeDbResponse(bytesOfHex(RESP_CHALLENGE_WITH_USER))).user).toBe('alice');
  });

  it('encodes auth_key_added byte-exactly (id 30)', () => {
    const named = { kind: 'auth_key_added', key: activeView, user: null };
    expect(hexOf(encodeDbResponse(named as never))).toBe(RESP_ADDED);
    const decoded = decodeDbResponse(bytesOfHex(RESP_ADDED));
    expect((decoded as { kind: unknown }).kind).toBe('auth_key_added');
    expect(hexOf(encodeDbResponse(decoded))).toBe(RESP_ADDED);
    const typed = decodeAuthKeyAdded(decoded);
    expect(typed.key.kid).toBe('k-1');
    expect(typed.key.created_at_ns).toBe(1000n);
    expect(typed.key.credential_version).toBe(4n);
    expect(Array.from(typed.key.public_key)).toEqual(Array.from(pub32));
    expect(typed.user).toBeNull();
  });

  it('encodes auth_key_added with the appended user slot', () => {
    const response = { kind: 'auth_key_added', key: activeView, user: 'alice' };
    expect(hexOf(encodeDbResponse(response as never))).toBe(RESP_ADDED_WITH_USER);
    expect(decodeAuthKeyAdded(decodeDbResponse(bytesOfHex(RESP_ADDED_WITH_USER))).user).toBe('alice');
  });

  it('encodes auth_key_revoked byte-exactly (id 31)', () => {
    const named = { kind: 'auth_key_revoked', kid: 'k-1', user: null };
    expect(hexOf(encodeDbResponse(named as never))).toBe(RESP_REVOKED);
    const decoded = decodeDbResponse(bytesOfHex(RESP_REVOKED));
    expect((decoded as { kind: unknown }).kind).toBe('auth_key_revoked');
    expect(hexOf(encodeDbResponse(decoded))).toBe(RESP_REVOKED);
    expect(decodeAuthKeyRevoked(decoded)).toStrictEqual({ kid: 'k-1', user: null });
  });

  it('encodes auth_key_revoked with the appended user slot', () => {
    const response = { kind: 'auth_key_revoked', kid: 'k-1', user: 'alice' };
    expect(hexOf(encodeDbResponse(response as never))).toBe(RESP_REVOKED_WITH_USER);
    expect(decodeAuthKeyRevoked(decodeDbResponse(bytesOfHex(RESP_REVOKED_WITH_USER))).user).toBe('alice');
  });

  // The same rows are round-tripped by the Rust `vector_tests.rs`.
  it('the shared Rust vectors carry exactly these frames', () => {
    const expected = new Map([
      ['dbrequest-list-auth-keys-user', LIST_ALICE],
      ['dbrequest-list-auth-keys-self', LIST_NULL],
      ['dbrequest-begin-auth-key-enrollment-self', BEGIN_NULL],
      ['dbrequest-begin-auth-key-enrollment-user', BEGIN_BOB],
      ['dbrequest-add-auth-key-user', ADD_CAROL],
      ['dbrequest-add-auth-key-self', ADD_NULL],
      ['dbrequest-revoke-auth-key-self', REVOKE_NULL],
      ['dbrequest-revoke-auth-key-user', REVOKE_DAVE],
      ['dbresponse-auth-keys-listed', RESP_LISTED],
      ['dbresponse-auth-key-enrollment-challenge', RESP_CHALLENGE],
      ['dbresponse-auth-key-added', RESP_ADDED],
      ['dbresponse-auth-key-revoked', RESP_REVOKED],
    ]);
    const shared = sharedVectors.filter((row) => row.kind === 'accept' && expected.has(row.name));
    expect(shared.map((row) => row.name).sort()).toEqual([...expected.keys()].sort());
    for (const row of shared) {
      expect(row.hex, row.name).toBe(expected.get(row.name));
    }
  });
});

// ── Negative wire cases ──────────────────────────────────────────────────

describe('negative wire cases', () => {
  it('rejects unknown root fields on encode with invalid-shape', () => {
    const request = () => encodeRequest({ op: 'list_auth_keys', for_user: null, extra: 1 });
    expect(request).toThrow(WireStrictError);
    expect(request).toThrow(expect.objectContaining({ kind: 'invalid-shape' }));
    const response = () => encodeDbResponse({ kind: 'auth_key_revoked', kid: 'k-1', extra: 1 } as never);
    expect(response).toThrow(WireStrictError);
    expect(response).toThrow(expect.objectContaining({ kind: 'invalid-shape' }));
  });

  it('rejects unknown fields inside AuthKeyView on encode', () => {
    const encode = () => encodeDbResponse({ kind: 'auth_key_added', key: { ...activeView, extra: 1 } } as never);
    expect(encode).toThrow(WireStrictError);
    expect(encode).toThrow(expect.objectContaining({ kind: 'invalid-shape' }));
  });

  it('rejects truncated and empty frames with WireStrictError', () => {
    const requestBytes = encodeRequest(listAuthKeys({ forUser: 'alice' }));
    const responseBytes = encodeDbResponse({ kind: 'auth_key_revoked', kid: 'k-1' } as never);
    expect(() => decodeDbRequest(requestBytes.slice(0, -1))).toThrow(WireStrictError);
    expect(() => decodeDbResponse(responseBytes.slice(0, -1))).toThrow(WireStrictError);
    expect(() => decodeDbRequest(new Uint8Array(0))).toThrow(WireStrictError);
    expect(() => decodeDbResponse(new Uint8Array(0))).toThrow(WireStrictError);
  });
});
