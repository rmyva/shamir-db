/**
 * Session open: dial + SCRAM handshake, returning plain data
 * ({@link SessionOpened}) — never a ShamirClient.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Platform, Socket } from '../../support/platform.js';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';
import { WsFramer } from '../framing.js';
import { runHandshake } from '../protocol.js';
import { normalizeUsername, negotiateQueryVersion } from '../scram.js';
import { withConnectTimeout, withHandshakeTimeout } from '../../client/api/internals.js';
import { DEFAULT_CONNECT_TIMEOUT_MS } from '../../types/connection.js';
import type {
  ConnectOptions as ScramConnectOptions,
  ConnectLocalOptions,
  SessionTransport,
  WebTransportOptions,
} from '../../types/connection.js';
import { browserWsBinding, ipcBinding } from './binding.js';
import type { ChannelBinding } from './binding.js';
import { BINDING_MODE_TLS_EXPORTER } from '../scram.js';
import {
  QueryVersionIncompatibleError,
  ReconnectRequiredError,
  ServerIdentityChangedError,
  SessionAuthError,
  ShamirDbError,
  WebTransportUnavailableError,
  type PendingRotation,
} from '../../support/errors.js';
import {
  SESSION_AUDIENCE,
  bindingProfileFor,
} from '../../../session-wire/transcript.js';
import {
  createMacHolderSigner,
  type HolderSigner,
} from '../../../session-wire/credential.js';
import {
  decodeActivationChallengeFrame,
  decodeActivationGrantFrame,
  confirmActivation,
  encodeActivationConfirmFrame,
} from '../../../session-wire/activation.js';
import { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';
import {
  type ReconnectChallenge,
  createReconnectProof,
  decodeReconnectChallengeFrame,
  decodeReconnectGrantFrame,
  encodeReconnectProofFrame,
  encodeReconnectRequest,
  verifyReconnectChallenge,
} from '../../../session-wire/reconnect.js';
import type { SessionHandle } from '../../../session-wire/proof.js';
import type {
  SessionEndpoint,
  SessionLink,
  SessionTlsOptions,
} from './endpoint.js';
import type { SessionOpened } from './opened.js';

/** 18-byte ASCII header — must equal IDENTITY_V1 in domain_tags.rs. */
export const IDENTITY_V1 = new TextEncoder().encode('SHAMIR-IDENTITY-v1');

/** Inputs of {@link buildIdentityInput} — the byte string the server signs. */
export interface IdentityInput {
  serverPubKey: Uint8Array;
  transportKind: number;
  bindingMode: number;
  tlsExporterOrZeros: Uint8Array;
  authMessage: Uint8Array;
  sessionId: Uint8Array;
  expiresAtNs: bigint;
}

function u64be(n: bigint): Uint8Array {
  const out = new Uint8Array(8);
  for (let i = 7; i >= 0; i -= 1) {
    out[i] = Number(n & 0xffn);
    n >>= 8n;
  }
  return out;
}

/**
 * Build the canonical `identity_input` the server Ed25519-signs into
 * `auth_ok.identity_sig`. Byte-for-byte mirror of
 * `crates/net/shamir-connect/src/common/user/identity.rs::build_identity_input`:
 *   "SHAMIR-IDENTITY-v1" || SHA256(server_pub_key) || u8(transport_kind)
 *   || u8(binding_mode) || tls_exporter_or_zeros(32) || auth_message
 *   || session_id(32) || u64_be(expires_at_ns)
 *
 * Takes the platform so the SHA-256 of the server public key uses the
 * platform's crypto implementation.
 */
