/**
 * Test peer for session-level tests: a scripted fake server socket plus a
 * real ShamirClient bootstrapped through the reconnect flow with real
 * (node:crypto) hashing and @noble Ed25519 signatures. Not a test file —
 * imported by tests.
 */

import { createHash, createHmac, randomBytes as nodeRandomBytes, timingSafeEqual as nodeTimingSafeEqual } from 'node:crypto';
import { EventEmitter } from 'node:events';
import type { Socket as NetSocket } from 'node:net';
import type { Socket, Platform, Argon2Params } from '../../../core/support/platform.js';
import { ShamirClient } from '../../../core/client/client.js';
import {
  SessionHandle,
  decodeProofRequestFrame,
  frameVerifyProof,
  type ProofRequestFrame,
} from '../../../session-wire/proof.js';
import {
  Ed25519Keypair,
  createMacHolderSigner,
  ed25519PublicKeyFromSeed,
  ed25519Sign,
  type HolderSigner,
} from '../../../session-wire/credential.js';
import {
  buildReconnectChallengeTranscript,
  decodeReconnectChallengeFrame,
  decodeReconnectGrantFrame,
  decodeReconnectProofFrame,
  decodeReconnectRequest,
  encodeReconnectChallengeFrame,
  encodeReconnectGrantFrame,
  type ReconnectChallenge,
} from '../../../session-wire/reconnect.js';
import type { DictionarySnapshot } from '../../../core/support/dictionary/dictionary-cache.js';
import { NodeIpcSocket } from '../../../platform/node.js';
import { dialWebTransport } from '../../../platform/connect/webtransport/dial.js';
import type { WebTransportConstructor } from '../../../core/types/connection.js';

// ── fake socket ──────────────────────────────────────────────────────────────

/** Scripted peer socket: records sends, frames pushes, queues pre-registration. */
export class FakePeerSocket implements Socket {
  /** Raw bytes handed to send (4-byte BE length prefix + body). */
  readonly sent: Uint8Array[] = [];
  /** Unprefixed bodies in send order. */
  readonly bodySent: Uint8Array[] = [];
  closeCount = 0;
  closed = false;
  /** Replaceable scripted-peer hook, called after recording each send. */
  onSend: (body: Uint8Array) => void = () => undefined;
  messageHandler: (data: Uint8Array) => void = () => undefined;
  #closeHandler: (err?: Error) => void = () => undefined;
  #messageHandlerSet = false;
  #queue: Uint8Array[] = [];

  send(data: Uint8Array): void {
    if (this.closed) throw new Error('connection closed');
    this.sent.push(data);
    if (data.length < 4) throw new Error('frame shorter than the 4-byte length prefix');
    const declared = ((data[0]! << 24) | (data[1]! << 16) | (data[2]! << 8) | data[3]!) >>> 0;
    if (declared !== data.length - 4) {
      throw new Error(`declared frame length ${declared} != body ${data.length - 4}`);
    }
    const body = data.slice(4);
    this.bodySent.push(body);
    this.onSend(body);
  }

