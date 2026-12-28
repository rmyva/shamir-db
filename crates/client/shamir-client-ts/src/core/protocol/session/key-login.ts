/**
 * Key login (primary login with an Ed25519 credential key): dial, hello →
 * challenge → proofs → grant.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Platform } from '../../support/platform.js';
import { WsFramer } from '../framing.js';
import { normalizeUsername, negotiateQueryVersion } from '../scram.js';
import { withConnectTimeout, withHandshakeTimeout } from '../../client/api/internals.js';
import { DEFAULT_CONNECT_TIMEOUT_MS } from '../../types/connection.js';
import type { SessionTransport, WebTransportOptions } from '../../types/connection.js';
import { ipcBinding } from './binding.js';
import { ServerIdentityChangedError } from '../../support/errors.js';
import {
  SESSION_AUDIENCE,
  bindingProfileFor,
} from '../../../session-wire/transcript.js';
import {
  CREDENTIAL_ALGORITHM_ED25519,
  Ed25519Keypair,
  createEd25519HolderSigner,
  type Ed25519KeyHandle,
} from '../../../session-wire/credential.js';
import {
  type KeyLoginChallengeFrame,
  type KeyLoginHello,
  type VerifiedKeyLoginChallenge,
  decodeKeyLoginChallengeFrame,
  decodeKeyLoginGrantFrame,
  encodeKeyLoginHello,
  encodeKeyLoginProofsFrame,
  signKeyLoginProofs,
  verifyKeyLoginChallenge,
  verifyKeyLoginGrant,
} from '../../../session-wire/key_login.js';
import { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';
import type { SessionLink } from './endpoint.js';
import type { SessionOpened } from './opened.js';
import {
  dialEndpoint,
  endpointFromOptions,
  raiseFrameLimit,
  requireServerPin,
  webOriginOf,
} from './open.js';

/**
 * Canonical `host:port` authority as the server expects it in
 * `SessionSettings.canonical_authorities`: lowercase host, IPv6 literals
 * stripped of surrounding brackets and re-wrapped in `[...]` when the host
 * contains a colon.
 */
export function canonicalAuthorityFor(host: string, port: number): string {
  let h = host.toLowerCase();
  if (h.startsWith('[') && h.endsWith(']')) h = h.slice(1, -1);
  if (h.includes(':')) h = `[${h}]`;
  return `${h}:${port}`;
}

/** Options for {@link openKeyLoginSession} (over an already-open link). */
export interface KeyLoginOpenOptions {
  username: string;
  kid: string;
  /** The user's stored credential key handle (Ed25519). */
  credentialKey: Ed25519KeyHandle;
  /**
   * Authority the client dialled, e.g. "shamir.test:443": the listener must
   * answer to it (defaults via {@link canonicalAuthorityFor}).
   */
  canonicalAuthority?: string;
  /** Transcript origin (web origin; browser profiles only). */
  origin?: string;
  /** Session audience; defaults to SESSION_AUDIENCE ('shamir-db'). */
  audience?: string;
  /** `SHA256(server_pub_key)`; required, key login never trusts on first use. */
  trustedPin: Uint8Array;
  /** Override the wall-clock now (ns) used for expiry checks. */
  nowNs?: bigint;
}