export function buildIdentityInput(
  platform: Platform,
  inputs: IdentityInput,
): Uint8Array {
  const hashedPub = platform.sha256(inputs.serverPubKey);
  const parts: Uint8Array[] = [
    IDENTITY_V1,
    hashedPub,
    Uint8Array.of(inputs.transportKind & 0xff),
    Uint8Array.of(inputs.bindingMode & 0xff),
    inputs.tlsExporterOrZeros,
    inputs.authMessage,
    inputs.sessionId,
    u64be(inputs.expiresAtNs),
  ];
  let len = 0;
  for (const p of parts) len += p.length;
  const out = new Uint8Array(len);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

/** Key login and reconnect have no trust-on-first-use: refuse before any I/O. */
export function requireServerPin(trustedPin: Uint8Array | undefined, call: string): Uint8Array {
  if (trustedPin?.length !== 32) {
    throw new ShamirDbError(
      'invalid_request',
      `${call} requires trustedPin, the 32-byte SHA256 of the server public key`,
    );
  }
  return trustedPin;
}

/**
 * The server is verified: lift the framer's pre-login queue limit and the IPC
 * reader's 4 KiB frame limit (TRANSPORT_UNIX.md §2) before the grant.
 */
export function raiseFrameLimit(framer: WsFramer, socket: Socket): void {
  framer.markAuthenticated();
  (socket as unknown as { markAuthenticated?: () => void }).markAuthenticated?.();
}

/** Everything needed to verify the server's auth_ok identity. Steps 2-4 of
 * the Rust reference's `process_auth_ok`; step 1 (the SCRAM server_signature)
 * is already checked inside `runHandshake`. */
export interface AuthIdentityInputs {
  serverPubKey: Uint8Array;
  identitySig: Uint8Array;
  sessionId: Uint8Array;
  expiresAtNs: bigint;
  authMessage: Uint8Array;
  binding: ChannelBinding;
  /** `undefined` = trust-on-first-use (the caller asked for `acceptNewHost`). */
  trustedPin?: Uint8Array;
  /** The verified rotation from `trustedPin`, reported with a pin mismatch. */
  rotation?: PendingRotation;
}

/**
 * Verify the server's Ed25519 identity from `auth_ok`, mirroring the ORDER of
 * checks of the Rust client (`crates/net/shamir-connect/src/client/handshake.rs::
 * process_auth_ok`, steps 2-4):
 *   (2) pin check — SHA256(server_pub_key) equals `trustedPin`, constant
 *       time; a mismatch throws ServerIdentityChangedError('pin_mismatch');
 *   (3) Ed25519 strict verify of `identity_sig` over `buildIdentityInput`
 *       with the server's public key; a failure throws
 *       ServerIdentityChangedError('identity_sig_invalid');
 *   (4) trust-on-first-use — with no pin, all checks passing, the captured
 *       pin SHA256(server_pub_key) is returned for persistence.
 * The exporter enters the identity input as tls_exporter_or_zeros: the real
 * exporter for binding mode 0x01, zeros for every other profile (the same
 * rule the auth_message uses).
 * Returns the captured pin (exposed via `ShamirClient.trustedPin()`).
 */
export function verifyAuthOkIdentity(
  platform: Platform,
  inputs: AuthIdentityInputs,
): Uint8Array {
  const { serverPubKey, identitySig, sessionId, authMessage, binding } = inputs;
  if (serverPubKey.length !== 32) {
    throw new Error('auth_ok.server_pub_key must be 32 bytes');
  }
  if (identitySig.length !== 64) {
    throw new Error('auth_ok.identity_sig must be 64 bytes');
  }
  if (sessionId.length !== 32) {
    throw new Error('auth_ok.session_id must be 32 bytes');
  }
  const serverPin = platform.sha256(serverPubKey);
  if (inputs.trustedPin !== undefined && !platform.timingSafeEqual(inputs.trustedPin, serverPin)) {
    throw new ServerIdentityChangedError(
      'pin_mismatch',
      inputs.rotation === undefined ? undefined : 'server identity rotation pending',
      serverPin,
      inputs.rotation,
    );
  }
  // (3) Ed25519 strict verify of identity_sig.
  const identityInput = buildIdentityInput(platform, {
    serverPubKey,
    transportKind: binding.transportKind,
    bindingMode: binding.bindingMode,
    tlsExporterOrZeros:
      binding.bindingMode === BINDING_MODE_TLS_EXPORTER
        ? binding.exporter
        : new Uint8Array(32),
    authMessage,
    sessionId,
    expiresAtNs: inputs.expiresAtNs,
  });
  if (ed.etc.sha512Sync === undefined) {
    ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
  }
  let valid = false;
  try {
    valid = ed.verify(identitySig, identityInput, serverPubKey, { zip215: false });
  } catch {
    valid = false;
  }
  if (!valid) {
    throw new ServerIdentityChangedError('identity_sig_invalid');
  }
  // (4) First contact (TOFU): all checks passed — offer the pin.
  return serverPin;
}

/**
 * Open-policy for a session: pin, session audience, and transcript origin.
 * `audience` defaults to SESSION_AUDIENCE ('shamir-db'); it must match the
 * server's `SessionSettings.audience`. `origin` is the web origin bound into
 * the activation transcript (ws-browser and webtransport only).
 */
export interface SessionOpenPolicy {
  trustedPin?: Uint8Array;
  /** Accept the server's key when `trustedPin` is absent (default `false`). */
  acceptNewHost?: boolean;
  audience?: string;
  origin?: string;
}

/**
 * Run the SCRAM handshake over an already-open link, verify the server's
 * identity (pin + `identity_sig`), run the MANDATORY activation exchange
 * (challenge → confirm → grant) and return the plain result. The server never
 * enters the request loop before activation. Closes the framer and rethrows on
 * any failure; error messages never include handle/nonce/proof/client-key
 * bytes.
 */
export async function openSession(
  platform: Platform,
  link: SessionLink,
  username: string,
  password: string,
  policy: SessionOpenPolicy = {},
): Promise<SessionOpened> {
  const framer = new WsFramer(link.socket);
  // Secrets of this login, wiped on every exit path.
  const secrets: Uint8Array[] = [];

  try {
    const {
      sessionId,
      serverPubKey,
      identitySig,
      expiresAtNs,
      authMessage,
      clientKey,
      challengeRotation,
      rotationInProgress,
      kdfUpgradeRequired,
    } = await runHandshake(
      platform, framer, username, password, link.binding, undefined, policy.trustedPin,
      policy.acceptNewHost !== true,
    );
    secrets.push(clientKey);
    const trustedPin = verifyAuthOkIdentity(platform, {
      serverPubKey,
      identitySig,
      sessionId,
      expiresAtNs,
      authMessage,
      binding: link.binding,
      trustedPin: policy.trustedPin,
      rotation: policy.trustedPin === undefined || challengeRotation === undefined ? undefined : {
        previousPin: policy.trustedPin,
        newPin: platform.sha256(serverPubKey),
        transitionUntilNs: challengeRotation.transitionUntilNs,
      },
    });
    // The grant carries the dictionaries.
    raiseFrameLimit(framer, link.socket);

    // --- mandatory activation exchange (before the request loop) ---
    const challengeFrame = decodeActivationChallengeFrame(await framer.recvLoginReply('after the proof'));
    if (!platform.timingSafeEqual(challengeFrame.sessionIdentity, sessionId)) {
      throw new SessionAuthError('activation_mismatch', 'activation session identity does not match auth_ok');
    }
    const nowNs = BigInt(Date.now()) * 1_000_000n;
    if (nowNs > challengeFrame.challenge.expiresAtNs) {
      throw new SessionAuthError('challenge_expired', 'activation challenge expired');
    }
    const audience = policy.audience ?? SESSION_AUDIENCE;
    const profile = bindingProfileFor(link.binding);
    const { holderKey, mac } = confirmActivation(
      platform, clientKey, authMessage, challengeFrame.challenge.challenge,
      sessionId, audience, policy.origin, profile,
    );
    secrets.push(holderKey);
    framer.send(encodeActivationConfirmFrame({ challenge: challengeFrame.challenge.challenge, mac }));
    // The grant names the session family, not the signed auth_ok session id.
    const grantFrame = decodeActivationGrantFrame(await framer.recvLoginReply('at session admission'));
    // MacHolderSigner copies the key.
    const holder = createMacHolderSigner(platform, holderKey);
    const dictionaries = new DictionaryCache();
    dictionaries.applySnapshots(grantFrame.session.dictionaries);
    // The grant names the query-version range; no auth_ok fallback: an
    // unannounced grant fails the connection before the first request.
    const sessionQueryVersion = negotiateQueryVersion(
      grantFrame.session.serverQueryVersionMin,
      grantFrame.session.serverQueryVersion,
    );

    return {
      framer,
      handle: grantFrame.session.handle,
      generation: grantFrame.session.generation,
      generationNonce: grantFrame.session.generationNonce,
      connectionNonce: grantFrame.session.connectionNonce,
      holder,
      internalIdentity: grantFrame.session.internalIdentity,
      serverPubKey,
      expiresAtNs: grantFrame.session.expiresAtNs,
      serverQueryVersion: sessionQueryVersion,
      normalizedUser: normalizeUsername(username),
      binding: link.binding,
      trustedPin,
      dictionaries,
      audience,
      kdfUpgradeRequired,
      ...(rotationInProgress === undefined ? {} : { rotationInProgress }),
      ...(policy.origin === undefined ? {} : { origin: policy.origin }),
    };
  } catch (e) {
    await framer.close();
    throw e;
  } finally {
    for (const secret of secrets) secret.fill(0);
  }
}

export interface EndpointOptions {
  host: string;
  port: number;
  transport?: SessionTransport;
  tls?: { rejectUnauthorized?: boolean; ca?: string | Uint8Array };
  webTransport?: WebTransportOptions;
  origin?: string;
}

/** The web origin of a browser-profile endpoint; native transports have none. */
export function webOriginOf(endpoint: SessionEndpoint): string | undefined {
  return endpoint.kind === 'ws-browser' || endpoint.kind === 'webtransport' ? endpoint.origin : undefined;
}

function hostForUrl(host: string): string {
  return host.includes(':') && !host.startsWith('[') ? `[${host}]` : host;
}

/**
 * True when `host` is an explicit loopback endpoint: `localhost`, an IPv4
 * literal inside 127.0.0.0/8, `::1`, or an IPv4-mapped IPv6 loopback
 * (`::ffff:127.x.x.x`). Plain TCP is refused for anything else BEFORE a
 * socket is opened — the same client-side rule as the Rust `connect_plain`.
 * A DNS name that would resolve to loopback is NOT accepted (the client
 * refuses it without resolving).
 */
export function isLoopbackHost(host: string): boolean {
  let h = host.toLowerCase();
  if (h.startsWith('[') && h.endsWith(']')) h = h.slice(1, -1);
  if (h === 'localhost') return true;
  const v4 = parseIpv4(h);
  if (v4 !== null) return v4[0] === 127;
  const v6 = parseIpv6(h);
  if (v6 === null) return false;
  const loopback = v6.slice(0, 7).every((g) => g === 0) && v6[7] === 1;
  const mappedLoopback =
    v6.slice(0, 5).every((g) => g === 0) && v6[5] === 0xffff && (v6[6] >> 8) === 127;
  return loopback || mappedLoopback;
}

/** Parse a dotted IPv4 literal (four decimal octets, each 0-255) or null. */
function parseIpv4(s: string): number[] | null {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(s);
  if (m === null) return null;
  const octets = [m[1], m[2], m[3], m[4]].map((o) => Number(o));
  return octets.every((o) => o >= 0 && o <= 255) ? octets : null;
}

/** Parse an IPv6 literal (with `::` and an optional trailing IPv4 part) into 8 groups, or null. */
function parseIpv6(s: string): number[] | null {
  if (!s.includes(':')) return null;
  let tail: number[] = [];
  let body = s;
  const lastColon = body.lastIndexOf(':');
  if (body.slice(lastColon + 1).includes('.')) {
    const v4 = parseIpv4(body.slice(lastColon + 1));
    if (v4 === null) return null;
    tail = [(v4[0] << 8) | v4[1], (v4[2] << 8) | v4[3]];
    body = body.slice(0, lastColon + 1);
    if (body.endsWith(':') && !body.endsWith('::')) body = body.slice(0, -1);
  }
  const halves = body.split('::');
  if (halves.length > 2) return null;
  const parse = (part: string): number[] | null => {
    if (part === '') return [];
    const groups = part.split(':');
    const out: number[] = [];
    for (const g of groups) {
      if (!/^[0-9a-f]{1,4}$/.test(g)) return null;
      out.push(parseInt(g, 16));
    }
    return out;
  };
  const head = parse(halves[0] ?? '');
  if (head === null) return null;
  if (halves.length === 1) {
    const all = [...head, ...tail];
    return all.length === 8 ? all : null;
  }
  const rest = parse(halves[1] ?? '');
  if (rest === null) return null;
  const fill = 8 - head.length - rest.length - tail.length;
  if (fill < 1) return null;
  return [...head, ...new Array<number>(fill).fill(0), ...rest, ...tail];
}

/** Origin of the current page in a browser; `undefined` elsewhere. */
function pageOrigin(): string | undefined {
  const origin = (globalThis as { location?: { origin?: unknown } }).location?.origin;
  return typeof origin === 'string' ? origin : undefined;
}

/** Map connect/resume options to a transport endpoint. */
export function endpointFromOptions(opts: EndpointOptions): SessionEndpoint {
  const transport = opts.transport;
  if (opts.webTransport !== undefined && transport !== 'webtransport') {
    throw new Error("webTransport options are only valid with transport 'webtransport'");
  }
  if (transport === 'webtransport') {
    if (opts.tls !== undefined) {
      throw new Error(
        "tls options are not valid with transport 'webtransport': the runtime verifies the certificate "
          + '(see webTransport.serverCertificateHashes)',
      );
    }
    return {
      kind: 'webtransport',
      url: `https://${hostForUrl(opts.host)}:${opts.port}/shamir/v1/browser`,
      origin: opts.origin ?? pageOrigin() ?? `https://${hostForUrl(opts.host)}`,
      ...opts.webTransport,
    };
  }
  if (transport === undefined || transport === 'ws-browser') {
    return {
      kind: 'ws-browser',
      url: `wss://${hostForUrl(opts.host)}:${opts.port}/shamir/v1/browser`,
      origin: opts.origin ?? pageOrigin() ?? `https://${hostForUrl(opts.host)}`,
      tls: {
        rejectUnauthorized: opts.tls?.rejectUnauthorized ?? true,
        ...(opts.tls?.ca === undefined ? {} : { ca: opts.tls.ca }),
      },
    };
  }
  if (transport === 'tcp-plain') {
    if (opts.tls !== undefined) {
      throw new Error("tls options are not valid with transport 'tcp-plain' (plain TCP has no TLS)");
    }
    if (!isLoopbackHost(opts.host)) {
      throw new Error(
        `plain TCP is loopback-only: refusing host '${opts.host}' before any connection attempt`,
      );
    }
    return { kind: 'tcp-plain', host: opts.host, port: opts.port };
  }
  if (transport === 'tcp' || transport === 'ws-native') {
    const tls: SessionTlsOptions = {
      rejectUnauthorized: opts.tls?.rejectUnauthorized ?? true,
      ...(opts.tls?.ca === undefined ? {} : { ca: opts.tls.ca }),
    };
    if (transport === 'tcp') {
      return { kind: 'tcp', host: opts.host, port: opts.port, tls };
    }
    return {
      kind: 'ws-native',
      url: `wss://${hostForUrl(opts.host)}:${opts.port}/shamir/v1`,
      tls,
    };
  }
  throw new Error(`unknown transport: ${String(transport)}`);
}

/** Open the transport link for `endpoint` (no handshake). */
export async function dialEndpoint(
  platform: Platform,
  endpoint: SessionEndpoint,
  connectTimeoutMs: number,
): Promise<SessionLink> {
  switch (endpoint.kind) {
    case 'ws-browser': {
      const socket = await withConnectTimeout(
        platform.openSocket(endpoint.url, {
          rejectUnauthorized: endpoint.tls?.rejectUnauthorized ?? true,
          origin: endpoint.origin,
          ...(endpoint.tls?.ca === undefined ? {} : { ca: endpoint.tls.ca }),
        }),
        connectTimeoutMs,
      );
      return { socket, binding: browserWsBinding() };
    }
    case 'webtransport':
      if (!platform.openWebTransport) throw new WebTransportUnavailableError();
      return platform.openWebTransport(endpoint, { connectTimeoutMs });
    case 'tcp':
    case 'tcp-plain':
    case 'ws-native':
      if (!platform.openNativeLink) {
        throw new Error(
          `transport '${endpoint.kind}': this Platform does not implement openNativeLink (TCP, plain TCP and native WebSocket with the TLS exporter are Node only)`,
        );
      }
      return platform.openNativeLink(endpoint, { connectTimeoutMs });
    case 'ipc':
      throw new Error('dialEndpoint: ipc endpoints are opened by openLocalSession');
  }
}

/**
 * Dial the selected transport and run the SCRAM handshake. Platform provides
 * crypto + socket.
 */
export async function openScramSession(
  platform: Platform,
  opts: ScramConnectOptions,
): Promise<SessionOpened> {
  const endpoint = endpointFromOptions(opts);
  return withHandshakeTimeout(opts.handshakeTimeoutMs, async (dialed) => {
    const link = await dialEndpoint(
      platform,
      endpoint,
      opts.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS,
    );
    dialed(link.socket);
    // Activation transcript origin: a web origin, browser profiles only.
    // `opts.origin` is ignored for native transports (see ConnectOptions.origin).
    const origin = webOriginOf(endpoint);
    return openSession(platform, link, opts.username, opts.password, {
      trustedPin: opts.trustedPin,
      acceptNewHost: opts.acceptNewHost,
      audience: opts.audience,
      origin,
    });
  });
}

/**
 * Open a local-IPC connection (Unix domain socket / Windows Named Pipe,
 * spec TRANSPORT_UNIX.md) and run the SCRAM handshake. Mirrors
 * {@link openScramSession} exactly except: no TLS setup, and the channel
 * binding is `ipcBinding()` (`TRANSPORT_KIND_UNIX`/`BINDING_MODE_NONE`)
 * instead of the WS/browser profile.
 *
 * Node-only — `platform.openIpcSocket` is optional on {@link Platform}
 * precisely because there is no browser implementation; this throws
 * immediately (before touching the network) if the platform lacks it.
 */
export async function openLocalSession(
  platform: Platform,
  opts: ConnectLocalOptions,
): Promise<SessionOpened> {
  if (!platform.openIpcSocket) {
    throw new Error(
      'connectLocal: this Platform does not implement openIpcSocket ' +
        '(local IPC has no browser equivalent — Node only)',
    );
  }
  const openIpcSocket = platform.openIpcSocket.bind(platform);
  return withHandshakeTimeout(opts.handshakeTimeoutMs, async (dialed) => {
    const socket = await withConnectTimeout(
      openIpcSocket(opts.addr),
      opts.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS,
    );
    dialed(socket);
    return openSession(
      platform,
      { socket, binding: ipcBinding() },
      opts.username,
      opts.password,
      {
        trustedPin: opts.trustedPin,
        acceptNewHost: opts.acceptNewHost,
        audience: opts.audience,
        origin: undefined,
      },
    );
  });
}

// ── reconnect (in-memory handle + fresh challenge/proof) ────────────────────

/**
 * What a later reconnect needs (`ShamirClient.reconnectState()`): the session
 * secrets together with the pin of the server that issued them. In memory only.
 */
export interface ReconnectState {
  /** In-memory session handle from the session being resumed. */
  handle: SessionHandle;
  /** In-memory holder signer from the session being resumed. */
  holder: HolderSigner;
  /** `SHA256(server_pub_key)`; checked before the client proves anything. */
  trustedPin: Uint8Array;
  /** The session's request deadline; a reconnect keeps it. */
  requestTimeoutMs?: number;
  /** Identity of the session being resumed; the grant must name the same one. */
  internalIdentity: Uint8Array;
  /** Normalized username of the original login, carried over a reconnect. */
  normalizedUser?: string;
}

/** Reconnect over an already-open link. */
export interface ReconnectSessionOptions extends ReconnectState {
  /** Session audience; defaults to SESSION_AUDIENCE ('shamir-db'). */
  audience?: string;
  /** Transcript origin (web origin; browser profiles only). */
  origin?: string;
  /** Raw server public key, checked in addition to `trustedPin`. */
  expectedServerIdentityKey?: Uint8Array;
  expectedBindingMode?: number;
  expectedServerIdentityVersion?: bigint;
  /** Override the wall-clock now (ns) used for expiry checks. */
  nowNs?: bigint;
}

/** Dial + reconnect options (see {@link ReconnectSessionOptions}). */
export interface ReconnectOptions extends ReconnectSessionOptions {
  host: string;
  port: number;
  transport?: SessionTransport;
  tls?: { rejectUnauthorized?: boolean; ca?: string | Uint8Array };
  webTransport?: WebTransportOptions;
  /**
   * Origin header / transcript origin. For browser profiles it defaults to the
   * endpoint origin (page origin in a browser, else `https://${host}`);
   * ignored for native transports.
   */
  origin?: string;
  connectTimeoutMs?: number;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/** Local-IPC reconnect options (see {@link ReconnectSessionOptions}). */
export interface ReconnectLocalOptions extends ReconnectSessionOptions {
  /** Raw platform IPC endpoint; see ConnectLocalOptions.addr. */
  addr: string;
  connectTimeoutMs?: number;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

/**
 * Map an inner failure to a safe reconnect outcome: security failures
 * (`ServerIdentityChangedError`) propagate unchanged (they still mean primary
 * login is required); everything else becomes `ReconnectRequiredError` with a
 * generic, secret-free detail keyed off the error code.
 */
function reconnectFailure(e: unknown): Error {
  if (e instanceof ServerIdentityChangedError) return e;
  if (e instanceof QueryVersionIncompatibleError) return e;
  if (e instanceof ReconnectRequiredError) return e;
  if (e instanceof ShamirDbError) return e;
  if (e instanceof SessionAuthError) {
    const safe: Record<string, string> = {
      challenge_expired: 'reconnect challenge expired',
      reconnect_rejected: 'reconnect rejected by server policy',
      grant_mismatch: 'reconnect grant did not match the challenge',
      invalid_frame: 'reconnect server sent an invalid frame',
      signing_failed: 'reconnect proof signing failed',
    };
    const detail = safe[e.code] ?? 'reconnect failed; primary login required';
    return new ReconnectRequiredError(detail);
  }
  return new ReconnectRequiredError('reconnect failed; primary login required');
}

/**
 * Run the reconnect exchange over an already-open link. Challenge
 * verification (signature, pin/expected key, expiry, audience, binding mode,
 * identity version) plus echo/binding checks happen BEFORE any signing. On
 * failure the framer is closed and the error is mapped by
 * {@link reconnectFailure}; no handle/nonce/proof bytes reach any message.
 */
export async function openReconnectSession(
  platform: Platform,
  link: SessionLink,
  options: ReconnectSessionOptions,
): Promise<SessionOpened> {
  const framer = new WsFramer(link.socket);
  try {
    const trustedPin = requireServerPin(options.trustedPin, 'reconnect');
    const profile = bindingProfileFor(link.binding);
    const audience = options.audience ?? SESSION_AUDIENCE;
    const clientNonce = platform.randomBytes(32);
    const serverIdentityVersion = options.expectedServerIdentityVersion ?? 0n;

    framer.send(encodeReconnectRequest({
      handle: options.handle,
      clientNonce,
      audience,
      origin: options.origin,
      listenerProfile: profile.listenerProfile,
      transportKind: profile.transportKind,
      bindingMode: profile.bindingMode,
      tlsExporterOrZeros: profile.tlsExporterOrZeros,
      serverIdentityVersion,
    }));
    const challenge: ReconnectChallenge = decodeReconnectChallengeFrame(await framer.recv());

    // Verify BEFORE any signing.
    verifyReconnectChallenge(platform, challenge, {
      trustedPin,
      expectedServerIdentityKey: options.expectedServerIdentityKey,
      expectedAudience: audience,
      expectedBindingMode: link.binding.bindingMode,
      expectedServerIdentityVersion: options.expectedServerIdentityVersion,
      nowNs: options.nowNs,
    });
    const mismatch = (detail: string): SessionAuthError =>
      new SessionAuthError('reconnect_rejected', detail);
    if (!platform.timingSafeEqual(challenge.handleDigest, options.handle.digest(platform))) {
      throw mismatch('reconnect challenge handle digest mismatch');
    }
    if (!platform.timingSafeEqual(challenge.clientNonce, clientNonce)) {
      throw mismatch('reconnect challenge client nonce mismatch');
    }
    if (challenge.listenerProfile !== profile.listenerProfile) {
      throw mismatch('reconnect challenge listener profile mismatch');
    }
    if (challenge.transportKind !== profile.transportKind) {
      throw mismatch('reconnect challenge transport kind mismatch');
    }
    if (challenge.bindingMode !== profile.bindingMode) {
      throw mismatch('reconnect challenge binding mode mismatch');
    }
    if (!platform.timingSafeEqual(challenge.tlsExporterOrZeros, profile.tlsExporterOrZeros)) {
      throw mismatch('reconnect challenge tls exporter mismatch');
    }
    if (challenge.origin !== options.origin) {
      throw mismatch('reconnect challenge origin mismatch');
    }

    // The server is verified; the grant carries the dictionaries.
    raiseFrameLimit(framer, link.socket);
    // Only now sign.
    const { proof } = await createReconnectProof(platform, challenge, options.holder);
    framer.send(encodeReconnectProofFrame({ proof }));

    const grantFrame = decodeReconnectGrantFrame(await framer.recv());
    const session = grantFrame.session;
    if (session.generation !== challenge.generation + 1n) {
      throw new SessionAuthError('grant_mismatch', 'reconnect grant generation does not follow the challenge');
    }
    if (!platform.timingSafeEqual(session.connectionNonce, challenge.newConnectionNonce)) {
      throw new SessionAuthError('grant_mismatch', 'reconnect grant connection nonce does not match the challenge');
    }
    if (!platform.timingSafeEqual(session.internalIdentity, options.internalIdentity)) {
      throw new SessionAuthError('grant_mismatch', 'reconnect grant names a different session identity');
    }
    const newHandleBytes = session.handle.bytes();
    const oldHandleBytes = options.handle.bytes();
    if (bytesEqual(newHandleBytes, oldHandleBytes)) {
      throw new SessionAuthError('grant_mismatch', 'reconnect grant must rotate the session handle');
    }
    const dictionaries = new DictionaryCache();
    dictionaries.applySnapshots(session.dictionaries);
    const sessionQueryVersion = negotiateQueryVersion(
      session.serverQueryVersionMin,
      session.serverQueryVersion,
    );
    return {
      framer,
      handle: session.handle,
      generation: session.generation,
      generationNonce: session.generationNonce,
      connectionNonce: session.connectionNonce,
      holder: options.holder,
      internalIdentity: session.internalIdentity,
      serverPubKey: challenge.serverIdentityKey,
      expiresAtNs: session.expiresAtNs,
      serverQueryVersion: sessionQueryVersion,
      normalizedUser: options.normalizedUser,
      binding: link.binding,
      trustedPin: platform.sha256(challenge.serverIdentityKey),
      dictionaries,
      audience,
      ...(challenge.origin === undefined ? {} : { origin: challenge.origin }),
      serverIdentityVersion: challenge.serverIdentityVersion,
    };
  } catch (e) {
    await framer.close();
    throw reconnectFailure(e);
  }
}

/** Dial the selected transport and run the reconnect exchange. */
export async function openReconnectConnect(
  platform: Platform,
  opts: ReconnectOptions,
): Promise<SessionOpened> {
  requireServerPin(opts.trustedPin, 'reconnect');
  const endpoint = endpointFromOptions(opts);
  return withHandshakeTimeout(opts.handshakeTimeoutMs, async (dialed) => {
    const link = await dialEndpoint(platform, endpoint, opts.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS);
    dialed(link.socket);
    // Transcript origin is a web origin (server SessionSettings.origin is
    // web-origin-only); native transports get undefined.
    const origin = webOriginOf(endpoint);
    return openReconnectSession(platform, link, { ...opts, origin });
  });
}

/**
 * Reconnect over the local-IPC transport (Unix socket / Windows Named Pipe).
 * Node-only — throws before any network I/O if the platform lacks
 * `openIpcSocket`.
 */
export async function openReconnectLocal(
  platform: Platform,
  opts: ReconnectLocalOptions,
): Promise<SessionOpened> {
  requireServerPin(opts.trustedPin, 'reconnect');
  if (!platform.openIpcSocket) {
    throw new Error(
      'connectLocal: this Platform does not implement openIpcSocket ' +
        '(local IPC has no browser equivalent — Node only)',
    );
  }
  const openIpcSocket = platform.openIpcSocket.bind(platform);
  return withHandshakeTimeout(opts.handshakeTimeoutMs, async (dialed) => {
    const socket = await withConnectTimeout(
      openIpcSocket(opts.addr),
      opts.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS,
    );
    dialed(socket);
    return openReconnectSession(platform, { socket, binding: ipcBinding() }, { ...opts, origin: undefined });
  });
}
