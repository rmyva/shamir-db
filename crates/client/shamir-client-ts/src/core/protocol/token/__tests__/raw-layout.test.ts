import { describe, it, expect, vi } from 'vitest';
import type { Socket, Platform, Argon2Params } from '../../../support/platform.js';
import { WsFramer, encode } from '../../framing.js';
import { runHandshake } from '../../protocol.js';
import { ChallengeLayoutError } from '../../../support/errors.js';
import { sha256 } from '@noble/hashes/sha256';
import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha512';

if (ed.etc.sha512Sync === undefined) ed.etc.sha512Sync = (...m) => sha512(ed.etc.concatBytes(...m));
const seed = new Uint8Array(32).fill(0x39);
const pub = ed.getPublicKey(seed);
const clientNonce = new Uint8Array(32).map((_, i) => (i * 31 + 7) & 0xff);
const serverNonce = new Uint8Array(32).fill(0x5a);
const salt = new Uint8Array(16).fill(0xa5);

function cat(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let off = 0;
  for (const part of parts) { out.set(part, off); off += part.length; }
  return out;
}
function sign(message: Uint8Array): Uint8Array {
  return ed.sign(Uint8Array.from(message), Uint8Array.from(seed));
}
function uint(value: bigint, marker: 'fix' | 'u8' | 'u16' | 'u32' | 'u64' = 'fix'): Uint8Array {
  if (marker === 'fix') return Uint8Array.of(Number(value));
  const widths = { u8: 1, u16: 2, u32: 4, u64: 8 } as const;
  const tags = { u8: 0xcc, u16: 0xcd, u32: 0xce, u64: 0xcf } as const;
  const width = widths[marker]; const out = new Uint8Array(1 + width); out[0] = tags[marker];
  for (let i = width; i > 0; i--) { out[i] = Number(value & 0xffn); value >>= 8n; }
  return out;
}
function bin(bytes: Uint8Array, marker: 'bin8' | 'bin16' | 'bin32'): Uint8Array {
  const width = { bin8: 1, bin16: 2, bin32: 4 }[marker];
  const tag = { bin8: 0xc4, bin16: 0xc5, bin32: 0xc6 }[marker];
  const header = new Uint8Array(1 + width); header[0] = tag;
  let length = bytes.length;
  for (let i = width; i > 0; i--) { header[i] = length & 0xff; length >>>= 8; }
  return cat([header, bytes]);
}
function arrHeader(marker: 'fix' | 'array16' | 'array32', count: number): Uint8Array {
  if (marker === 'fix') return Uint8Array.of(0x90 | count);
  if (marker === 'array16') return Uint8Array.of(0xdc, count >> 8, count);
  return Uint8Array.of(0xdd, 0, 0, 0, count);
}
function outer(options: { root?: 'fix' | 'array16' | 'array32'; bins?: ('bin8' | 'bin16' | 'bin32')[]; ints?: ('fix' | 'u8' | 'u16' | 'u32' | 'u64')[]; count?: number; overrideSlot?: number; overrideBytes?: Uint8Array; trailer?: Uint8Array }): Uint8Array {
  const message = cat([new TextEncoder().encode('SHAMIR-CHALLENGE-ID-v1'), sha256(pub), clientNonce, serverNonce, salt,
    Uint8Array.of(0, 1, 0, 0), Uint8Array.of(0, 0, 0, 3), Uint8Array.of(0, 0, 0, 1), Uint8Array.of(0x13, 2, 2), new Uint8Array(32)]);
  signature = sign(message);
  const binMarkers = options.bins ?? ['bin8', 'bin8', 'bin8', 'bin8'];
  const intMarkers = options.ints ?? ['u32', 'fix', 'u64', 'fix'];
  if (intMarkers[0] === 'fix') throw new Error('memory_kb must use an explicit uint marker');
  const ints = [65536n, 3n, 1n, 0x13n].map((v, i) => uint(v, intMarkers[i]));
  const slots = [bin(salt, binMarkers[0]), ints[0]!, ints[1]!, ints[2]!, ints[3]!, bin(serverNonce, binMarkers[1]), bin(pub, binMarkers[2]), bin(signature, binMarkers[3]), bin(new Uint8Array(0), binMarkers[0])];
  if (options.overrideSlot !== undefined && options.overrideBytes) slots[options.overrideSlot] = options.overrideBytes;
  const count = options.count ?? 9;
  return cat([arrHeader(options.root ?? 'fix', count), ...slots.slice(0, count), ...Array.from({ length: Math.max(0, count - slots.length) }, () => Uint8Array.of(0xc0)), ...(options.trailer ? [options.trailer] : [])]);
}
let signature: Uint8Array = new Uint8Array(64);
class FakeSocket implements Socket {
  sent: Uint8Array[] = []; message: (b: Uint8Array) => void = () => {}; closeHandler: (_e?: Error) => void = () => {};
  send(b: Uint8Array): void { this.sent.push(b); }
  onMessage(h: (b: Uint8Array) => void): void { this.message = h; }
  onClose(h: (e?: Error) => void): void { this.closeHandler = h; }
  close(): Promise<void> { return Promise.resolve(); }
  push(body: Uint8Array): void { const f = new Uint8Array(body.length + 4); new DataView(f.buffer).setUint32(0, body.length); f.set(body, 4); this.message(f); }
}
function platform(): Platform {
  return { hmacSha256: () => new Uint8Array(32), sha256: (b) => new Uint8Array(sha256(b)), randomBytes: () => new Uint8Array(clientNonce), timingSafeEqual: (a,b) => a.length === b.length && a.every((v,i) => v === b[i]), argon2id: vi.fn(async (_p: Uint8Array, _s: Uint8Array, _k: Argon2Params) => new Uint8Array(32)), openSocket: async () => { throw new Error('unused'); } };
}
async function attempt(bytes: Uint8Array) {
  const p = platform(); const socket = new FakeSocket(); const framer = new WsFramer(socket); socket.push(bytes);
  const run = runHandshake(p, framer, 'layout-user', 'secret');
  socket.push(encode({ error: 'fixture complete' }));
  return { p, socket, run };
}

