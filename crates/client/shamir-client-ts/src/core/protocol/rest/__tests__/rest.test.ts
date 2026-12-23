/**
 * REST transport tests: shared-Rust vector parity
 * (`crates/net/shamir-connect/test-vectors/rest_request_proof_v1.json`)
 * plus `RestClient` contract behavior against an injected fake `fetch`.
 */

import { describe, expect, it } from 'vitest';
import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  REST_REQUEST_PATH,
  REST_CONTENT_TYPE,
  REST_AUTH_SCHEME,
  encodeRestNonce,
  parseRestNonce,
  encodeAuthorizationHeader,
  parseRestRequestIdHeader,
  encodeRestRequestIdHeader,
  isCanonicalAuthority,
  restAudienceForAuthority,
  buildRestRequestProofTranscript,
  buildRestRequestHeaders,
} from '../proof.js';
import { RestClient, restStatusName } from '../client.js';
import type { RestFetch, RestFetchResponse } from '../client.js';
import { SessionHandle } from '../../../../session-wire/proof.js';
import {
  decodeHolderProof,
  verifyHolderProof,
  MacHolderSigner,
  Ed25519Keypair,
  Ed25519HolderSigner,
} from '../../../../session-wire/credential.js';
import type { HolderProof, HolderSigner } from '../../../../session-wire/credential.js';
import { RestConfigError } from '../../../support/errors.js';
import type { Platform } from '../../../support/platform.js';

// ── a real crypto platform (node:crypto) ─────────────────────────────────────

const NODE_PLATFORM: Platform = {
  hmacSha256: (key: Uint8Array, data: Uint8Array) => createHmac('sha256', key).update(data).digest(),
  sha256: (data: Uint8Array) => createHash('sha256').update(data).digest(),
  randomBytes: (n: number) => new Uint8Array(randomBytes(n)),
  timingSafeEqual: (a: Uint8Array, b: Uint8Array) => timingSafeEqual(a, b),
  // Unused by the REST layer; stubs satisfy the Platform shape.
  argon2id: async () => new Uint8Array(32),
  openSocket: async () => {
    throw new Error('not used in REST tests');
  },
} as unknown as Platform;

// ── shared vector file (READ-ONLY; located by walking up to `crates/`) ───────

function findVectorPath(): string {
  const segments = ['net', 'shamir-connect', 'test-vectors', 'rest_request_proof_v1.json'];
  let dir = dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 14; i++) {
    dir = dirname(dir);
    if (dir.endsWith('crates')) {
      return resolve(dir, ...segments);
    }
  }
  throw new Error('could not locate crates/ root from test file');
}

interface VectorCase {
  name: string;
  input: {
    handle_hex: string;
    generation: number;
    generation_nonce_hex: string;
    request_nonce_hex: string;
    audience: string;
    authority: string;
    method: string;
    path: string;
    content_type: string;
    request_id: number;
    body_hex: string;
  };
  expected: {
    handle_wire: string;
    handle_digest_hex: string;
    request_nonce_wire: string;
    authorization_header: string;
    body_sha256_hex: string;
    transcript_hex: string;
  };
}

const VECTOR: { format: string; cases: VectorCase[] } = JSON.parse(
  readFileSync(findVectorPath(), 'utf8'),
);

function hexToBytes(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16)!;
  return out;
}
function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

// ── vector parity ─────────────────────────────────────────────────────────────