  onMessage(handler: (data: Uint8Array) => void): void {
    this.messageHandler = handler;
    this.#messageHandlerSet = true;
    for (const frame of this.#queue.splice(0)) handler(frame);
  }

  onClose(handler: (err?: Error) => void): void {
    this.#closeHandler = handler;
  }

  close(): Promise<void> {
    this.closeCount += 1;
    this.closed = true;
    this.#closeHandler();
    return Promise.resolve();
  }

  /** Deliver a length-prefixed frame; queued until onMessage registration. */
  pushFrame(body: Uint8Array): void {
    const out = new Uint8Array(4 + body.length);
    const len = body.length >>> 0;
    out[0] = (len >>> 24) & 0xff;
    out[1] = (len >>> 16) & 0xff;
    out[2] = (len >>> 8) & 0xff;
    out[3] = len & 0xff;
    out.set(body, 4);
    if (this.#messageHandlerSet) this.messageHandler(out);
    else this.#queue.push(out);
  }
}

// ── the real local-IPC socket ────────────────────────────────────────────────

/**
 * `NodeIpcSocket` over a scripted peer. A frame reaches it the moment the peer
 * answers, so the reader's limit of that moment applies to it.
 */
export function ipcSocketOver(peer: Socket): NodeIpcSocket {
  const net = new EventEmitter();
  let attached = false;
  const end = (): void => { net.emit('close'); };
  Object.assign(net, {
    write: (data: Uint8Array): boolean => {
      // Attach on the first write: the reader above the socket is listening.
      if (!attached) {
        attached = true;
        peer.onMessage((frame) => net.emit('data', Buffer.from(frame)));
      }
      peer.send(new Uint8Array(data));
      return true;
    },
    end,
    destroy: end,
  });
  return new NodeIpcSocket(net as unknown as NetSocket);
}

/** Dictionary snapshots that put a grant well above the 4 KiB pre-login limit. */
export function largeDictionaries(): DictionarySnapshot[] {
  return [{
    database: 'default',
    repo: 'main',
    incarnation: new Uint8Array(16).fill(0xab),
    watermark: 400n,
    complete: true,
    entries: Array.from({ length: 400 }, (_, i): [bigint, string] => [BigInt(i + 1), `field_name_${i}_padding`]),
  }];
}

// ── utilities ────────────────────────────────────────────────────────────────

/** Poll `predicate` until true or `timeoutMs`; throws with `label` on timeout. */
export function waitFor(
  predicate: () => boolean,
  timeoutMs = 2000,
  label = 'condition',
): Promise<void> {
  if (predicate()) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const tick = (): void => {
      if (predicate()) { resolve(); return; }
      if (Date.now() - started > timeoutMs) {
        reject(new Error(`waitFor: ${label} not satisfied within ${timeoutMs}ms`));
        return;
      }
      setTimeout(tick, 5);
    };
    tick();
  });
}

/** Real-crypto test platform (node:crypto + deterministic argon2id stand-in). */
export function testPlatform(socket: Socket, overrides?: Partial<Platform> & { ipc?: boolean }): Platform {
  const sha256 = (data: Uint8Array): Uint8Array =>
    new Uint8Array(createHash('sha256').update(data).digest());
  const hmacSha256 = (key: Uint8Array, data: Uint8Array): Uint8Array =>
    new Uint8Array(createHmac('sha256', key).update(data).digest());
  const platform: Platform = {
    hmacSha256,
    sha256,
    randomBytes: (n: number) => new Uint8Array(nodeRandomBytes(n)),
    timingSafeEqual: (a, b) => {
      if (a.length !== b.length) return false;
      return nodeTimingSafeEqual(Buffer.from(a), Buffer.from(b));
    },
    argon2id: (async (password: Uint8Array, salt: Uint8Array, p: Argon2Params): Promise<Uint8Array> => {
      const tag = Uint8Array.of(p.memoryKb & 0xff, (p.memoryKb >>> 8) & 0xff, p.time & 0xff, p.parallelism & 0xff);
      const cat = new Uint8Array(password.length + salt.length + tag.length);
      cat.set(password, 0);
      cat.set(salt, password.length);
      cat.set(tag, password.length + salt.length);
      return sha256(cat);
    }) as Platform['argon2id'],
    openSocket: async () => socket,
    ...(overrides?.ipc ? { openIpcSocket: async () => socket } : {}),
    ...(overrides ?? {}),
  };
  return platform;
}

// ── fake session client ──────────────────────────────────────────────────────

