/**
 * Credential algorithms, holder keys, signatures, and holder proofs.
 *
 * TS mirror of `crates/net/shamir-connect/src/common/model/session/credential.rs`.
 * Both password-derived MAC keys and Ed25519 session-signing keys use the
 * same `HolderProof` / `HolderSigner` surface. Key material is never exposed
 * through `toString` / `toJSON` / error messages.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import * as ed from '@noble/ed25519';
import { Point } from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { WireStrictError } from '../core/support/wire-dict/primitives/errors.js';
import type { Platform } from '../core/support/platform.js';

// Sync noble calls need the sync sha512 hook installed exactly once.
if (ed.etc.sha512Sync === undefined) {
  ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
}

/** User credential algorithm identifier. */
export const CREDENTIAL_ALGORITHM_ED25519 = 1;

/** Kind of holder proof (1 Ed25519 64-byte signature, 2 MAC 32-byte tag). */
export type HolderKind = 1 | 2;

const ED25519_PROOF_BYTES = 64;
const MAC_PROOF_BYTES = 32;
const SEED_BYTES = 32;

/** Proof that the holder controls the session key. */
export interface HolderProof {
  readonly kind: HolderKind;
  readonly bytes: Uint8Array;
}

function proofLength(kind: HolderKind): number {
  return kind === 1 ? ED25519_PROOF_BYTES : MAC_PROOF_BYTES;
}

/** Encode as `kind byte || proof bytes`, validating the exact length. */
export function encodeHolderProof(proof: HolderProof): Uint8Array {
  const expected = proofLength(proof.kind);
  if (proof.bytes.length !== expected) {
    throw new RangeError(`holder proof must be ${expected} bytes for kind ${proof.kind}`);
  }
  const out = new Uint8Array(1 + proof.bytes.length);
  out[0] = proof.kind;
  out.set(proof.bytes, 1);
  return out;
}

/** Decode `kind byte || proof bytes`, rejecting trailing/unknown data. */
export function decodeHolderProof(bytes: Uint8Array): HolderProof {
  if (bytes.length < 1) {
    throw new WireStrictError('decode', 'holder proof: empty');
  }
  const kind = bytes[0]!;
  if (kind !== 1 && kind !== 2) {
    throw new WireStrictError('decode', 'holder proof: unknown kind');
  }
  const body = bytes.subarray(1);
  if (body.length !== proofLength(kind as HolderKind)) {
    throw new WireStrictError('decode', 'holder proof: wrong length');
  }
  return { kind: kind as HolderKind, bytes: new Uint8Array(body) };
}

// ── Ed25519 primitives ───────────────────────────────────────────────────────

/** Derive the 32-byte Ed25519 public key from a 32-byte seed. */
export function ed25519PublicKeyFromSeed(seed: Uint8Array): Uint8Array {
  if (seed.length !== SEED_BYTES) {
    throw new RangeError('ed25519 seed must be 32 bytes');
  }
  return ed.getPublicKey(seed);
}

/** Sign a message with an Ed25519 seed; returns the 64-byte signature. */
export function ed25519Sign(message: Uint8Array, seed: Uint8Array): Uint8Array {
  if (seed.length !== SEED_BYTES) {
    throw new RangeError('ed25519 seed must be 32 bytes');
  }
  return ed.sign(message, seed);
}

/**
 * Strict Ed25519 verification (mirrors dalek `verify_strict`): canonical
 * A/R encodings, non-small-order and torsion-free points, canonical S below
 * the group order, exact equation. Never throws.
 */
export function ed25519VerifyStrict(
  signature: Uint8Array,
  message: Uint8Array,
  publicKey: Uint8Array,
): boolean {
  try {
    if (signature.length !== ED25519_PROOF_BYTES || publicKey.length !== SEED_BYTES) return false;
    const a = Point.fromHex(publicKey, false);
    const rBytes = signature.subarray(0, 32);
    const r = Point.fromHex(rBytes, false);
    if (a.isSmallOrder() || r.isSmallOrder() || !a.isTorsionFree() || !r.isTorsionFree()) return false;
    let s = 0n;
    for (let i = 31; i >= 0; i--) s = (s << 8n) | BigInt(signature[32 + i]!);
    const order = ed.CURVE.n;
    if (s >= order) return false;
    const digest = sha512(ed.etc.concatBytes(rBytes, publicKey, message));
    let k = 0n;
    for (let i = 63; i >= 0; i--) k = (k << 8n) | BigInt(digest[i]!);
    k %= order;
    const multiply = (p: Point, n: bigint): Point => (n === 0n ? Point.ZERO : p.multiply(n, false));
    return multiply(Point.BASE, s).equals(r.add(multiply(a, k)));
  } catch {
    return false;
  }
}

// ── key handles / signers ────────────────────────────────────────────────────

/** A signing key handle exposing only the public key and a sign operation. */
export interface Ed25519KeyHandle {
  readonly publicKey: Uint8Array;
  /** Whether `sign` resolves synchronously. */
  readonly synchronous?: boolean;
  sign(message: Uint8Array): Uint8Array | Promise<Uint8Array>;
  /** Erase the private material this handle holds, when it can. */
  destroy?(): void;
}

