/**
 * `RestSession` — the REST session of an authenticated connection
 * (`TRANSPORT_HTTP.md` §§6-12). Opened over that connection, it takes a fresh
 * one-use nonce there for every request and sends the request over HTTPS; it
 * ends with the connection that opened it.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import type { Platform } from '../../support/platform.js';
import type { BatchResponse } from '../../types/write/batch.js';
import type { HolderSigner } from '../../../session-wire/credential.js';
import { SessionHandle } from '../../../session-wire/proof.js';
import {
  RestConfigError,
  RestHttpError,
  RestUnknownOutcomeError,
  ShamirDbError,
  TRANSIENT_STATUSES,
} from '../../support/errors.js';
import { responseError } from '../../visibility/errors.js';
import { negotiateQueryVersion } from '../scram.js';
import { RestClient, type RestFetch } from './client.js';
import { requestDeadline } from '../../client/api/deadline.js';
import { isRepeatable, refusedRequest } from '../../client/api/repeatable.js';
import { REST_NONCE_BYTES, restAudienceForAuthority } from './proof.js';

type Reply = Record<string, unknown>;

/** What a {@link RestSession} needs from the connection that opens it. */
export interface RestSessionHost {
  readonly platform: Platform;
  readonly holder: HolderSigner;
  /** Deadline of the connection, taken when the options give none. */
  readonly requestTimeoutMs?: number;
  /** One `DbRequest` on the connection. */
  control(request: object): Promise<Reply>;
  /**
   * Lower names to ids, encode, hand the bytes to `transport`, and decode and
   * name the reply bytes. The REST session's negotiated major is stamped over
   * the builder-embedded `query_version` constant.
   */
  carry(
    request: object,
    transport: (body: Uint8Array) => Promise<Uint8Array>,
    queryVersion: number,
  ): Promise<Reply>;
}

/** Options of `ShamirClient.openRestSession`. */
export interface RestSessionOptions {
  /**
   * `fetch` to use instead of the default: in Node a TLS connection pinned to
   * the certificate the server names, in a browser `globalThis.fetch`.
   */
  fetch?: RestFetch;
  /**
   * Per-request deadline; `0` disables it. Default: the connection's, and
   * without one as `ShamirClient.execute` (none for a long operation).
   */
  requestTimeoutMs?: number;
}

function bytes32(value: unknown, what: string): Uint8Array {
  if (!(value instanceof Uint8Array) || value.length !== 32) {
    throw new ShamirDbError('protocol_violation', `${what} must be 32 bytes`);
  }
  return value;
}

function u64(value: unknown, what: string): bigint {
  if (typeof value === 'bigint') return value;
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return BigInt(value);
  throw new ShamirDbError('protocol_violation', `${what} must be an unsigned integer`);
}

/** Throw the server's typed error; otherwise require the reply `kind`. */
function expectKind(reply: Reply, kind: string): Reply {
  if (reply['kind'] === 'error' || reply['kind'] === 'as_of_visibility_timeout') {
    throw responseError(reply);
  }
  if (reply['kind'] !== kind) {
    throw new ShamirDbError('protocol_violation', `expected a ${kind} response`);
  }
  return reply;
}

/**
 * Stateless REST requests of one session. Transactions, cursors,
 * subscriptions, credential administration and replication are refused. In a
 * browser the page must be served from the REST authority itself: the
 * listener answers no cross-origin request.
 */
export class RestSession {
  readonly #host: RestSessionHost;
  readonly #client: RestClient;
  /** The caller's deadline, if any. */
  readonly #requestTimeoutMs: number | undefined;
  /** Whoever answers holds the certificate the connection names: not a proxy. */
  readonly #pinned: boolean;
  /** The `host[:port]` requests are sent to. */
  readonly authority: string;
  /** Absolute session expiry (unix nanoseconds). */
  readonly expiresAtNs: bigint;
  /** Query-language major negotiated from the `rest_session_opened` range. */
  readonly queryVersion: number;

