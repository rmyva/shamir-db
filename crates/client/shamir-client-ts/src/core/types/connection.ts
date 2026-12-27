/**
 * Connection wire types.
 *
 * Pure type declarations; the connecting code lives in `../client.ts` and
 * the platform entry points (`../../index.ts`, `../../browser.ts`).
 *
 * PLATFORM-AGNOSTIC.
 */

/**
 * Session transport. Default 'ws-browser' = browser-profile WebSocket
 * `/shamir/v1/browser`, unchanged; 'tcp' = TCP+TLS1.3 listener
 * `tcp/tls_exporter`; 'ws-native' = `wss://host:port/shamir/v1`, listener
 * `ws/tls_exporter`, no Origin. 'tcp-plain' = TCP listener `kind: tcp,
 * profile: plain` — channel binding `{ TCP, 0x00 }` with the zero exporter,
 * no TLS (any `tls` option throws), refused client-side for a non-loopback
 * host before a socket is opened (same rule as the Rust `connect_plain`);
 * the server binds plain TCP on loopback only. 'tcp', 'tcp-plain' and
 * 'ws-native' are Node only and (for the first and last) use the real TLS
 * exporter; `origin` is ignored for them. 'webtransport' = the browser profile
 * of a QUIC listener (`kind: quic, profile: tls_no_export`, WebTransport over
 * HTTP/3, path `/shamir/v1/browser`, `Origin` required); it needs a
 * `WebTransport` implementation, which browsers have.
 */
export type SessionTransport = 'ws-browser' | 'webtransport' | 'tcp' | 'tcp-plain' | 'ws-native';

/** The reading side of a stream, as far as the client uses it. */
export interface ReadableStreamLike<T> {
  getReader(): {
    read(): Promise<{ done: boolean; value?: T }>;
    cancel(reason?: unknown): Promise<void>;
  };
}

/** The one bidirectional stream of a WebTransport session. */
export interface WebTransportStreamLike {
  readonly readable: ReadableStreamLike<Uint8Array>;
  readonly writable: {
    getWriter(): {
      readonly ready: Promise<unknown>;
      write(chunk: Uint8Array): Promise<void>;
      close(): Promise<void>;
    };
  };
}

/** What the client uses of a WebTransport session; the DOM `WebTransport` fits. */
export interface WebTransportLike {
  readonly ready: Promise<unknown>;
  readonly closed: Promise<unknown>;
  createBidirectionalStream(): Promise<WebTransportStreamLike>;
  close(info?: { closeCode?: number; reason?: string }): void;
  readonly incomingBidirectionalStreams?: ReadableStreamLike<unknown>;
  readonly incomingUnidirectionalStreams?: ReadableStreamLike<unknown>;
  readonly datagrams?: { readonly readable: ReadableStreamLike<unknown> };
}

/** A certificate the browser trusts by its hash instead of its CA. */
export interface WebTransportHash {
  algorithm: 'sha-256';
  value: Uint8Array;
}

/** The arguments the client passes to a WebTransport constructor. */
export interface WebTransportInit {
  allowPooling?: boolean;
  requireUnreliable?: boolean;
  serverCertificateHashes?: WebTransportHash[];
}

export type WebTransportConstructor = new (url: string, options?: WebTransportInit) => WebTransportLike;

/** Options of `transport: 'webtransport'`; refused with any other transport. */
export interface WebTransportOptions {
  /**
   * SHA-256 of the DER server certificate(s), for a certificate no CA of the
   * browser vouches for. The browser limits which certificates it accepts
   * this way (ECDSA, validity under two weeks).
   */
  serverCertificateHashes?: readonly WebTransportHash[];
  /** Used instead of the global `WebTransport`. */
  implementation?: WebTransportConstructor;
}

/**
 * Connection parameters (mirrors the napi `ConnectOptions`).
 *
 * The server's Ed25519 identity is verified in every session handshake:
 * pass `trustedPin` (captured on a previous connection via
 * `ShamirClient.trustedPin()`) to pin it; a mismatch throws
 * `ServerIdentityChangedError` and no session is established. No unknown
 * server is trusted by default: without a pin the login throws
 * `UnknownServerError` (it carries the presented pin) unless
 * `acceptNewHost: true` asks for trust-on-first-use.
 */
