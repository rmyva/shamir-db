/**
 * Enrollment transcript against the vectors shared with Rust
 * (`crates/net/shamir-connect/test-vectors/auth_key_enrollment_v1.json`).
 */

import { describe, expect, it } from 'vitest';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { buildAuthKeyEnrollmentTranscript } from '../wire.js';
import { normalizeUsername } from '../../../../protocol/scram.js';
import {
  AUTH_KEY_ENROLL_V1,
  KEY_LOGIN_CREDENTIAL_PROOF_V1,
  utf8,
} from '../../../../../session-wire/transcript.js';
import {
  ed25519PublicKeyFromSeed,
  ed25519Sign,
  ed25519VerifyStrict,
} from '../../../../../session-wire/credential.js';

// auth-key/__tests__ → repo root is 9 directories up.
const vector = JSON.parse(readFileSync(resolve(
  dirname(fileURLToPath(import.meta.url)),
  '../../../../../../../../..',
  'crates/net/shamir-connect/test-vectors/auth_key_enrollment_v1.json',
), 'utf8')) as {
  fixed: {
    server_identity_public_hex: string;
    user_credential_seed_hex: string;
    user_credential_public_hex: string;
    account: string;
    challenge_id: string;
    nonce_hex: string;
    expires_at_ns: number;
  };
  domain_tags: Record<string, string>;
  expected: Record<string, string>;
  username_forms: { raw: string; normalized: string }[];
};

const platform = {
  sha256: (data: Uint8Array): Uint8Array => new Uint8Array(createHash('sha256').update(data).digest()),
};

function bytesOfHex(hex: string): Uint8Array {
  return Uint8Array.from(hex.match(/../g)!.map((pair) => parseInt(pair, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

const serverKey = bytesOfHex(vector.fixed.server_identity_public_hex);
const seed = bytesOfHex(vector.fixed.user_credential_seed_hex);
const publicKey = bytesOfHex(vector.fixed.user_credential_public_hex);
const challenge = {
  challenge_id: vector.fixed.challenge_id,
  nonce: bytesOfHex(vector.fixed.nonce_hex),
  expires_at_ns: BigInt(vector.fixed.expires_at_ns),
};

describe('auth-key enrollment transcript', () => {
  it('matches the shared transcript and signature vector', () => {
    expect(hexOf(utf8(AUTH_KEY_ENROLL_V1))).toBe(vector.domain_tags['auth_key_enroll_v1']);
    expect(hexOf(ed25519PublicKeyFromSeed(seed))).toBe(vector.fixed.user_credential_public_hex);
    const spellings = vector.username_forms
      .filter((form) => form.normalized === vector.fixed.account)
      .map((form) => form.raw);
    expect(spellings.length).toBeGreaterThan(1);
    for (const account of [vector.fixed.account, ...spellings]) {
      const transcript = buildAuthKeyEnrollmentTranscript(platform, serverKey, account, publicKey, challenge);
      expect(hexOf(transcript)).toBe(vector.expected['transcript_hex']);
      expect(hexOf(ed25519Sign(transcript, seed))).toBe(vector.expected['signature_hex']);
    }
  });

  it('names an account the way the server profile does', () => {
    for (const { raw, normalized } of vector.username_forms) {
      expect(normalizeUsername(raw), JSON.stringify(raw)).toBe(normalized);
    }
  });

  it('refuses a nonce that is not 32 bytes and a session without an account', () => {
    for (const length of [0, 31, 33, 72]) {
      expect(() => buildAuthKeyEnrollmentTranscript(
        platform, serverKey, 'alice', publicKey, { ...challenge, nonce: new Uint8Array(length) },
      )).toThrow(RangeError);
    }
    expect(() => buildAuthKeyEnrollmentTranscript(platform, serverKey, undefined, publicKey, challenge))
      .toThrow(TypeError);
  });

  it('never cross-verifies with a login credential proof', () => {
    const enrollment = buildAuthKeyEnrollmentTranscript(platform, serverKey, 'alice', publicKey, challenge);
    // A login credential proof: tag, then a length-prefixed 32-byte hash.
    const login = Uint8Array.from([...utf8(KEY_LOGIN_CREDENTIAL_PROOF_V1), 0, 0, 0, 32, ...new Uint8Array(32)]);
    expect(ed25519VerifyStrict(ed25519Sign(enrollment, seed), login, publicKey)).toBe(false);
    expect(ed25519VerifyStrict(ed25519Sign(login, seed), enrollment, publicKey)).toBe(false);
    expect(ed25519VerifyStrict(ed25519Sign(login, seed), login, publicKey)).toBe(true);
  });
});