describe('rest_request_proof_v1 vector parity', () => {
  it('has at least one case', () => {
    expect(VECTOR.format).toBe('SHAMIR-SESSION-REST-REQUEST-v1');
    expect(VECTOR.cases.length).toBeGreaterThan(0);
  });

  for (const vc of VECTOR.cases) {
    it(`case ${vc.name}`, async () => {
      const input = vc.input;
      const expected = vc.expected;
      const handle = SessionHandle.fromBytes(hexToBytes(input.handle_hex));

      expect(handle.toWireString()).toBe(expected.handle_wire);
      expect(bytesToHex(handle.digest(NODE_PLATFORM))).toBe(expected.handle_digest_hex);

      const nonceBytes = hexToBytes(input.request_nonce_hex);
      expect(encodeRestNonce(nonceBytes)).toBe(expected.request_nonce_wire);
      expect(bytesToHex(parseRestNonce(expected.request_nonce_wire))).toBe(
        input.request_nonce_hex,
      );
      expect(Array.from(parseRestNonce(expected.request_nonce_wire))).toEqual(
        Array.from(nonceBytes),
      );

      expect(encodeAuthorizationHeader(handle)).toBe(expected.authorization_header);
      expect(encodeAuthorizationHeader(handle)).toBe(
        `${REST_AUTH_SCHEME} ${expected.handle_wire}`,
      );

      const body = hexToBytes(input.body_hex);
      expect(bytesToHex(NODE_PLATFORM.sha256(body))).toBe(expected.body_sha256_hex);

      const transcript = buildRestRequestProofTranscript(NODE_PLATFORM, {
        handle,
        generation: BigInt(input.generation),
        generationNonce: hexToBytes(input.generation_nonce_hex),
        requestNonce: nonceBytes,
        audience: input.audience,
        authority: input.authority,
        method: input.method,
        path: input.path,
        contentType: input.content_type,
        requestId: input.request_id,
        bodySha256: NODE_PLATFORM.sha256(body),
      });
      expect(bytesToHex(transcript)).toBe(expected.transcript_hex);

      // The header-building path must produce the identical transcript and
      // a verifiable proof over it.
      const key = hexToBytes('aa'.repeat(32));
      const material = {
        handle,
        generation: BigInt(input.generation),
        generationNonce: hexToBytes(input.generation_nonce_hex),
        audience: input.audience,
        authority: input.authority,
        holder: new MacHolderSigner(NODE_PLATFORM, key),
      };
      const signed = await buildRestRequestHeaders(NODE_PLATFORM, material, {
        method: input.method,
        path: input.path,
        contentType: input.content_type,
        requestId: input.request_id,
        requestNonce: nonceBytes,
        body,
      });
      expect(bytesToHex(signed.transcript)).toBe(expected.transcript_hex);
      expect(signed.headers['Authorization']).toBe(expected.authorization_header);
      expect(signed.headers['X-Shamir-Rest-Nonce']).toBe(expected.request_nonce_wire);
      const proofBytes = decodeBase64Url(signed.headers['X-Shamir-Proof']!);
      const proof = decodeHolderProof(proofBytes);
      expect(verifyHolderProof(NODE_PLATFORM, 2, key, transcript, proof)).toBe(true);
    });
  }
});

// ── authority / audience rules ────────────────────────────────────────────────

describe('authority and audience rules', () => {
  it('accepts canonical authorities', () => {
    expect(isCanonicalAuthority('api.example:8443')).toBe(true);
    expect(isCanonicalAuthority('localhost:8080')).toBe(true);
    expect(isCanonicalAuthority('[::1]:8443')).toBe(true);
    expect(isCanonicalAuthority('[2001:db8:0::1]:443')).toBe(true);
    expect(restAudienceForAuthority('[::1]:8443')).toBe('rest:[::1]:8443');
  });

  it('rejects non-canonical authorities', () => {
    for (const bad of [
      '',
      'API.example:8443',
      'api.example.com/', // slash
      'api.example.com ', // space
      'user@api.example:8443', // userinfo (@)
      'api.example%2F:8443', // uppercase percent-escape
      'api example:80',
      'api.example:8443/path',
    ]) {
      expect(isCanonicalAuthority(bad)).toBe(false);
      expect(restAudienceForAuthority(bad)).toBeUndefined();
    }
  });
});

// ── nonce parsing rules ───────────────────────────────────────────────────────

