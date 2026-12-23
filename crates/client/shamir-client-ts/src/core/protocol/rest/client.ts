/**
 * REST transport client (`ping` + one-shot signed `request`).
 *
 * Mirrors `POST /shamir/v1/request` per
 * `docs/guide-docs/client-server-protocol-spec/TRANSPORT_HTTP.md`. Only a
 * `200` reply returns reply bytes; network failures after the write are
 * surfaced as `RestUnknownOutcomeError` and NEVER retried under any nonce.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import type { Platform } from '../../support/platform.js';
import {
  RestConfigError,
  RestHttpError,
  RestNonceReuseError,
  RestNotSentError,
  RestUnknownOutcomeError,
} from '../../support/errors.js';
import { DEFAULT_REQUEST_TIMEOUT_MS } from '../../types/connection.js';
import {
  REST_PING_PATH,
  REST_REQUEST_PATH,
  REST_CONTENT_TYPE,
  encodeRestNonce,
  parseRestNonce,
  isCanonicalAuthority,
  restAudienceForAuthority,
  buildRestRequestHeaders,
  type RestSessionMaterial,
} from './proof.js';

const U32_MAX = 0xffff_ffff;

/** Minimal response surface the client needs from an injected `fetch`. */
export type RestFetchResponse = {
  readonly status: number;
  readonly ok?: boolean;
  arrayBuffer(): Promise<ArrayBuffer>;
};

/** `fetch`-compatible transport injected for testability. */
export type RestFetch = (
  url: string,
  init: {
    method: string;
    headers?: Record<string, string>;
    body?: Uint8Array;
    redirect?: 'error';
    credentials?: 'omit';
    cache?: 'no-store';
    signal?: AbortSignal;
  },
) => Promise<RestFetchResponse>;

/** RestClient constructor options. */
export interface RestClientOptions {
  platform: Platform;
  session: RestSessionMaterial;
  /** `fetch`-compatible implementation; defaults to `globalThis.fetch`. */
  fetch?: RestFetch;
  /** Per-request deadline; `0` disables the timeout. Default 35_000. */
  requestTimeoutMs?: number;
  /** Injectable clock (reserved for expiry/telemetry); default `Date.now`. */
  now?: () => bigint;
}

/** Stable status label for REST error classification. */
export function restStatusName(status: number): string {
  switch (status) {
    case 200: return 'ok';
    case 400: return 'bad_request';
    case 401: return 'unauthorized';
    case 403: return 'forbidden';
    case 404: return 'not_found';
    case 405: return 'method_not_allowed';
    case 408: return 'timeout';
    case 411: return 'length_required';
    case 413: return 'payload_too_large';
    case 415: return 'unsupported_media_type';
    case 431: return 'headers_too_large';
    case 500: return 'internal_error';
    case 503: return 'unavailable';
    default: return 'http_error';
  }
}

/**
 * HTTPS REST client for exactly one canonical authority and its
 * `rest:<authority>` audience. Enforces one-use request nonces per instance.
 */
export class RestClient {
  readonly #platform: Platform;
  readonly #session: RestSessionMaterial;
  readonly #fetch: RestFetch | undefined;
  readonly #requestTimeoutMs: number;
  readonly #now: () => bigint;
  readonly #usedNonces = new Set<string>();
  #nextRequestId = 1;

  constructor(options: RestClientOptions) {
    const { session } = options;
    if (!isCanonicalAuthority(session.authority)) {
      throw new RestConfigError('authority is not canonical');
    }
    if (session.audience !== restAudienceForAuthority(session.authority)) {
      throw new RestConfigError('audience does not match rest:<authority>');
    }
    if (session.generation < 0n || session.generation > 0xffff_ffff_ffff_ffffn) {
      throw new RestConfigError('generation out of u64 range');
    }
    if (session.generationNonce.length !== 32) {
      throw new RestConfigError('generation nonce must be 32 bytes');
    }
    const timeout = options.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
    if (!Number.isInteger(timeout) || timeout < 0) {
      throw new RestConfigError('requestTimeoutMs must be a non-negative integer');
    }
    this.#platform = options.platform;
    this.#session = session;
    this.#fetch = options.fetch ?? (globalThis as { fetch?: unknown }).fetch as RestFetch | undefined;
    this.#requestTimeoutMs = timeout;
    this.#now = options.now ?? (() => BigInt(Date.now()));
  }