  private constructor(
    host: RestSessionHost,
    client: RestClient,
    requestTimeoutMs: number | undefined,
    authority: string,
    expiresAtNs: bigint,
    pinned: boolean,
    queryVersion: number,
  ) {
    this.#pinned = pinned;
    this.#host = host;
    this.#client = client;
    this.#requestTimeoutMs = requestTimeoutMs;
    this.authority = authority;
    this.expiresAtNs = expiresAtNs;
    this.queryVersion = queryVersion;
  }

  static async open(
    host: RestSessionHost,
    authority: string,
    options: RestSessionOptions = {},
  ): Promise<RestSession> {
    const audience = restAudienceForAuthority(authority);
    if (audience === undefined) throw new RestConfigError('authority is not canonical');
    const opened = expectKind(
      await host.control({ op: 'open_rest_session', authority }),
      'rest_session_opened',
    );
    const certificate = bytes32(opened['certificate_sha256'], 'certificate hash');
    const pinnedFetch = options.fetch === undefined ? host.platform.restFetch?.(certificate) : undefined;
    const fetch = options.fetch ?? pinnedFetch;
    const requestTimeoutMs = options.requestTimeoutMs ?? host.requestTimeoutMs;
    const client = new RestClient({
      platform: host.platform,
      session: {
        handle: SessionHandle.fromBytes(bytes32(opened['handle'], 'REST handle')),
        generation: u64(opened['generation'], 'generation'),
        generationNonce: bytes32(opened['generation_nonce'], 'generation nonce'),
        audience,
        authority,
        holder: host.holder,
      },
      ...(fetch !== undefined ? { fetch } : {}),
      ...(requestTimeoutMs !== undefined ? { requestTimeoutMs } : {}),
    });
    const expiresAtNs = u64(opened['expires_at_ns'], 'expiry');
    // The REST reply announces the listener's query-version range (the two
    // appended members of `RestSessionOpened`). They are decoder-optional
    // `Option<u8>` — a grant without them decodes both members as `null`, and
    // the open refuses with the typed error here, before the first request.
    const serverMin = typeof opened['query_version_min'] === 'number' ? opened['query_version_min'] : null;
    const serverMax = typeof opened['query_version_max'] === 'number' ? opened['query_version_max'] : null;
    const queryVersion = negotiateQueryVersion(serverMin, serverMax);
    return new RestSession(
      host, client, requestTimeoutMs, authority, expiresAtNs,
      pinnedFetch !== undefined, queryVersion,
    );
  }

  /** `GET /shamir/v1/ping`. */
  ping(): Promise<void> {
    return this.#client.ping();
  }

  /**
   * One `DbRequest` over `POST /shamir/v1/request`, with field names as on the
   * connection. Never retried: a lost reply is a `RestUnknownOutcomeError`,
   * whose `unknownOutcome` is `false` for a read.
   */
  async request(request: object): Promise<Reply> {
    const carried = this.#host.carry(request, async (body) => {
      const issued = expectKind(
        await this.#host.control({ op: 'issue_rest_nonces', count: 1 }),
        'rest_nonces_issued',
      );
      const nonces = issued['nonces'];
      if (!(nonces instanceof Uint8Array) || nonces.length < REST_NONCE_BYTES) {
        throw new ShamirDbError('protocol_violation', 'no REST nonce issued');
      }
      return this.#client.request(body, {
        requestNonce: nonces.slice(0, REST_NONCE_BYTES),
        requestTimeoutMs: requestDeadline(this.#requestTimeoutMs, request),
      });
    }, this.queryVersion);
    const reply = await carried.catch((error: unknown) => {
      const refused = this.#pinned && error instanceof RestHttpError && TRANSIENT_STATUSES.has(error.status);
      if ((error instanceof RestUnknownOutcomeError || error instanceof RestHttpError)
        && (refused || isRepeatable(request as Reply))) {
        error.unknownOutcome = false;
      }
      throw error;
    });
    if (reply['kind'] === 'error' || reply['kind'] === 'as_of_visibility_timeout') {
      throw refusedRequest(responseError(reply), request, reply);
    }
    return reply;
  }

  /** A stateless batch, as `ShamirClient.execute`. */
  async execute(db: string, batch: object): Promise<BatchResponse> {
    const reply = expectKind(
      await this.request({ op: 'execute', query_version: this.queryVersion, db, batch }),
      'batch',
    );
    return reply['response'] as BatchResponse;
  }
}