describe('REST nonce parsing', () => {
  const valid = encodeRestNonce(new Uint8Array(32).fill(7));

  it('accepts canonical unpadded base64url 32-byte nonces', () => {
    expect(parseRestNonce(valid)).toEqual(new Uint8Array(32).fill(7));
  });

  it('rejects padding and bad characters', () => {
    expect(() => parseRestNonce(valid + '=')).toThrow(RestConfigError);
    expect(() => parseRestNonce(valid.slice(0, -1) + '+')).toThrow(RestConfigError);
    expect(() => parseRestNonce(valid.slice(0, -1) + '/')).toThrow(RestConfigError);
    expect(() => parseRestNonce('')).toThrow(RestConfigError);
  });

  it('rejects wrong lengths (31/33 encoded bytes)', () => {
    expect(() => parseRestNonce(valid.slice(0, 42))).toThrow(RestConfigError);
    expect(() => parseRestNonce(valid + 'A')).toThrow(RestConfigError);
  });

  it('rejects inputs whose canonical re-encoding differs', () => {
    const canonical = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'; // 43 x 'A' = 32 zero bytes
    expect(parseRestNonce(canonical)).toEqual(new Uint8Array(32));
    // A stray non-alphabet character is skipped by lenient base64 decoding,
    // so this decodes to the same 32 zero bytes but re-encodes differently —
    // the canonicalization check must reject it.
    const withJunk = 'A'.repeat(21) + '!' + 'A'.repeat(21);
    expect(() => parseRestNonce(withJunk)).toThrow(RestConfigError);
  });
});

// ── request id headers ────────────────────────────────────────────────────────

describe('REST request id headers', () => {
  it('parses canonical decimals up to u32 max', () => {
    expect(parseRestRequestIdHeader('1')).toBe(1);
    expect(parseRestRequestIdHeader('4294967295')).toBe(4294967295);
    expect(encodeRestRequestIdHeader(4294967295)).toBe('4294967295');
  });

  it('rejects leading zeros, non-digits, empty, out of range', () => {
    expect(() => parseRestRequestIdHeader('')).toThrow(RestConfigError);
    expect(() => parseRestRequestIdHeader('0')).not.toThrow();
    expect(() => parseRestRequestIdHeader('01')).toThrow(RestConfigError);
    expect(() => parseRestRequestIdHeader('007')).toThrow(RestConfigError);
    expect(() => parseRestRequestIdHeader('12a')).toThrow(RestConfigError);
    expect(() => parseRestRequestIdHeader('-1')).toThrow(RestConfigError);
    expect(() => parseRestRequestIdHeader('4294967296')).toThrow(RestConfigError);
    expect(() => parseRestRequestIdHeader('12345678901')).toThrow(RestConfigError);
    expect(() => encodeRestRequestIdHeader(-1)).toThrow(RestConfigError);
    expect(() => encodeRestRequestIdHeader(1.5)).toThrow(RestConfigError);
    expect(() => encodeRestRequestIdHeader(4294967296)).toThrow(RestConfigError);
  });
});

// ── RestClient contract ───────────────────────────────────────────────────────

const AUTHORITY = 'api.example:8443';
const AUDIENCE = `rest:${AUTHORITY}`;
const MAC_KEY = new Uint8Array(32).fill(0xab);
const GEN_NONCE = new Uint8Array(32).fill(0x33);

function makeHandle(seed = 0x12): SessionHandle {
  return SessionHandle.fromBytes(new Uint8Array(32).fill(seed));
}

interface RestMaterial {
  handle: SessionHandle;
  generation: bigint;
  generationNonce: Uint8Array;
  audience: string;
  authority: string;
  holder: HolderSigner;
}

function macSession(handle = makeHandle()): {
  handle: SessionHandle;
  material: RestMaterial;
  key: Uint8Array;
} {
  const key = new Uint8Array(MAC_KEY);
  return {
    handle,
    key,
    material: {
      handle,
      generation: 1n,
      generationNonce: new Uint8Array(GEN_NONCE),
      audience: AUDIENCE,
      authority: AUTHORITY,
      holder: new MacHolderSigner(NODE_PLATFORM, key),
    },
  };
}

function ed25519Session(handle = makeHandle()): {
  material: RestMaterial;
  publicKey: Uint8Array;
} {
  const keypair = Ed25519Keypair.fromSeed(new Uint8Array(32).fill(9));
  return {
    publicKey: keypair.publicKey,
    material: {
      handle,
      generation: 1n,
      generationNonce: new Uint8Array(GEN_NONCE),
      audience: AUDIENCE,
      authority: AUTHORITY,
      holder: new Ed25519HolderSigner(keypair),
    },
  };
}

function okResponse(bytes: Uint8Array): RestFetchResponse {
  return {
    status: 200,
    ok: true,
    arrayBuffer: async () => bytes.slice().buffer,
  };
}

