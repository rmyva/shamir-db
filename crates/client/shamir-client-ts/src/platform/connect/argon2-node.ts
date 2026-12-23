/**
 * Argon2id for Node over the WASM binary of `argon2-browser`.
 *
 * The JavaScript loader of that package is not used: under Node it `fetch`es
 * the binary by file path, which fails, and it installs a process-wide
 * `unhandledRejection` handler that aborts the process.
 */

import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';

import type { Argon2Params } from '../../core/support/platform.js';
import { ARGON2_VERSION_13 } from '../../core/protocol/scram.js';

/** The part of the `WebAssembly` global used here; no DOM lib declares it. */
declare const WebAssembly: {
  compile(bytes: Uint8Array): Promise<WasmModule>;
  instantiate(module: WasmModule, imports: object): Promise<{ readonly exports: unknown }>;
};
type WasmModule = object;
interface WasmMemory {
  readonly buffer: ArrayBuffer;
  grow(pages: number): number;
}

const ARGON2ID = 2;
const HASH_LENGTH = 32;
const PAGE = 65536;

/** The exports of `argon2.wasm` that are used, under their minified names. */
interface Argon2Exports {
  /** Linear memory. */
  c: WasmMemory;
  /** Static constructors. */
  d(): void;
  /** `malloc`. */
  f(size: number): number;
  /** `argon2_error_message`. */
  i(code: number): number;
  /** `argon2_hash_ext`. */
  l(...args: number[]): number;
}

let compiled: Promise<WasmModule> | undefined;

function compile(): Promise<WasmModule> {
  compiled ??= readFile(createRequire(import.meta.url).resolve('argon2-browser/dist/argon2.wasm'))
    .then((bytes) => WebAssembly.compile(bytes))
    .catch((error: unknown) => {
      compiled = undefined;
      throw error;
    });
  return compiled;
}

/** The 32-byte argon2id (version 1.3) hash of `password`. */
export async function argon2idNode(
  password: Uint8Array,
  salt: Uint8Array,
  p: Argon2Params,
): Promise<Uint8Array> {
  let memory: WasmMemory;
  // One instance per hash: its memory is dropped with it.
  const instance = await WebAssembly.instantiate(await compile(), {
    a: {
      // `emscripten_memcpy_big` and `emscripten_resize_heap`.
      a: (to: number, from: number, length: number) => {
        new Uint8Array(memory.buffer).copyWithin(to, from, from + length);
      },
      b: (size: number) => {
        try {
          memory.grow(Math.ceil(((size >>> 0) - memory.buffer.byteLength) / PAGE));
          return 1;
        } catch {
          return 0;
        }
      },
    },
  });
  const wasm = instance.exports as unknown as Argon2Exports;
  memory = wasm.c;
  wasm.d();

  const allocate = (length: number): number => {
    const at = wasm.f(length);
    if (at === 0) throw new Error('argon2id: out of memory');
    return at;
  };
  // Views are taken after the allocations: growing the memory detaches them.
  const passwordAt = allocate(password.length || 1);
  const saltAt = allocate(salt.length || 1);
  const hashAt = allocate(HASH_LENGTH);
  new Uint8Array(memory.buffer).set(password, passwordAt);
  new Uint8Array(memory.buffer).set(salt, saltAt);
  const code = wasm.l(
    p.time, p.memoryKb, p.parallelism,
    passwordAt, password.length, saltAt, salt.length,
    hashAt, HASH_LENGTH,
    0, 0, // no encoded string
    ARGON2ID,
    0, 0, 0, 0, // no secret, no associated data
    ARGON2_VERSION_13,
  );
  new Uint8Array(memory.buffer, passwordAt, password.length).fill(0);
  if (code !== 0) {
    const bytes = new Uint8Array(memory.buffer, wasm.i(code));
    const message = new TextDecoder().decode(bytes.subarray(0, bytes.indexOf(0)));
    throw new Error(`argon2id failed: ${message}`);
  }
  return new Uint8Array(memory.buffer, hashAt, HASH_LENGTH).slice();
}