/** Dial + key-login options (see {@link ConnectOptions} for shared fields). */
export interface KeyLoginConnectOptions extends KeyLoginOpenOptions {
  host: string;
  port: number;
  transport?: SessionTransport;
  tls?: { rejectUnauthorized?: boolean; ca?: string | Uint8Array };
  webTransport?: WebTransportOptions;
  /**
   * Origin header / transcript origin. For browser profiles it defaults to the
   * page origin in a browser, else `https://${host}`; ignored for native
   * transports.
   */
  origin?: string;
  connectTimeoutMs?: number;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/** Key login over local IPC (Unix socket / Named Pipe); Node-only. */
export interface KeyLoginLocalOptions extends KeyLoginOpenOptions {
  /** Raw platform IPC endpoint; see ConnectLocalOptions.addr. It is also the default authority. */
  addr: string;
  connectTimeoutMs?: number;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

/**
 * Run the key-login exchange (hello → challenge → proofs → grant) over an
 * already-open link and return the opened session. Challenge verification
 * (pin, signature, expiry) happens BEFORE any signing. Closes the framer and
 * rethrows on any failure; no secret bytes ever reach error messages.
 */
export async function openKeyLoginSession(
  platform: Platform,
  link: SessionLink,
  options: KeyLoginOpenOptions,
): Promise<SessionOpened> {
  const framer = new WsFramer(link.socket);
  try {
    const trustedPin = requireServerPin(options.trustedPin, 'key login');
    const canonicalAuthority = options.canonicalAuthority ?? '';
    // Ephemeral session signing key; the holder signer wraps the same handle.
    const sessionKey = Ed25519Keypair.generate(platform.randomBytes);
    const normalizedUser = normalizeUsername(options.username);
    const clientNonce = platform.randomBytes(32);
    const audience = options.audience ?? SESSION_AUDIENCE;
    const hello: KeyLoginHello = {
      username: normalizedUser,
      kid: options.kid,
      algorithm: CREDENTIAL_ALGORITHM_ED25519,
      clientNonce,
      audience,
      sessionSigningKey: sessionKey.publicKey,
    };
    framer.send(encodeKeyLoginHello(hello, canonicalAuthority));
    const challengeFrame: KeyLoginChallengeFrame = decodeKeyLoginChallengeFrame(
      await framer.recvLoginReply('before the challenge'),
    );
    const profile = bindingProfileFor(link.binding);
    // Pin / rotation-chain / signature / expiry verification BEFORE any signing.
    const verified: VerifiedKeyLoginChallenge = verifyKeyLoginChallenge(platform, hello, challengeFrame, {
      canonicalAuthority,
      origin: options.origin,
      binding: profile,
      trustedPin,
      nowNs: options.nowNs,
    });
    // A signed rotation is not taken silently: the caller decides, as with
    // password login. Nothing is signed before that.
    if (!platform.timingSafeEqual(verified.serverPin, trustedPin)) {
      const transitionUntilNs = challengeFrame.challenge.challengeRotation?.transitionUntilNs;
      throw new ServerIdentityChangedError(
        'pin_mismatch',
        'server identity rotation pending',
        verified.serverPin,
        transitionUntilNs === undefined
          ? undefined
          : { previousPin: trustedPin, newPin: verified.serverPin, transitionUntilNs },
      );
    }
    // The server is verified; the grant carries the dictionaries.
    raiseFrameLimit(framer, link.socket);
    const proofs = await signKeyLoginProofs(platform, verified, hello, options.credentialKey, sessionKey);
    framer.send(encodeKeyLoginProofsFrame({ challengeId: challengeFrame.challenge.challengeId, proofs }));
    const grantFrame = decodeKeyLoginGrantFrame(await framer.recvLoginReply('after the proof'));
    verifyKeyLoginGrant(platform, { hello, verified, grantFrame });
    const session = grantFrame.session;
    const dictionaries = new DictionaryCache();
    dictionaries.applySnapshots(session.dictionaries);
    const holder = createEd25519HolderSigner(sessionKey);
    return {
      framer,
      handle: session.handle,
      generation: session.generation,
      generationNonce: session.generationNonce,
      connectionNonce: session.connectionNonce,
      holder,
      internalIdentity: session.internalIdentity,
      serverPubKey: verified.serverIdentityKey,
      expiresAtNs: session.expiresAtNs,
      serverQueryVersion: negotiateQueryVersion(
        session.serverQueryVersionMin,
        session.serverQueryVersion,
      ),
      normalizedUser,
      binding: link.binding,
      trustedPin: verified.serverPin,
      dictionaries,
      audience,
      ...(options.origin === undefined ? {} : { origin: options.origin }),
      serverIdentityVersion: verified.serverIdentityVersion,
    };
  } catch (e) {
    await framer.close();
    throw e;
  }
}

/**
 * Dial the selected transport (local IPC for `addr` options) and run the
 * key-login exchange.
 */
export async function openKeyLoginConnect(
  platform: Platform,
  opts: KeyLoginConnectOptions | KeyLoginLocalOptions,
): Promise<SessionOpened> {
  const trustedPin = requireServerPin(opts.trustedPin, 'key login');
  if ('addr' in opts) return openKeyLoginLocal(platform, opts);
  const endpoint = endpointFromOptions(opts);
  return withHandshakeTimeout(opts.handshakeTimeoutMs, async (dialed) => {
    const link = await dialEndpoint(platform, endpoint, opts.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS);
    dialed(link.socket);
    const origin = webOriginOf(endpoint);
    return openKeyLoginSession(platform, link, {
      username: opts.username,
      kid: opts.kid,
      credentialKey: opts.credentialKey,
      canonicalAuthority: opts.canonicalAuthority ?? canonicalAuthorityFor(opts.host, opts.port),
      origin,
      audience: opts.audience,
      trustedPin,
      nowNs: opts.nowNs,
    });
  });
}

/** Local-IPC key login: no TLS, no origin, the endpoint is the authority. */
async function openKeyLoginLocal(
  platform: Platform,
  opts: KeyLoginLocalOptions,
): Promise<SessionOpened> {
  if (!platform.openIpcSocket) {
    throw new Error(
      'connectLocalWithKey: this Platform does not implement openIpcSocket ' +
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
    return openKeyLoginSession(platform, { socket, binding: ipcBinding() }, {
      username: opts.username,
      kid: opts.kid,
      credentialKey: opts.credentialKey,
      canonicalAuthority: opts.canonicalAuthority ?? opts.addr,
      audience: opts.audience,
      trustedPin: opts.trustedPin,
      nowNs: opts.nowNs,
    });
  });
}