function statusResponse(status: number): RestFetchResponse {
  return {
    status,
    ok: status >= 200 && status < 300,
    arrayBuffer: async () => new ArrayBuffer(4),
  };
}

function decodeBase64Url(s: string): Uint8Array {
  const b64 = s.replace(/-/g, '+').replace(/_/g, '/');
  const padded = b64 + '='.repeat((4 - (b64.length % 4)) % 4);
  return new Uint8Array(Buffer.from(padded, 'base64'));
}

interface CapturedRequest {
  url: string;
  init: Parameters<RestFetch>[1];
  body: Uint8Array | undefined;
}

function captureFetch(responder: (req: CapturedRequest) => Promise<RestFetchResponse>) {
  const calls: CapturedRequest[] = [];
  const fetchImpl: RestFetch = async (url, init) => {
    const call: CapturedRequest = { url, init, body: init.body };
    calls.push(call);
    return responder(call);
  };
  return { calls, fetchImpl };
}

const NONCE_A = encodeRestNonce(new Uint8Array(32).fill(0x44));
const NONCE_B = encodeRestNonce(new Uint8Array(32).fill(0x45));

describe('RestClient constructor validation', () => {
  it('rejects non-canonical authority and audience mismatch', () => {
    const s = macSession();
    expect(
      () =>
        new RestClient({
          platform: NODE_PLATFORM,
          session: { ...s.material, authority: 'API.example:8443', audience: 'rest:API.example:8443' },
          fetch: async () => statusResponse(200),
        }),
    ).toThrow(RestConfigError);
    expect(
      () =>
        new RestClient({
          platform: NODE_PLATFORM,
          session: { ...s.material, audience: 'rest:other:1' },
          fetch: async () => statusResponse(200),
        }),
    ).toThrow(RestConfigError);
    expect(
      () =>
        new RestClient({
          platform: NODE_PLATFORM,
          session: { ...s.material, audience: AUTHORITY }, // missing rest: prefix
          fetch: async () => statusResponse(200),
        }),
    ).toThrow(RestConfigError);
  });

  it('rejects invalid generation nonce length and bad timeout', () => {
    const s = macSession();
    expect(
      () =>
        new RestClient({
          platform: NODE_PLATFORM,
          session: { ...s.material, generationNonce: new Uint8Array(31) },
          fetch: async () => statusResponse(200),
        }),
    ).toThrow(RestConfigError);
    expect(
      () =>
        new RestClient({
          platform: NODE_PLATFORM,
          session: s.material,
          requestTimeoutMs: -5,
        }),
    ).toThrow(RestConfigError);
  });
});

