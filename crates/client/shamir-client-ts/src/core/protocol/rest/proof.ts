/**
 * REST request proof: canonical header encodings, audience rules, and the
 * `SESSION_REST_REQUEST_V1` proof transcript.
 *
 * TS mirror of `crates/net/shamir-connect/src/server/state/rest_nonce/`
 * (`layout.rs`, `audience.rs`, `transcript.rs`, `nonce.rs`) per
 * `docs/guide-docs/client-server-protocol-spec/TRANSPORT_HTTP.md` §§6, 8, 9.
 *
 * Error messages never contain handle bytes, nonces, or proof bytes.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import {
  Transcript,
  utf8,
  SESSION_REST_REQUEST_V1,
} from '../../../session-wire/transcript.js';
import {
  SessionHandle,
  base64UrlEncode,
  base64UrlDecode,
} from '../../../session-wire/proof.js';
import {
  encodeHolderProof,
  type HolderProof,
  type HolderSigner,
} from '../../../session-wire/credential.js';
import type { Platform } from '../../support/platform.js';
import { RestConfigError } from '../../support/errors.js';

// ── constants (layout.rs / audience.rs / TRANSPORT_HTTP.md §6) ──────────────

/** REST request proof version byte. */
export const REST_REQUEST_PROOF_VERSION = 1;
/** REST nonce length in bytes. */
export const REST_NONCE_BYTES = 32;
/** Fixed ping route. */
export const REST_PING_PATH = '/shamir/v1/ping';
/** Fixed request route. */
export const REST_REQUEST_PATH = '/shamir/v1/request';
/** The only accepted request body content type. */
export const REST_CONTENT_TYPE = 'application/msgpack';
/** Authorization scheme for the session handle. */
export const REST_AUTH_SCHEME = 'ShamirSession';
/** Authorization header name. */
export const REST_HEADER_AUTHORIZATION = 'authorization';
/** One-use nonce header name. */
export const REST_HEADER_NONCE = 'x-shamir-rest-nonce';
/** Holder proof header name. */
export const REST_HEADER_PROOF = 'x-shamir-proof';
/** Request id header name. */
export const REST_HEADER_REQUEST_ID = 'x-shamir-request-id';
/** REST audience prefix: audience is `rest:<authority>`. */
export const REST_AUDIENCE_PREFIX = 'rest:';

const U32_MAX = 0xffff_ffff;
const U64_MAX = 0xffff_ffff_ffff_ffffn;

// ── authority / audience (audience.rs) ──────────────────────────────────────

/**
 * `true` for a canonical authority: non-empty, only ASCII lowercase letters,
 * digits, and `: . - [ ]` (admits IPv6 literals like `[::1]:443`).
 */
export function isCanonicalAuthority(authority: string): boolean {
  if (authority.length === 0) return false;
  for (let i = 0; i < authority.length; i++) {
    const c = authority.charCodeAt(i);
    const ok =
      (c >= 0x61 && c <= 0x7a) || // a-z
      (c >= 0x30 && c <= 0x39) || // 0-9
      c === 0x3a || c === 0x2e || c === 0x2d || c === 0x5b || c === 0x5d;
    if (!ok) return false;
  }
  return true;
}

/** `rest:<authority>` for a canonical authority, else `undefined`. */
export function restAudienceForAuthority(authority: string): string | undefined {
  return isCanonicalAuthority(authority) ? REST_AUDIENCE_PREFIX + authority : undefined;
}

/** `true` if `audience` is `rest:` followed by a canonical authority. */
export function isRestAudience(audience: string): boolean {
  if (!audience.startsWith(REST_AUDIENCE_PREFIX)) return false;
  return isCanonicalAuthority(audience.slice(REST_AUDIENCE_PREFIX.length));
}

// ── nonce (layout.rs / nonce.rs) ────────────────────────────────────────────

/**
 * Strictly parse an unpadded-base64url 32-byte REST nonce. Rejects padding,
 * other alphabets, wrong length, and non-canonical trailing bits. Input is
 * never echoed in errors.
 */
