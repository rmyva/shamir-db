/**
 * Node's argon2id: the right hash, with `fetch` present and nothing installed
 * on the process.
 */

import { argon2id } from '@noble/hashes/argon2';
import { afterEach, describe, expect, it } from 'vitest';

import { NodePlatform } from '../../node.js';

const PROCESS_EVENTS = ['unhandledRejection', 'uncaughtException'] as const;
const listeners = () => PROCESS_EVENTS.map((event) => process.listenerCount(event));

const realFetch = globalThis.fetch;

describe('NodePlatform.argon2id', () => {
  afterEach(() => {
    globalThis.fetch = realFetch;
  });

  it('hashes without touching fetch or the process', async () => {
    const fetched: unknown[] = [];
    // Node's `fetch` refuses a file path the same way.
    globalThis.fetch = (input) => {
      fetched.push(input);
      return Promise.reject(new TypeError('fetch failed'));
    };
    const before = listeners();
    const password = new TextEncoder().encode('correct horse battery staple');
    const salt = new Uint8Array(16).fill(7);

    // More memory than the module starts with, so it has to grow.
    const hash = await NodePlatform.argon2id(password, salt, { memoryKb: 19456, time: 2, parallelism: 1 });

    expect(hash).toEqual(argon2id(password, salt, { m: 19456, t: 2, p: 1, dkLen: 32 }));
    expect(fetched).toEqual([]);
    expect(listeners()).toEqual(before);
  }, 60_000);
});