describe('RestClient.request wire contract', () => {
  it('sends exact URL, method, fixed init fields and byte-identical body; proof verifies over transmitted bytes', async () => {
    const s = macSession();
    const reply = new Uint8Array([0xde, 0xad, 0xbe, 0xef]);
    const { calls, fetchImpl } = captureFetch(async () => okResponse(reply));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });

    const body = new Uint8Array([0x94, 0x01, 0x02, 0x03, 0x04, 0xff, 0xfe, 0x00]);
    const returned = await client.request(body, { requestNonce: NONCE_A });

    expect(returned).toBeInstanceOf(Uint8Array);
    expect(Array.from(returned)).toEqual(Array.from(reply));

    expect(calls).toHaveLength(1);
    const call = calls[0]!;
    expect(call.url).toBe(`https://${AUTHORITY}${REST_REQUEST_PATH}`);
    expect(call.init.method).toBe('POST');
    expect(call.init.redirect).toBe('error');
    expect(call.init.credentials).toBe('omit');
    expect(call.init.cache).toBe('no-store');
    expect(call.init.headers!['Content-Type']).toBe(REST_CONTENT_TYPE);
    expect(call.init.headers!['Authorization']).toBe(
      `ShamirSession ${s.handle.toWireString()}`,
    );
    expect(call.init.headers!['X-Shamir-Rest-Nonce']).toBe(NONCE_A);
    expect(call.init.headers!['X-Shamir-Request-Id']).toBe('1');
    // Exact body bytes transmitted == bytes hashed into the transcript.
    expect(call.body).toBeInstanceOf(Uint8Array);
    expect(Array.from(call.body!)).toEqual(Array.from(body));
    const proofBytes = decodeBase64Url(call.init.headers!['X-Shamir-Proof']!);
    expect(proofBytes[0]).toBe(2); // MAC kind
    const proof: HolderProof = { kind: 2, bytes: proofBytes.slice(1) };
    const transcript = buildRestRequestProofTranscript(NODE_PLATFORM, {
      handle: s.handle,
      generation: 1n,
      generationNonce: GEN_NONCE,
      requestNonce: parseRestNonce(NONCE_A),
      audience: AUDIENCE,
      authority: AUTHORITY,
      method: 'POST',
      path: REST_REQUEST_PATH,
      contentType: REST_CONTENT_TYPE,
      requestId: 1,
      bodySha256: NODE_PLATFORM.sha256(body),
    });
    expect(verifyHolderProof(NODE_PLATFORM, 2, s.key, transcript, proof)).toBe(true);
    // No secrets in headers beyond the design's explicit fields.
    expect(call.init.headers!['X-Shamir-Proof']).not.toContain(s.handle.toWireString());
  });

  it('works with an empty body and a body of high bytes, Ed25519 holder', async () => {
    const s = ed25519Session();
    for (const body of [new Uint8Array(0), new Uint8Array([0xff, 0x80, 0x7f])]) {
      const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(1)));
      const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
      const nonce = encodeRestNonce(NODE_PLATFORM.randomBytes(32));
      await client.request(body, { requestNonce: nonce });
      const proofBytes = decodeBase64Url(calls[0]!.init.headers!['X-Shamir-Proof']!);
      expect(proofBytes[0]).toBe(1);
      const transcript = buildRestRequestProofTranscript(NODE_PLATFORM, {
        handle: s.material.handle,
        generation: 1n,
        generationNonce: GEN_NONCE,
        requestNonce: parseRestNonce(nonce),
        audience: AUDIENCE,
        authority: AUTHORITY,
        method: 'POST',
        path: REST_REQUEST_PATH,
        contentType: REST_CONTENT_TYPE,
        requestId: 1,
        bodySha256: NODE_PLATFORM.sha256(body),
      });
      expect(
        verifyHolderProof(NODE_PLATFORM, 1, s.publicKey, transcript, {
          kind: 1,
          bytes: proofBytes.slice(1),
        }),
      ).toBe(true);
    }
  });

  it('rejects invalid nonces before fetch', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await expect(client.request(new Uint8Array(1), { requestNonce: 'not=a-nonce!' })).rejects.toThrow(
      RestConfigError,
    );
    await expect(
      client.request(new Uint8Array(1), { requestNonce: new Uint8Array(31) }),
    ).rejects.toThrow(RestConfigError);
    await expect(
      client.request(new Uint8Array(1), { requestNonce: NONCE_A + '=' }),
    ).rejects.toThrow(RestConfigError);
    expect(calls).toHaveLength(0);
  });
});

describe('request ids', () => {
  it('defaults increment from 1 across requests', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await client.request(new Uint8Array(0), { requestNonce: NONCE_A });
    await client.request(new Uint8Array(0), { requestNonce: NONCE_B });
    expect(calls[0]!.init.headers!['X-Shamir-Request-Id']).toBe('1');
    expect(calls[1]!.init.headers!['X-Shamir-Request-Id']).toBe('2');
  });

  it('accepts an explicit u32 and formats it canonically', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await client.request(new Uint8Array(0), { requestNonce: NONCE_A, requestId: 4294967295 });
    expect(calls[0]!.init.headers!['X-Shamir-Request-Id']).toBe('4294967295');
  });

  it('rejects invalid explicit request ids without calling fetch', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    const freshNonce = () => encodeRestNonce(NODE_PLATFORM.randomBytes(32));
    await expect(
      client.request(new Uint8Array(0), { requestNonce: freshNonce(), requestId: 4294967296 }),
    ).rejects.toThrow(RestConfigError);
    await expect(
      client.request(new Uint8Array(0), { requestNonce: freshNonce(), requestId: 1.5 }),
    ).rejects.toThrow(RestConfigError);
    await expect(
      client.request(new Uint8Array(0), { requestNonce: freshNonce(), requestId: -1 }),
    ).rejects.toThrow(RestConfigError);
    expect(calls).toHaveLength(0);
  });
});