export function parseRestNonce(input: string): Uint8Array {
  if (input.length === 0) throw new RestConfigError('invalid REST request nonce');
  let nonce: Uint8Array;
  try {
    nonce = base64UrlDecode(input);
  } catch {
    throw new RestConfigError('invalid REST request nonce');
  }
  if (nonce.length !== REST_NONCE_BYTES) {
    throw new RestConfigError('invalid REST request nonce');
  }
  if (base64UrlEncode(nonce) !== input) {
    throw new RestConfigError('invalid REST request nonce');
  }
  return nonce;
}

/** Unpadded-base64url encode a 32-byte REST nonce. */
export function encodeRestNonce(nonce: Uint8Array): string {
  if (nonce.length !== REST_NONCE_BYTES) {
    throw new RestConfigError('REST nonce must be 32 bytes');
  }
  return base64UrlEncode(nonce);
}

// ── headers (TRANSPORT_HTTP.md §6) ──────────────────────────────────────────

/** Canonical `ShamirSession <handle-wire>` Authorization header value. */
export function encodeAuthorizationHeader(handle: SessionHandle): string {
  return `${REST_AUTH_SCHEME} ${handle.toWireString()}`;
}

/** Unpadded-base64url of `kind || proof` for the `X-Shamir-Proof` header. */
export function encodeRestProofHeader(proof: HolderProof): string {
  return base64UrlEncode(encodeHolderProof(proof));
}

/** Strict canonical decimal request id (no leading zeros, fits u32). */
export function parseRestRequestIdHeader(input: string): number {
  if (input.length === 0 || input.length > 10) {
    throw new RestConfigError('invalid REST request id');
  }
  if (input.length > 1 && input.charCodeAt(0) === 0x30) {
    throw new RestConfigError('invalid REST request id');
  }
  let value = 0;
  for (let i = 0; i < input.length; i++) {
    const c = input.charCodeAt(i);
    if (c < 0x30 || c > 0x39) throw new RestConfigError('invalid REST request id');
    value = value * 10 + (c - 0x30);
    if (value > U32_MAX) throw new RestConfigError('invalid REST request id');
  }
  return value;
}

/** Canonical decimal encoding of a u32 request id. */
export function encodeRestRequestIdHeader(id: number): string {
  if (!Number.isInteger(id) || id < 0 || id > U32_MAX) {
    throw new RestConfigError('REST request id out of u32 range');
  }
  return String(id);
}

// ── proof transcript (transcript.rs / TRANSPORT_HTTP.md §9) ─────────────────

/** Fields bound by the REST request proof transcript, in wire order. */
export interface RestRequestProofFields {
  readonly handle: SessionHandle;
  readonly generation: bigint;
  readonly generationNonce: Uint8Array;
  readonly requestNonce: Uint8Array;
  readonly audience: string;
  readonly authority: string;
  readonly method: string;
  readonly path: string;
  readonly contentType: string;
  readonly requestId: number;
  readonly bodySha256: Uint8Array;
}

function require32(bytes: Uint8Array, field: string): void {
  if (bytes.length !== 32) throw new RestConfigError(`${field} must be 32 bytes`);
}

/**
 * Build the `SESSION_REST_REQUEST_V1` transcript:
 * `u8(version), bytes(handle_digest), u64(generation), bytes(generation_nonce),
 * bytes(request_nonce), bytes(audience), bytes(authority), bytes(method),
 * bytes(path), bytes(content_type), u32(request_id), bytes(body_sha256)`.
 */
export function buildRestRequestProofTranscript(
  platform: Platform,
  fields: RestRequestProofFields,
): Uint8Array {
  require32(fields.generationNonce, 'generation nonce');
  require32(fields.requestNonce, 'request nonce');
  require32(fields.bodySha256, 'body sha256');
  if (fields.generation < 0n || fields.generation > U64_MAX) {
    throw new RestConfigError('generation out of u64 range');
  }
  if (!Number.isInteger(fields.requestId) || fields.requestId < 0 || fields.requestId > U32_MAX) {
    throw new RestConfigError('request id out of u32 range');
  }
  return new Transcript(SESSION_REST_REQUEST_V1)
    .u8(REST_REQUEST_PROOF_VERSION)
    .bytes(fields.handle.digest(platform))
    .u64(fields.generation)
    .bytes(fields.generationNonce)
    .bytes(fields.requestNonce)
    .bytes(utf8(fields.audience))
    .bytes(utf8(fields.authority))
    .bytes(utf8(fields.method))
    .bytes(utf8(fields.path))
    .bytes(utf8(fields.contentType))
    .u32(fields.requestId)
    .bytes(fields.bodySha256)
    .finish();
}