export interface ConnectOptions {
  host: string;
  port: number;
  username: string;
  password: string;
  /**
   * Pinned `SHA256(server_pub_key)` (32 bytes) from a previous connection.
   * When set, the server's Ed25519 identity is verified against it during the
   * handshake (before the session is returned); a mismatch throws
   * `ServerIdentityChangedError`. Capture the pin on first contact via
   * `ShamirClient.trustedPin()`.
   */
  trustedPin?: Uint8Array;
  /**
   * Session audience bound into the activation transcript. Defaults to
   * `'shamir-db'` (SESSION_AUDIENCE); must match the server's
   * `SessionSettings.audience`.
   */
  audience?: string;
  /**
   * Trust-on-first-use (default `false`): with no `trustedPin`, accept the
   * server that answers and expose its pin via `ShamirClient.trustedPin()`
   * for persistence. Otherwise the login stops with `UnknownServerError`
   * before any password-derived byte is sent.
   */
  acceptNewHost?: boolean;
  /** Transport; see {@link SessionTransport}. */
  transport?: SessionTransport;
  /**
   * TLS options. `ca`: PEM CA certificate(s) trusted for the server
   * certificate, used by 'tcp', 'ws-native' and, in Node, 'ws-browser' (a
   * browser and 'tcp-plain' refuse it). In Node on 'ws-browser',
   * `rejectUnauthorized: false` is refused unless the host is loopback.
   * Trust = `rejectUnauthorized`
   * (default true) plus `ca`; on top of that, every session handshake
   * verifies the server's Ed25519 `identity_sig` and the optional
   * `trustedPin` above — a mismatch throws `ServerIdentityChangedError`.
   */
  tls?: { rejectUnauthorized?: boolean; ca?: string | Uint8Array };
  /** Only with `transport: 'webtransport'`. */
  webTransport?: WebTransportOptions;
  /**
   * Origin header sent on the WS upgrade. The server's browser endpoint
   * REQUIRES an Origin in its allowlist (browser.rs §9). Defaults to the
   * page origin in a browser, else `https://${host}`.
   */
  origin?: string;
  /**
   * Per-request deadline in ms (Finding 2.2). A pending request that gets no
   * server response within this budget rejects with a {@link ShamirTimeoutError}
   * instead of hanging forever. Unset: {@link DEFAULT_REQUEST_TIMEOUT_MS}, but
   * none for a long operation the server runs to completion (index create or
   * rename, table rename, schema change, migration start, apply and commit,
   * history purge, function and validator compilation). A value set here
   * applies to every request; `0` disables the deadline.
   */
  requestTimeoutMs?: number;
  /**
   * Deadline in ms for the initial connection attempt (Finding 2.2). Defaults
   * to {@link DEFAULT_CONNECT_TIMEOUT_MS}. Pass `0` to disable.
   */
  connectTimeoutMs?: number;
  /**
   * Deadline in ms for the whole login, dial and handshake: rejects with a
   * {@link ShamirTimeoutError} of phase `'handshake'`. Defaults to
   * {@link DEFAULT_HANDSHAKE_TIMEOUT_MS}. Pass `0` to disable.
   */
  handshakeTimeoutMs?: number;
}
export type ScramConnectOptions = ConnectOptions;

/**
 * Connection parameters for {@link ShamirClient.connectLocal} — local IPC
 * transport (Unix domain socket / Windows Named Pipe), spec
 * TRANSPORT_UNIX.md. No TLS, no `host`/`port`/`tls`/`origin` — the OS-level
 * access boundary (file permissions / DACL, enforced server-side) replaces
 * transport encryption. Node-only: there is no browser equivalent (a
 * browser sandbox has no filesystem/pipe access).
 */
export interface ConnectLocalOptions {
  /**
   * Raw platform endpoint: an absolute Unix socket path or a `\\.\pipe\name`
   * Windows pipe. Validity is platform-specific; no logical-name resolution
   * or prefixing occurs.
   */
  addr: string;
  username: string;
  password: string;
  /** Pinned `SHA256(server_pub_key)`; see {@link ConnectOptions.trustedPin}. */
  trustedPin?: Uint8Array;
  /** Session audience; see {@link ConnectOptions.audience}. */
  audience?: string;
  /** Trust-on-first-use; see {@link ConnectOptions.acceptNewHost}. */
  acceptNewHost?: boolean;
  /**
   * Per-request deadline in ms — see {@link ConnectOptions.requestTimeoutMs}.
   */
  requestTimeoutMs?: number;
  /**
   * Deadline in ms for the initial connection attempt — see
   * {@link ConnectOptions.connectTimeoutMs}.
   */
  connectTimeoutMs?: number;
  /** See {@link ConnectOptions.handshakeTimeoutMs}. */
  handshakeTimeoutMs?: number;
}

/**
 * Default per-request deadline. Chosen comfortably above the server's default
 * `max_execution_time_secs` (30 s) so a legitimately slow `Execute` is bounded
 * by the SERVER, and this client timer only fires for genuinely stuck ops
 * (`Ping`, `TxCommit`, a lost response id) — see Finding 2.2.
 */
export const DEFAULT_REQUEST_TIMEOUT_MS = 35_000;

/** Default deadline for the initial connection attempt. */
export const DEFAULT_CONNECT_TIMEOUT_MS = 10_000;

/** Default deadline for the whole login, dial included. */
export const DEFAULT_HANDSHAKE_TIMEOUT_MS = 30_000;