describe('one-use nonces', () => {
  it('rejects reuse (string or bytes) before a second fetch', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await client.request(new Uint8Array(0), { requestNonce: NONCE_A });
    await expect(client.request(new Uint8Array(0), { requestNonce: NONCE_A })).rejects.toThrow(
      /nonce was already used/i,
    );
    await expect(
      client.request(new Uint8Array(0), { requestNonce: parseRestNonce(NONCE_A) }),
    ).rejects.toMatchObject({ code: 'rest_nonce_reused', retryable: false });
    expect(calls).toHaveLength(1);
  });

  it('concurrent calls with the same nonce: one fetch, one RestNonceReuseError', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    const results = await Promise.allSettled([
      client.request(new Uint8Array(0), { requestNonce: NONCE_A }),
      client.request(new Uint8Array(0), { requestNonce: NONCE_A }),
    ]);
    const fulfilled = results.filter((r) => r.status === 'fulfilled');
    const rejected = results.filter((r) => r.status === 'rejected');
    expect(fulfilled).toHaveLength(1);
    expect(rejected).toHaveLength(1);
    expect((rejected[0] as PromiseRejectedResult).reason.code).toBe('rest_nonce_reused');
    expect(calls).toHaveLength(1);
  });

  it('different nonces both succeed', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(2)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await client.request(new Uint8Array(0), { requestNonce: NONCE_A });
    await client.request(new Uint8Array(0), { requestNonce: NONCE_B });
    expect(calls).toHaveLength(2);
  });
});

describe('lost write reply is an unknown outcome with no retry', () => {
  const BODY = new Uint8Array([1, 2, 3]);

  it('fetch rejection → RestUnknownOutcomeError, fetch called exactly once, nonce burned', async () => {
    const s = macSession();
    let n = 0;
    const fetchImpl: RestFetch = async () => {
      n++;
      throw new Error('network reset');
    };
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    const err = await client.request(BODY, { requestNonce: NONCE_A }).then(
      () => {
        throw new Error('expected rejection');
      },
      (e: Error) => e,
    );
    expect(err.name).toBe('RestUnknownOutcomeError');
    expect((err as { unknownOutcome?: boolean }).unknownOutcome).toBe(true);
    expect((err as { retryable?: boolean }).retryable).toBe(false);
    expect(n).toBe(1);
    // Same nonce now refused before fetch; fresh nonce would retry only if the
    // caller chooses — the client never retried on its own (n stayed 1).
    await expect(client.request(BODY, { requestNonce: NONCE_A })).rejects.toMatchObject({
      code: 'rest_nonce_reused',
    });
    expect(n).toBe(1);
    // Error message leaks no secrets.
    expect(err.message).not.toContain(s.handle.toWireString());
    expect(err.message).not.toContain(NONCE_A);
    expect(err.message).not.toContain('aabbcc');
  });

  it('200 status but body read failure → RestUnknownOutcomeError, fetch once, nonce burned', async () => {
    const s = macSession();
    let n = 0;
    const fetchImpl: RestFetch = async () => {
      n++;
      return {
        status: 200,
        ok: true,
        arrayBuffer: async () => {
          throw new Error('stream truncated');
        },
      };
    };
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await expect(client.request(BODY, { requestNonce: NONCE_A })).rejects.toMatchObject({
      name: 'RestUnknownOutcomeError',
      unknownOutcome: true,
      retryable: false,
    });
    expect(n).toBe(1);
    await expect(client.request(BODY, { requestNonce: NONCE_A })).rejects.toMatchObject({
      code: 'rest_nonce_reused',
    });
    expect(n).toBe(1);
  });
});