export interface FakeClientOptions {
  serverSeed?: Uint8Array;
  internalIdentity?: Uint8Array;
  initialHandle?: SessionHandle;
  initialGeneration?: bigint;
  holderKind?: 'mac' | 'ed25519';
  holder?: HolderSigner;
  serverQueryVersion?: number;
  /** Smallest announced major; `null` writes a legacy scalar slot. Default 1. */
  serverQueryVersionMin?: number | null;
  /** Largest announced major; default `serverQueryVersion ?? 5`. */
  serverQueryVersionMax?: number;
  expiresAtNs?: bigint;
  dictionaries?: DictionarySnapshot[];
  requestTimeoutMs?: number;
  /** Connect without a deadline of the caller. */
  defaultRequestTimeout?: true;
  transport?: 'ws-browser' | 'ipc';
  /** Carry the session over `webtransport`: the fake implementation in front of the peer. */
  webTransport?: (peer: FakePeerSocket) => WebTransportConstructor;
  platformOverrides?: Partial<Platform>;
  normalizedUser?: string;
}

export interface FakeClientSession {
  client: ShamirClient;
  socket: FakePeerSocket;
  platform: Platform;
  holder: HolderSigner;
  holderVerify: (frame: ProofRequestFrame) => boolean;
  initialHandle: SessionHandle;
  initialGeneration: bigint;
  challenge: ReconnectChallenge;
  grant: import('../../../session-wire/session.js').SessionGrant;
  requestFrames: () => ProofRequestFrame[];
}

/**
 * Bootstrap a real ShamirClient over a FakePeerSocket using the reconnect
 * flow: the scripted peer answers the reconnect request with a signed
 * challenge and a grant (real Ed25519 / SHA-256 throughout).
 */