  /** `GET /shamir/v1/ping`; resolves only on `200`. No write occurs. */
  async ping(): Promise<void> {
    const fetchImpl = this.#fetch;
    if (fetchImpl === undefined) {
      throw new RestConfigError('fetch is unavailable');
    }
    let response: RestFetchResponse;
    try {
      response = await fetchImpl(`https://${this.#session.authority}${REST_PING_PATH}`, {
        method: 'GET',
        redirect: 'error',
        credentials: 'omit',
        cache: 'no-store',
      });
    } catch {
      // No request was sent; outcome is not ambiguous.
      throw new RestHttpError(0, 'network_error');
    }
    // Drain/ignore the body; ping replies are empty.
    try {
      await response.arrayBuffer();
    } catch {
      /* ignore */
    }
    if (response.status !== 200) {
      // A ping changes nothing.
      throw Object.assign(
        new RestHttpError(response.status, restStatusName(response.status)),
        { unknownOutcome: false },
      );
    }
  }

  /**
   * Send one signed numeric request. `options.requestNonce` is raw 32 bytes
   * or a canonical base64url string; each nonce may be used exactly once per
   * client instance. The body is transmitted and hashed byte-for-byte.
   */
  async request(
    body: Uint8Array,
    options: { requestNonce: Uint8Array | string; requestId?: number; requestTimeoutMs?: number },
  ): Promise<Uint8Array> {
    const fetchImpl = this.#fetch;
    if (fetchImpl === undefined) {
      throw new RestConfigError('fetch is unavailable');
    }
    if (!(body instanceof Uint8Array)) {
      throw new RestConfigError('body must be a Uint8Array');
    }

    const nonce =
      typeof options.requestNonce === 'string'
        ? parseRestNonce(options.requestNonce)
        : parseRestNonce(encodeRestNonce(options.requestNonce));
    const nonceWire = encodeRestNonce(nonce);
    if (this.#usedNonces.has(nonceWire)) {
      throw new RestNonceReuseError();
    }
    // Reserve before the fetch: a lost response still burns the nonce.
    this.#usedNonces.add(nonceWire);

    let requestId: number;
    if (options.requestId === undefined) {
      if (this.#nextRequestId > U32_MAX) {
        throw new RestConfigError('request id exhausted');
      }
      requestId = this.#nextRequestId;
      this.#nextRequestId = requestId + 1;
    } else {
      requestId = options.requestId;
      if (!Number.isInteger(requestId) || requestId < 0 || requestId > U32_MAX) {
        throw new RestConfigError('request id out of u32 range');
      }
    }

    const signed = await buildRestRequestHeaders(this.#platform, this.#session, {
      method: 'POST',
      path: REST_REQUEST_PATH,
      contentType: REST_CONTENT_TYPE,
      requestId,
      requestNonce: nonce,
      body,
    });

    const timeout = options.requestTimeoutMs ?? this.#requestTimeoutMs;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let signal: AbortSignal | undefined;
    let controller: AbortController | undefined;
    if (timeout > 0 && typeof AbortController === 'function') {
      controller = new AbortController();
      signal = controller.signal;
      timer = setTimeout(() => controller!.abort(), timeout);
    }

    let response: RestFetchResponse;
    try {
      response = await fetchImpl(`https://${this.#session.authority}${REST_REQUEST_PATH}`, {
        method: 'POST',
        headers: signed.headers,
        body,
        redirect: 'error',
        credentials: 'omit',
        cache: 'no-store',
        ...(signal !== undefined ? { signal } : {}),
      });
    } catch (err) {
      if (err instanceof RestNotSentError) throw err;
      // The write may have been applied; the outcome is unknowable.
      throw new RestUnknownOutcomeError();
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }

    if (response.status !== 200) {
      throw new RestHttpError(response.status, restStatusName(response.status));
    }

    let bytes: ArrayBuffer;
    try {
      bytes = await response.arrayBuffer();
    } catch {
      throw new RestUnknownOutcomeError('response body was lost after the write was sent');
    }
    return new Uint8Array(bytes);
  }
}