// ── signed request construction ─────────────────────────────────────────────

/** Live session material bound to one REST authority. */
export interface RestSessionMaterial {
  readonly handle: SessionHandle;
  readonly generation: bigint;
  readonly generationNonce: Uint8Array;
  readonly audience: string;
  readonly authority: string;
  readonly holder: HolderSigner;
}

/** Headers plus the transcript/proof bookkeeping for one signed request. */
export interface RestSignedRequest {
  readonly headers: Record<string, string>;
  readonly transcript: Uint8Array;
  readonly bodySha256: Uint8Array;
  readonly requestNonceWire: string;
  readonly requestId: number;
}

function requireAsciiText(value: string, field: string): void {
  if (value.length === 0) throw new RestConfigError(`${field} must be non-empty`);
  for (let i = 0; i < value.length; i++) {
    if (value.charCodeAt(i) > 0x7f) {
      throw new RestConfigError(`${field} must be ASCII`);
    }
  }
}

/**
 * Validate the session material and request fields, build the transcript,
 * sign it with the holder, and produce the exact header set for
 * `POST <REST_REQUEST_PATH>` (TRANSPORT_HTTP.md §6).
 */
export async function buildRestRequestHeaders(
  platform: Platform,
  material: RestSessionMaterial,
  input: {
    method: string;
    path: string;
    contentType: string;
    requestId: number;
    requestNonce: Uint8Array;
    body: Uint8Array;
  },
): Promise<RestSignedRequest> {
  if (!isCanonicalAuthority(material.authority)) {
    throw new RestConfigError('authority is not canonical');
  }
  if (material.audience !== restAudienceForAuthority(material.authority)) {
    throw new RestConfigError('audience does not match rest:<authority>');
  }
  require32(material.generationNonce, 'generation nonce');
  require32(input.requestNonce, 'request nonce');
  requireAsciiText(input.method, 'method');
  requireAsciiText(input.path, 'path');
  requireAsciiText(input.contentType, 'content type');
  if (material.generation < 0n || material.generation > U64_MAX) {
    throw new RestConfigError('generation out of u64 range');
  }
  if (!Number.isInteger(input.requestId) || input.requestId < 0 || input.requestId > U32_MAX) {
    throw new RestConfigError('request id out of u32 range');
  }

  const bodySha256 = platform.sha256(input.body);
  const transcript = buildRestRequestProofTranscript(platform, {
    handle: material.handle,
    generation: material.generation,
    generationNonce: material.generationNonce,
    requestNonce: input.requestNonce,
    audience: material.audience,
    authority: material.authority,
    method: input.method,
    path: input.path,
    contentType: input.contentType,
    requestId: input.requestId,
    bodySha256,
  });

  const proofValue = await material.holder.prove(transcript);
  const expectedLength = material.holder.kind === 1 ? 64 : 32;
  if (proofValue.length !== expectedLength) {
    throw new RestConfigError('holder proof has wrong length');
  }
  const proof: HolderProof = { kind: material.holder.kind, bytes: proofValue };

  const headers: Record<string, string> = {
    'Content-Type': input.contentType,
    Authorization: encodeAuthorizationHeader(material.handle),
    'X-Shamir-Rest-Nonce': encodeRestNonce(input.requestNonce),
    'X-Shamir-Proof': encodeRestProofHeader(proof),
    'X-Shamir-Request-Id': encodeRestRequestIdHeader(input.requestId),
  };
  return {
    headers,
    transcript,
    bodySha256,
    requestNonceWire: encodeRestNonce(input.requestNonce),
    requestId: input.requestId,
  };
}