/** Ed25519 keypair holding a private seed copy; seed is never exposed. */
export class Ed25519Keypair implements Ed25519KeyHandle {
  readonly publicKey: Uint8Array;
  readonly synchronous = true;
  readonly #seed: Uint8Array;

  constructor(seed: Uint8Array) {
    if (seed.length !== SEED_BYTES) {
      throw new RangeError('ed25519 seed must be 32 bytes');
    }
    this.#seed = new Uint8Array(seed);
    this.publicKey = ed25519PublicKeyFromSeed(this.#seed);
  }

  /** Wrap an existing seed. */
  static fromSeed(seed: Uint8Array): Ed25519Keypair {
    return new Ed25519Keypair(seed);
  }

  /** Generate a fresh keypair from platform random or global crypto. */
  static generate(platformRandomBytes?: (n: number) => Uint8Array): Ed25519Keypair {
    const seed = platformRandomBytes !== undefined
      ? platformRandomBytes(SEED_BYTES)
      : ed.utils.randomPrivateKey();
    return new Ed25519Keypair(seed);
  }

  /** 64-byte Ed25519 signature over `message`. */
  sign(message: Uint8Array): Uint8Array {
    return ed25519Sign(message, this.#seed);
  }

  /** Zero the seed; the keypair cannot sign any more. */
  destroy(): void {
    this.#seed.fill(0);
  }

  toString(): string {
    return 'Ed25519Keypair(<REDACTED>)';
  }

  toJSON(): string {
    return '<REDACTED>';
  }
}

/** Holder-side signer over a fixed transcript. */
export interface HolderSigner {
  readonly kind: HolderKind;
  readonly synchronous: boolean;
  prove(transcript: Uint8Array): Uint8Array | Promise<Uint8Array>;
  /** Erase the session key, when the signer can (logout). */
  destroy?(): void;
}

/** Redacted debug strings shared by signer implementations. */
const SIGNER_DEBUG = 'HolderSigner(<REDACTED>)';
const SIGNER_JSON = '<REDACTED>';

/** Symmetric HMAC-SHA256 holder signer; the key is a private copy. */
export class MacHolderSigner implements HolderSigner {
  readonly kind: HolderKind = 2;
  readonly synchronous = true;
  readonly #key: Uint8Array;

  constructor(platform: Platform, key: Uint8Array) {
    if (key.length !== MAC_PROOF_BYTES) {
      throw new RangeError('mac holder key must be 32 bytes');
    }
    this.#key = new Uint8Array(key);
    // Retain the platform binding without storing secret-derived state.
    this.#platform = platform;
  }

  #platform: Platform;

  /** 32-byte HMAC-SHA256 tag over `transcript`. */
  prove(transcript: Uint8Array): Uint8Array {
    const tag = this.#platform.hmacSha256(this.#key, transcript);
    if (tag.length !== MAC_PROOF_BYTES) {
      throw new Error('platform hmacSha256 must return 32 bytes');
    }
    return tag;
  }

  destroy(): void {
    this.#key.fill(0);
  }

  toString(): string {
    return SIGNER_DEBUG;
  }

  toJSON(): string {
    return SIGNER_JSON;
  }
}

/** Ed25519 holder signer wrapping a key handle. */
export class Ed25519HolderSigner implements HolderSigner {
  readonly kind: HolderKind = 1;
  readonly synchronous: boolean;
  readonly #key: Ed25519KeyHandle;

  constructor(key: Ed25519KeyHandle) {
    this.#key = key;
    this.synchronous = key.synchronous ?? false;
  }

  /** 64-byte Ed25519 signature over `transcript`. */
  prove(transcript: Uint8Array): Uint8Array | Promise<Uint8Array> {
    const validate = (sig: Uint8Array): Uint8Array => {
      if (sig.length !== ED25519_PROOF_BYTES) {
        throw new Error('ed25519 signer must return a 64-byte signature');
      }
      return sig;
    };
    const result = this.#key.sign(transcript);
    if (result instanceof Promise) return result.then(validate);
    return validate(result);
  }

  /** Destroys the session key handle; a login key is never wrapped here. */
  destroy(): void {
    this.#key.destroy?.();
  }

  toString(): string {
    return SIGNER_DEBUG;
  }

  toJSON(): string {
    return SIGNER_JSON;
  }
}

/** Build a MAC holder signer. */
export function createMacHolderSigner(platform: Platform, key: Uint8Array): HolderSigner {
  return new MacHolderSigner(platform, key);
}

/** Build an Ed25519 holder signer. */
export function createEd25519HolderSigner(key: Ed25519KeyHandle): HolderSigner {
  return new Ed25519HolderSigner(key);
}

// ── verification ─────────────────────────────────────────────────────────────

/**
 * Verify a holder proof over `transcript`: strict Ed25519 for kind 1, or a
 * constant-time MAC comparison for kind 2. Kind mismatches return false.
 */
export function verifyHolderProof(
  platform: Platform,
  kind: HolderKind,
  key: Uint8Array,
  transcript: Uint8Array,
  proof: HolderProof,
): boolean {
  if (proof.kind !== kind) return false;
  if (kind === 1) {
    return ed25519VerifyStrict(proof.bytes, transcript, key);
  }
  const expected = platform.hmacSha256(key, transcript);
  return platform.timingSafeEqual(expected, proof.bytes);
}
