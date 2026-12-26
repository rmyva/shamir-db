/**
 * NodePlatform — thin Node.js adapter (~70 lines).
 *
 * Wraps:
 *   - node:crypto   → hmacSha256 / sha256 / randomBytes / timingSafeEqual
 *   - argon2-browser's WASM → argon2id (`./connect/argon2-node.ts`)
 *   - ws            → openSocket
 *
 * `openIpcSocket` (below `NodePlatform`) is a Node-only ADDITION to this
 * file, not part of the `Platform` interface — local IPC (Unix domain
 * socket / Windows Named Pipe) has no browser equivalent at all, so it
 * can't be a `Platform` method the way `openSocket` is. It is consumed
 * directly by `core/client.ts`'s `connectLocal`, and only ever imported
 * from `src/index.ts` (the Node entry point) — never from `src/browser.ts`.
 */

import { createHash, createHmac, timingSafeEqual, randomBytes } from 'node:crypto';
import { createConnection, type Socket as NetSocket } from 'node:net';
import WebSocket from 'ws';
import type { Platform, Socket } from '../core/support/platform.js';
import { MAX_FRAME_SIZE_DEFAULT } from '../core/protocol/framing.js';
import { isLoopbackHost } from '../core/protocol/session/open.js';
import { ShamirDbError } from '../core/support/errors.js';
import { argon2idNode } from './connect/argon2-node.js';
import { pinnedRestFetch } from './connect/rest-fetch.js';
import { dialWebTransport } from './connect/webtransport/dial.js';

export class NodeSocket implements Socket {
  private readonly ws: WebSocket;
  private readonly messageHandlers: Array<(data: Uint8Array) => void> = [];
  private closeHandlers: Array<(err?: Error) => void> = [];
  private closeFired = false;

  constructor(ws: WebSocket) {
    this.ws = ws;
    ws.binaryType = 'nodebuffer';
    ws.on('message', (data: Buffer, isBinary: boolean) => {
      if (!isBinary) return;
      const bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
      for (const h of this.messageHandlers) h(bytes);
    });
    ws.on('close', (code: number, reason: Buffer) => {
      if (this.closeFired) return;
      this.closeFired = true;
      const clean = code === 1000 || code === 1001;
      const error = clean ? undefined : new Error(`abnormal WebSocket close (${code}): ${reason.toString()}`);
      for (const h of this.closeHandlers) h(error);
    });
    ws.on('error', (err: Error) => {
      if (this.closeFired) return;
      this.closeFired = true;
      for (const h of this.closeHandlers) h(err);
    });
  }

  send(data: Uint8Array): void {
    this.ws.send(data, { binary: true });
  }

  onMessage(handler: (data: Uint8Array) => void): void {
    this.messageHandlers.push(handler);
  }

  onClose(handler: (err?: Error) => void): void {
    this.closeHandlers.push(handler);
  }

  close(): Promise<void> {
    return new Promise((resolve) => {
      if (
        this.ws.readyState === WebSocket.CLOSED ||
        this.ws.readyState === WebSocket.CLOSING
      ) {
        resolve();
        return;
      }
      this.ws.once('close', () => resolve());
      this.ws.close(1000);
    });
  }
}

export const NodePlatform: Platform = {
  hmacSha256(key: Uint8Array, data: Uint8Array): Uint8Array {
    return new Uint8Array(createHmac('sha256', key).update(data).digest());
  },

  sha256(data: Uint8Array): Uint8Array {
    return new Uint8Array(createHash('sha256').update(data).digest());
  },

  randomBytes(n: number): Uint8Array {
    return new Uint8Array(randomBytes(n));
  },

  timingSafeEqual(a: Uint8Array, b: Uint8Array): boolean {
    if (a.length !== b.length) return false;
    return timingSafeEqual(a, b);
  },

  argon2id: argon2idNode,

  async openSocket(
    url: string,
    opts: { rejectUnauthorized?: boolean; origin?: string; ca?: string | Uint8Array },
  ): Promise<Socket> {
    // This profile binds no TLS channel: the certificate is the only proof of
    // who is at the other end, so only a loopback peer may skip it.
    if (opts.rejectUnauthorized === false && !isLoopbackHost(new URL(url).hostname)) {
      throw new ShamirDbError(
        'invalid_request',
        "tls.rejectUnauthorized: false is loopback-only on transport 'ws-browser': pass tls.ca, "
          + "or use transport 'tcp' or 'ws-native'",
      );
    }
    return new Promise((resolve, reject) => {
      // `ws` takes subprotocols as the 2nd argument (not an options field).
      const ws = new WebSocket(url, ['shamir-v1'], {
        rejectUnauthorized: opts.rejectUnauthorized ?? true,
        origin: opts.origin,
        ...(opts.ca === undefined ? {} : { ca: typeof opts.ca === 'string' ? opts.ca : Buffer.from(opts.ca) }),
        perMessageDeflate: false,
        maxPayload: MAX_FRAME_SIZE_DEFAULT + 4,
      });
      const onOpen = () => {
        ws.off('error', onError);
        resolve(new NodeSocket(ws));
      };
      const onError = (err: Error) => {
        ws.off('open', onOpen);
        reject(err);
      };
      ws.once('open', onOpen);
      ws.once('error', onError);
    });
  },

  openIpcSocket,

  openWebTransport: dialWebTransport,

  restFetch: pinnedRestFetch,
};