export async function openFakeSessionClient(opts: FakeClientOptions = {}): Promise<FakeClientSession> {
  const serverSeed = opts.serverSeed ?? new Uint8Array(32).fill(0x39);
  const internalIdentity = opts.internalIdentity ?? new Uint8Array(32).fill(0x63);
  const initialHandle = opts.initialHandle ?? SessionHandle.fromBytes(new Uint8Array(32).fill(0x62));
  const initialGeneration = opts.initialGeneration ?? 1n;
  // The supplied scalar is announced as-is: clamping it here would rewrite a
  // legacy test peer into a modern one (a supplied 4 must stay a 4 so a
  // scalar-only grant refuses, and `serverQueryVersionMax` still wins).
  const serverQueryVersion = opts.serverQueryVersionMax ?? opts.serverQueryVersion ?? 5;
  const serverQueryVersionMin = 'serverQueryVersionMin' in opts ? opts.serverQueryVersionMin ?? null : 1;
  const expiresAtNs = opts.expiresAtNs ?? BigInt(Date.now()) * 1_000_000n + 3600n * 1_000_000_000n;
  const dictionaries = opts.dictionaries ?? [];
  const transport = opts.transport ?? 'ws-browser';

  const socket = new FakePeerSocket();
  const platform = testPlatform(socket, {
    ...(opts.webTransport ? { openWebTransport: dialWebTransport } : {}),
    ...(opts.platformOverrides ?? {}),
    ...(transport === 'ipc' ? { ipc: true } : {}),
  });

  const holder = opts.holder ?? (
    opts.holderKind === 'ed25519'
      ? new Ed25519HolderSignerWrapper(Ed25519Keypair.fromSeed(new Uint8Array(32).fill(0x51)))
      : createMacHolderSigner(platform, new Uint8Array(32).fill(0x51))
  );

  let challenge: ReconnectChallenge | undefined;
  let grant: import('../../../session-wire/session.js').SessionGrant | undefined;
  let sends = 0;

  socket.onSend = (body: Uint8Array): void => {
    sends += 1;
    if (sends === 1) {
      const request = decodeReconnectRequest(body);
      const c: ReconnectChallenge = {
        handleDigest: initialHandle.digest(platform),
        generation: initialGeneration,
        generationNonce: new Uint8Array(32).fill(0x64),
        clientNonce: request.clientNonce,
        serverNonce: new Uint8Array(32).fill(0x21),
        newConnectionNonce: new Uint8Array(32).fill(0x65),
        audience: request.audience,
        ...(request.origin === undefined ? {} : { origin: request.origin }),
        listenerProfile: request.listenerProfile,
        transportKind: request.transportKind,
        bindingMode: request.bindingMode,
        tlsExporterOrZeros: request.tlsExporterOrZeros,
        serverIdentityKey: ed25519PublicKeyFromSeed(serverSeed),
        serverIdentityVersion: request.serverIdentityVersion,
        expiresAtNs: BigInt(Date.now()) * 1_000_000n + 600n * 1_000_000_000n,
        challengeSig: new Uint8Array(64),
      };
      c.challengeSig = ed25519Sign(buildReconnectChallengeTranscript(c), serverSeed);
      challenge = c;
      socket.pushFrame(encodeReconnectChallengeFrame(c));
      return;
    }
    if (sends === 2) {
      // Validate the client's proof frame; an invalid proof leaves the peer
      // silent so the test fails on the timeout instead.
      try {
        decodeReconnectProofFrame(body);
      } catch {
        return;
      }
      const g: import('../../../session-wire/session.js').SessionGrant = {
        internalIdentity,
        handle: SessionHandle.fromBytes(new Uint8Array(32).fill(0x66)),
        generation: initialGeneration + 1n,
        generationNonce: new Uint8Array(32).fill(0x67),
        connectionNonce: challenge!.newConnectionNonce,
        expiresAtNs,
        serverQueryVersion,
        serverQueryVersionMin,
        dictionaries,
      };
      grant = g;
      socket.pushFrame(encodeReconnectGrantFrame({ session: g }));
    }
  };

  const common = {
    handle: initialHandle,
    holder,
    trustedPin: platform.sha256(ed25519PublicKeyFromSeed(serverSeed)),
    internalIdentity,
    requestTimeoutMs: opts.defaultRequestTimeout ? undefined : opts.requestTimeoutMs ?? 250,
    ...(opts.normalizedUser === undefined ? {} : { normalizedUser: opts.normalizedUser }),
  };
  const client = transport === 'ipc'
    ? await ShamirClient.reconnectLocal(platform, { ...common, addr: '\\\\.\\pipe\\shamir-test' })
    : await ShamirClient.reconnect(platform, {
      ...common,
      host: 'shamir.test',
      port: 443,
      ...(opts.webTransport
        ? { transport: 'webtransport' as const, webTransport: { implementation: opts.webTransport(socket) } }
        : {}),
    });
  // Kept for a resume, so `close` only closes: this peer answers no logout.
  client.reconnectState();

  const verifier = holder.kind === 1
    ? { kind: 1 as const, publicKey: (holder as unknown as { publicKey: Uint8Array }).publicKey }
    : { kind: 2 as const, key: new Uint8Array(32).fill(0x51) };

  return {
    client,
    socket,
    platform,
    holder,
    holderVerify: (frame: ProofRequestFrame) => frameVerifyProof(platform, frame, verifier),
    initialHandle,
    initialGeneration,
    challenge: challenge!,
    grant: grant!,
    requestFrames: () => socket.bodySent.slice(2).map(decodeProofRequestFrame),
  };
}

/** Local wrapper so the ed25519 holder keeps its publicKey for verification. */
class Ed25519HolderSignerWrapper {
  readonly kind = 1 as const;
  readonly synchronous = true;
  readonly publicKey: Uint8Array;
  readonly #key: Ed25519Keypair;
  constructor(key: Ed25519Keypair) {
    this.#key = key;
    this.publicKey = key.publicKey;
  }
  prove(transcript: Uint8Array): Uint8Array {
    return this.#key.sign(transcript);
  }
}

// Re-export the challenge decoders so tests can validate pushed frames too.
export { decodeReconnectChallengeFrame, decodeReconnectGrantFrame, decodeReconnectRequest };