describe('raw outer challenge marker layouts', () => {
  it.each(['fix', 'array16', 'array32'] as const)('accepts root %s and bin marker widths', async (root) => {
    const { p, socket, run } = await attempt(outer({ root, bins: ['bin8', 'bin16', 'bin32', 'bin8'], ints: ['u32', 'u8', 'u64', 'u64'] }));
    await expect(run).rejects.toThrow('authentication failed: fixture complete');
    expect(p.argon2id).toHaveBeenCalledTimes(1);
    expect(p.argon2id).toHaveBeenCalledWith(expect.any(Uint8Array), expect.any(Uint8Array), {
      memoryKb: 65536, time: 3, parallelism: 1,
    });
    expect(socket.sent).toHaveLength(2);
  });

  it.each([
    ['memory u32, time fix, parallelism u8, argon u8', ['u32', 'fix', 'u8', 'u8']],
    ['memory u64, time u8, parallelism fix, argon u8', ['u64', 'u8', 'fix', 'u8']],
    ['memory u32, time u16, parallelism u16, argon u32', ['u32', 'u16', 'u16', 'u32']],
    ['memory u64, time u32, parallelism u8, argon u64', ['u64', 'u32', 'u8', 'u64']],
    ['uint64 value fitting u32 and every uint width', ['u64', 'u64', 'u8', 'u8']],
  ] as const)('accepts KDF integers using %s', async (_name, ints) => {
    const { p, socket, run } = await attempt(outer({ ints: [...ints] }));
    await expect(run).rejects.toThrow('authentication failed: fixture complete');
    expect(p.argon2id).toHaveBeenCalledTimes(1);
    expect(p.argon2id).toHaveBeenCalledWith(expect.any(Uint8Array), expect.any(Uint8Array), {
      memoryKb: 65536, time: 3, parallelism: 1,
    });
    expect(socket.sent).toHaveLength(2);
  });

  interface MalformedCase {
    name: string;
    raw?: Uint8Array;
    count?: number;
    overrideSlot?: number;
    overrideBytes?: Uint8Array;
    trailer?: Uint8Array;
  }
  const malformedCases: MalformedCase[] = [
    { name: 'root map', raw: Uint8Array.of(0x80) },
    { name: 'arity eight', count: 8 },
    { name: 'arity ten', count: 10 },
    { name: 'binary slot as array', count: 9, overrideSlot: 0, overrideBytes: Uint8Array.of(0x90) },
    { name: 'signed integer', count: 9, overrideSlot: 1, overrideBytes: Uint8Array.of(0xd0, 1) },
    { name: 'uint64 above u32', count: 9, overrideSlot: 1, overrideBytes: Uint8Array.of(0xcf, 0, 0, 0, 1, 0, 0, 0, 0) },
    { name: 'trailing bytes', count: 9, trailer: Uint8Array.of(0xc0) },
    { name: 'truncated field', count: 9, overrideSlot: 0, overrideBytes: Uint8Array.of(0xc4, 16, 1) },
  ];

  it.each(malformedCases)('rejects malformed outer layout: $name', async ({ raw, count, overrideSlot, overrideBytes, trailer }) => {
    const bytes = raw ?? outer({ count, overrideSlot, overrideBytes, trailer });
    const { p, socket, run } = await attempt(bytes);
    await expect(run).rejects.toBeInstanceOf(ChallengeLayoutError);
    expect(p.argon2id).not.toHaveBeenCalled();
    expect(socket.sent).toHaveLength(1);
  });
});