/**
 * `Socket` adapter over a raw `node:net` connection (Unix domain socket on
 * POSIX, Windows Named Pipe when `path` is a `\\.\pipe\...` name — Node's
 * `net` module dispatches to the right OS primitive itself; no separate
 * package or branch needed here).
 *
 * Unlike WebSocket (message-framed — one `onMessage` call already equals
 * one complete application message), a raw `net.Socket` is an unbounded
 * byte stream: `'data'` events can deliver a partial frame, multiple
 * frames, or a frame split across two events. This class buffers and
 * re-assembles `[u32_be length][payload]` records itself and delivers the
 * FULL record (length prefix included) per `onMessage` call — matching
 * exactly what `core/framing.ts`'s `WsFramer.onBinary` already expects
 * (it re-parses/validates that same 4-byte prefix). `WsFramer` itself
 * needs zero changes to work over this socket.
 */
export class NodeIpcSocket implements Socket {
  /** Pre-auth frame ceiling — `MAX_PRE_AUTH_FRAME = 4 KB`
   * (TRANSPORT_UNIX.md §2). Raised to {@link MAX_FRAME_SIZE_DEFAULT}
   * (16 MiB) by {@link markAuthenticated} once auth_ok/resume_ok is
   * verified. Frames declaring more are refused: the socket is destroyed
   * and close handlers receive a typed {@link ShamirDbError}, which
   * `WsFramer` forwards to every pending `recv()` (pending requests
   * reject with the typed error). */
  static readonly MAX_PRE_AUTH_FRAME_BYTES = 4 * 1024;

  private readonly socket: NetSocket;
  private readonly messageHandlers: Array<(data: Uint8Array) => void> = [];
  private closeHandlers: Array<(err?: Error) => void> = [];
  private closeFired = false;
  private authenticated = false;

  /** Growable read buffer with capacity doubling. `readPos`/`writePos`
   * delimit the buffered bytes inside `buffer`; compaction (moving the
   * remaining bytes to the front) happens only when the tail of the
   * storage cannot fit the next chunk, so each buffered byte is copied
   * O(1) times amortized — no per-chunk `Buffer.concat` of the whole
   * prefix. */
  private buffer: Buffer = Buffer.alloc(4096);
  private readPos = 0;
  private writePos = 0;

  constructor(socket: NetSocket) {
    this.socket = socket;
    socket.on('data', (chunk: Buffer) => {
      if (this.closeFired) return;
      this.appendChunk(chunk);
      this.drainFrames();
    });
    socket.on('close', () => {
      if (this.closeFired) return;
      this.closeFired = true;
      for (const h of this.closeHandlers) h(this.writePos > this.readPos ? new Error('truncated frame at close') : undefined);
    });
    socket.on('error', (err: Error) => {
      if (this.closeFired) return;
      this.closeFired = true;
      for (const h of this.closeHandlers) h(err);
    });
  }

  /** Called by the session layer after auth_ok/resume_ok is verified:
   * the reader switches from the pre-auth 4 KiB ceiling to the
   * authenticated 16 MiB ceiling (TRANSPORT_UNIX.md §2). No-op after a
   * refusal/close. */
  markAuthenticated(): void {
    if (this.closeFired) return;
    this.authenticated = true;
  }

  /** Append `chunk` to the growable buffer, growing by capacity doubling
   * and compacting only when necessary (linear total copying). */
  private appendChunk(chunk: Buffer): void {
    if (this.readPos === this.writePos) {
      // Fully drained — restart at the front and reuse the storage.
      this.readPos = 0;
      this.writePos = 0;
    }
    const used = this.writePos - this.readPos;
    if (this.buffer.length - this.writePos < chunk.length) {
      const needed = used + chunk.length;
      if (this.buffer.length >= needed) {
        // Enough room after compacting the remaining bytes to the front.
        this.buffer.copy(this.buffer, 0, this.readPos, this.writePos);
      } else {
        let size = Math.max(this.buffer.length * 2, 4096);
        while (size < needed) size *= 2;
        const grown = Buffer.alloc(size);
        this.buffer.copy(grown, 0, this.readPos, this.writePos);
        this.buffer = grown;
      }
      this.readPos = 0;
      this.writePos = used;
    }
    chunk.copy(this.buffer, this.writePos);
    this.writePos += chunk.length;
  }