describe('non-200 responses map to RestHttpError', () => {
  const statuses: Array<[number, string, boolean]> = [
    [400, 'bad_request', false],
    [401, 'unauthorized', false],
    [403, 'forbidden', false],
    [404, 'not_found', false],
    [405, 'method_not_allowed', false],
    [408, 'timeout', false],
    [411, 'length_required', false],
    [413, 'payload_too_large', false],
    [415, 'unsupported_media_type', false],
    [431, 'headers_too_large', false],
    [500, 'internal_error', false],
    [503, 'unavailable', false],
    [418, 'http_error', false],
  ];

  for (const [status, code, retryable] of statuses) {
    it(`status ${status} → ${code}`, async () => {
      const s = macSession();
      const { calls, fetchImpl } = captureFetch(async () => statusResponse(status));
      const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
      const nonce = encodeRestNonce(NODE_PLATFORM.randomBytes(32));
      const err = await client.request(new Uint8Array([1]), { requestNonce: nonce }).then(
        () => {
          throw new Error('expected rejection');
        },
        (e: Error) => e,
      );
      expect(err.name).toBe('RestHttpError');
      expect((err as unknown as { status: number }).status).toBe(status);
      expect((err as unknown as { code: string }).code).toBe(restStatusName(status));
      expect((err as unknown as { retryable: boolean }).retryable).toBe(retryable);
      expect(err.message).toContain(String(status));
      expect(err.message).toContain(code);
      // No secrets in the message.
      expect(err.message).not.toContain(s.handle.toWireString());
      expect(err.message).not.toContain(nonce);
      // The response body is not surfaced on non-200 (error carries no bytes).
      expect((err as unknown as { bytes?: unknown }).bytes).toBeUndefined();
      expect(calls).toHaveLength(1);
    });
  }
});

describe('ping', () => {
  it('GET ping with fixed init, no proof headers, 200 resolves', async () => {
    const s = macSession();
    const { calls, fetchImpl } = captureFetch(async () => okResponse(new Uint8Array(0)));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await client.ping();
    expect(calls).toHaveLength(1);
    const call = calls[0]!;
    expect(call.url).toBe(`https://${AUTHORITY}/shamir/v1/ping`);
    expect(call.init.method).toBe('GET');
    expect(call.init.redirect).toBe('error');
    expect(call.init.credentials).toBe('omit');
    expect(call.init.cache).toBe('no-store');
    const headers = call.init.headers ?? {};
    expect(headers['X-Shamir-Proof']).toBeUndefined();
    expect(headers['X-Shamir-Rest-Nonce']).toBeUndefined();
    expect(headers['Authorization']).toBeUndefined();
  });

  it('non-200 → RestHttpError with restStatusName', async () => {
    const s = macSession();
    const { fetchImpl } = captureFetch(async () => statusResponse(503));
    const client = new RestClient({ platform: NODE_PLATFORM, session: s.material, fetch: fetchImpl });
    await expect(client.ping()).rejects.toMatchObject({
      name: 'RestHttpError',
      status: 503,
      code: 'unavailable',
      retryable: true,
    });
  });

  it('fetch rejection → RestHttpError(0, network_error)', async () => {
    const s = macSession();
    const client = new RestClient({
      platform: NODE_PLATFORM,
      session: s.material,
      fetch: async () => {
        throw new Error('dns failure');
      },
    });
    await expect(client.ping()).rejects.toMatchObject({
      name: 'RestHttpError',
      status: 0,
      code: 'network_error',
    });
  });
});

describe('request timeout is an unknown outcome', () => {
  it('never-resolving fetch that honors abort → RestUnknownOutcomeError, fetch once', async () => {
    const s = macSession();
    let n = 0;
    const fetchImpl: RestFetch = (_url, init) =>
      new Promise<RestFetchResponse>((_resolve, reject) => {
        n++;
        init.signal?.addEventListener('abort', () => reject(new Error('aborted')));
        // Never resolves otherwise.
      });
    const client = new RestClient({
      platform: NODE_PLATFORM,
      session: s.material,
      fetch: fetchImpl,
      requestTimeoutMs: 25,
    });
    await expect(
      client.request(new Uint8Array([1]), { requestNonce: NONCE_A }),
    ).rejects.toMatchObject({ name: 'RestUnknownOutcomeError', unknownOutcome: true });
    expect(n).toBe(1);
    // The timer was cleared (test process must exit cleanly; vitest would
    // hang on a leaked 25ms timer only if it kept the loop alive — it does
    // not, so nothing more to assert here beyond n === 1 and no retry).
    await expect(
      client.request(new Uint8Array([1]), { requestNonce: NONCE_A }),
    ).rejects.toMatchObject({ code: 'rest_nonce_reused' });
    expect(n).toBe(1);
  });
});
