/**
 * The options of every way to connect and reconnect; re-exported by
 * `wrapper.d.ts`.
 */

/**
 * Connection parameters.
 *
 * Deadlines, here and in every other options type: `0` is no deadline. Omitted,
 * `connectTimeoutMs` is 10000, `handshakeTimeoutMs` 30000 and
 * `requestTimeoutMs` 35000, except that a long operation the server runs to
 * completion (index create or rename, table rename, schema change, application-schema
 * migration apply, history purge, function and validator compilation)
 * has no deadline unless `requestTimeoutMs` is set.
 */
export interface ConnectOptions {
  host: string;
  port: number;
  serverName: string;
  username: string;
  /** The owned native password buffer is zeroized on drop, not JS copies. */
  password: string;
  acceptNewHost?: boolean;
  trustedPin?: Buffer;
  /** Deadline (ms) for the TCP connect attempt. */
  connectTimeoutMs?: number;
  /**
   * Deadline (ms) for the WHOLE connect: DNS resolution, TCP, TLS and
   * SCRAM.
   */
  handshakeTimeoutMs?: number;
  /** Deadline (ms) for each request/response call, from the moment the call starts. */
  requestTimeoutMs?: number;
}

/**
 * Plain-TCP connection parameters. Only loopback hosts are accepted.
 */
export interface ConnectPlainOptions {
  host: string;
  port: number;
  username: string;
  /** A JavaScript string cannot be wiped by the library; only the native copy is zeroized. */
  password: string;
  acceptNewHost?: boolean;
  trustedPin?: Buffer;
  connectTimeoutMs?: number;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/** Local-socket connection parameters. */
export interface ConnectLocalOptions {
  /** Unix socket path, or a Windows named pipe such as `\\.\pipe\name`. */
  addr: string;
  username: string;
  /** A JavaScript string cannot be wiped by the library; only the native copy is zeroized. */
  password: string;
  acceptNewHost?: boolean;
  trustedPin?: Buffer;
  connectTimeoutMs?: number;
  /** Deadline (ms) for the whole connect handshake. */
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/**
 * Key-login parameters (`connectKey` / `connectKeyWs` / `connectKeyQuic`): an
 * enrolled Ed25519 key replaces the password. Nothing is signed before the server proves the
 * pinned identity.
 */
export interface ConnectKeyOptions {
  host: string;
  port: number;
  serverName: string;
  username: string;
  /** Id of the enrolled key. */
  kid: string;
  /**
   * Ed25519 private key seed (32 bytes); or give `publicKey` and `sign`
   * instead. A JavaScript Buffer cannot be wiped by the library; only the
   * native copy is zeroized.
   */
  privateKey?: Buffer;
  /** Public key of a signer the caller holds, exactly 32 bytes. */
  publicKey?: Uint8Array;
  /**
   * The 64-byte Ed25519 signature of the bytes it is given, verified against
   * `publicKey` before it is sent. An error of it is the `cause` of the
   * rejection; silence ends at `handshakeTimeoutMs`.
   */
  sign?: (message: Buffer) => Uint8Array | Promise<Uint8Array>;
  /** Required server public-key pin (32 bytes). */
  trustedPin: Buffer;
  /** Listener authority the server configures; defaults to `host:port` as dialled. */
  authority?: string;
  connectTimeoutMs?: number;
  /** Deadline (ms) for the whole login, DNS included. */
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/** Key login over plain TCP; loopback hosts only, no `serverName`. */
export type ConnectKeyPlainOptions = Omit<ConnectKeyOptions, 'serverName'>;

/** Key login over local IPC (Unix socket / Windows named pipe). */
export interface ConnectKeyLocalOptions
  extends Omit<ConnectKeyOptions, 'host' | 'port' | 'serverName' | 'authority'> {
  /** Unix socket path, or a Windows named pipe such as `\\.\pipe\name`. */
  addr: string;
  /** Listener address exactly as the server configures it; defaults to `addr`. */
  authority?: string;
}

/**
 * Reconnect parameters (`reconnect` / `reconnectWs` / `reconnectQuic`). The new
 * connection must have the same channel binding as the session: TLS TCP, the
 * native WebSocket and QUIC are interchangeable; plain TCP and TLS are not.
 */
export interface ReconnectOptions {
  host: string;
  port: number;
  serverName: string;
  connectTimeoutMs?: number;
  /** Deadline (ms) for the whole reconnect, DNS included. */
  handshakeTimeoutMs?: number;
  /** Defaults to the value of the session being continued. */
  requestTimeoutMs?: number;
}

/** Reconnect over plain loopback TCP. */
export type ReconnectPlainOptions = Omit<ReconnectOptions, 'serverName'>;

/** Reconnect over local IPC. */
export interface ReconnectLocalOptions
  extends Omit<ReconnectOptions, 'host' | 'port' | 'serverName'> {
  /** Unix socket path, or a Windows named pipe such as `\\.\pipe\name`. */
  addr: string;
}

/**
 * Browser-profile WebSocket session parameters (`connectWsBrowser`): SCRAM
 * over a `kind: ws` listener with profile `tls_no_export`, path
 * `/shamir/v1/browser`, channel binding 0x02. The listener refuses upgrades
 * whose `Origin` is not allowlisted.
 */
export interface ConnectWsBrowserOptions {
  host: string;
  port: number;
  serverName: string;
  /** `Origin` header of the upgrade; empty string omits it and is refused by the listener. */
  origin: string;
  username: string;
  /** A JavaScript string cannot be wiped by the library; only the native copy is zeroized. */
  password: string;
  acceptNewHost?: boolean;
  trustedPin?: Buffer;
  /** Extra CA certificate (PEM) to trust for the certificate check; default is the bundled WebPKI roots. */
  caPem?: string;
  connectTimeoutMs?: number;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/** Key login over the browser-profile listener. */
export interface ConnectKeyWsBrowserOptions extends ConnectKeyOptions {
  origin: string;
  caPem?: string;
}

/** Reconnect of a browser-profile session; the `Origin` of the session is sent. */
export interface ReconnectWsBrowserOptions extends ReconnectOptions {
  caPem?: string;
}