  /** Extract every complete `[u32_be length][payload]` record currently
   * buffered, delivering each (length prefix included) to the message
   * handlers, and leave any trailing partial record in the buffer for
   * the next `'data'` event. A frame whose declared length exceeds the
   * ceiling of the current authentication state is refused: the socket
   * is destroyed and close handlers receive a typed `ShamirDbError`
   * (TRANSPORT_UNIX.md §2: "Frame too large → close without reply"). */
  private drainFrames(): void {
    for (;;) {
      const available = this.writePos - this.readPos;
      if (available < 4) return;
      const declared = this.buffer.readUInt32BE(this.readPos);
      if (declared === 0) {
        // A zero length is the peer's close marker (as in the Rust transport
        // and the TLS/plain frame sockets): drop the buffered bytes, report
        // any trailing bytes as a protocol error and close from this side.
        const trailing = available - 4;
        this.readPos = this.writePos;
        this.closeFired = true;
        for (const h of this.closeHandlers) h(trailing > 0 ? new Error('bytes after close marker') : undefined);
        this.socket.destroy();
        return;
      }
      const limit = this.authenticated
        ? MAX_FRAME_SIZE_DEFAULT
        : NodeIpcSocket.MAX_PRE_AUTH_FRAME_BYTES;
      if (declared > limit) {
        this.refuseOversizedFrame(declared, limit);
        return;
      }
      const total = 4 + declared;
      if (available < total) return;
      // Deliver an independent, freshly-owned plain `Uint8Array` (not a
      // `Buffer`): the slice below aliases `this.buffer`'s backing store,
      // which will be reused/compacted, so the bytes are explicitly copied
      // out. The `.copy` call keeps every implementation byte-move
      // observable/auditable via `Buffer.prototype.copy` in tests, while
      // the plain-array allocation preserves the `Uint8Array` delivery
      // contract (handlers must not receive a `Buffer` subclass instance).
      const frame = new Uint8Array(total);
      this.buffer.copy(frame, 0, this.readPos, this.readPos + total);
      this.readPos += total;
      for (const h of this.messageHandlers) h(frame);
    }
  }

  /** Destroy the socket and reject everything pending with a typed
   * `ShamirDbError` (`WsFramer` forwards the close error to its
   * `recv()` waiters). Idempotent via `closeFired`. */
  private refuseOversizedFrame(declared: number, limit: number): void {
    if (this.closeFired) return;
    this.closeFired = true;
    this.socket.destroy();
    const state = this.authenticated ? 'authenticated' : 'pre-auth';
    for (const h of this.closeHandlers) {
      h(
        new ShamirDbError(
          'invalid_request',
          `IPC frame too large: declared=${declared} exceeds the ${limit}-byte ` +
            `${state} limit (TRANSPORT_UNIX.md §2)`,
        ),
      );
    }
  }

  send(data: Uint8Array): void {
    this.socket.write(data);
  }

  onMessage(handler: (data: Uint8Array) => void): void {
    this.messageHandlers.push(handler);
  }

  onClose(handler: (err?: Error) => void): void {
    this.closeHandlers.push(handler);
  }

  close(): Promise<void> {
    return new Promise((resolve) => {
      if (this.socket.destroyed) {
        resolve();
        return;
      }
      this.socket.once('close', () => resolve());
      this.socket.end();
    });
  }
}

/**
 * Open a local-IPC connection: `path` is a filesystem path on POSIX or a
 * `\\.\pipe\name` Named Pipe name on Windows — same call, no branching by
 * the caller. Node-only; there is no browser equivalent (see the module
 * doc comment above).
 */
export async function openIpcSocket(path: string): Promise<Socket> {
  const invalid = (rule: string): Error => new Error(`Invalid IPC endpoint: ${rule}`);
  if (process.platform === 'win32') {
    const prefix = '\\\\.\\pipe\\';
    const root = path.slice(0, prefix.length);
    if (root.toLowerCase() !== prefix.toLowerCase()) {
      throw invalid('Windows address must start with \\\\\\\\.\\\\pipe\\\\');
    }
    const rest = path.slice(prefix.length);
    if (!rest || rest.includes('\\')) throw invalid('pipe name must be a non-empty single component');
    if (path.includes('\0')) throw invalid('address must not contain NUL');
    if ([...path].reduce((units, ch) => units + (ch.codePointAt(0)! > 0xffff ? 2 : 1), 0) > 256) {
      throw invalid('address must not exceed 256 UTF-16 code units');
    }
  } else {
    if (!path.startsWith('/')) throw invalid('Unix path must be absolute');
    if (path.split('/').includes('..')) throw invalid('Unix path must not contain a parent-directory component');
    if (path.includes('\0')) throw invalid('address must not contain NUL');
    const limit = ['darwin', 'freebsd', 'openbsd', 'netbsd', 'dragonfly', 'ios'].includes(process.platform) ? 104 : 108;
    if (Buffer.byteLength(path) >= limit) throw invalid(`Unix path must be shorter than SUN_PATH_LEN (${limit} bytes)`);
  }
  return new Promise((resolve, reject) => {
    const socket = createConnection({ path }, () => {
      socket.off('error', onError);
      resolve(new NodeIpcSocket(socket));
    });
    const onError = (err: Error) => {
      reject(err);
    };
    socket.once('error', onError);
  });
}
