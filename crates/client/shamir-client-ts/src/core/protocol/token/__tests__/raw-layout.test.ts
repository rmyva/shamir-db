import { describe, it, expect, vi } from 'vitest';
import type { Socket, Platform, Argon2Params } from '../../../support/platform.js';
import { WsFramer, encode } from '../../framing.js';
import { runHandshake } from '../../protocol.js';
import { ChallengeLayoutError } from '../../../support/errors.js';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { sha256 } from '@noble/hashes/sha256';

interface VectorRow { name: string; expected: 'accept' | 'reject'; hex: string }
const vectorDir = resolve(dirname(fileURLToPath(import.meta.url)), '../../../../../../../../crates/net/shamir-connect/test-vectors');
const identity = JSON.parse(readFileSync(resolve(vectorDir, 'challenge_identity_v2.json'), 'utf8')) as {
  inputs: {
    client_nonce_hex: string; server_nonce_hex: string; salt_hex: string; memory_kb: number;
    time: number; parallelism: number; argon2_version: number; transport_kind: number;
    binding_mode: number; tls_exporter_hex: string;
  };
  expected: { server_pub_key_hex: string; challenge_sig_hex: string };
};
const layout = JSON.parse(readFileSync(resolve(vectorDir, 'challenge_outer_layout_v2.json'), 'utf8')) as {
  rows: VectorRow[];
};

function fromHex(hex: string): Uint8Array {
  return Uint8Array.from(hex.match(/.{2}/g)?.map((byte) => Number.parseInt(byte, 16)) ?? []);
}

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  message: (bytes: Uint8Array) => void = () => {};
  send(bytes: Uint8Array): void { this.sent.push(bytes); }
  onMessage(handler: (bytes: Uint8Array) => void): void { this.message = handler; }
  onClose(_handler: (error?: Error) => void): void {}
  close(): Promise<void> { return Promise.resolve(); }
  push(body: Uint8Array): void {
    const frame = new Uint8Array(body.length + 4);
    new DataView(frame.buffer).setUint32(0, body.length);
    frame.set(body, 4);
    this.message(frame);
  }
}

function platform(): Platform {
  return {
    hmacSha256: () => new Uint8Array(32),
    sha256: (bytes) => new Uint8Array(sha256(bytes)),
    randomBytes: () => fromHex(identity.inputs.client_nonce_hex),
    timingSafeEqual: (a, b) => a.length === b.length && a.every((value, index) => value === b[index]),
    argon2id: vi.fn(async (_password: Uint8Array, _salt: Uint8Array, _params: Argon2Params) => new Uint8Array(32)),
    openSocket: async () => { throw new Error('unused'); },
  };
}

async function runRow(row: VectorRow) {
  const p = platform();
  const socket = new FakeSocket();
  const framer = new WsFramer(socket);
  const binding = {
    transportKind: identity.inputs.transport_kind as 0x01 | 0x02,
    bindingMode: identity.inputs.binding_mode as 0x00 | 0x01 | 0x02,
    exporter: fromHex(identity.inputs.tls_exporter_hex),
  };
  const run = runHandshake(
    p,
    framer,
    'layout-user',
    'secret',
    binding,
  );
  socket.push(fromHex(row.hex));
  socket.push(encode({ error: 'fixture complete' }));
  return { p, socket, run };
}

describe('shared raw outer challenge layout vectors', () => {
  it.each(layout.rows)('$expected: $name', async (row) => {
    const { p, socket, run } = await runRow(row);
    if (row.expected === 'reject') {
      await expect(run).rejects.toBeInstanceOf(ChallengeLayoutError);
      expect(p.argon2id).not.toHaveBeenCalled();
      expect(socket.sent).toHaveLength(1);
      return;
    }

    if (row.name.startsWith('generic_')) {
      // Generic rows test outer wire layout only; policy/signature outcomes
      // are intentionally outside this shared layout vector's assertion.
      await run.then(
        () => {},
        (error: unknown) => expect(error).not.toBeInstanceOf(ChallengeLayoutError),
      );
      return;
    }

    await expect(run).rejects.toThrow('authentication failed: fixture complete');
    expect(p.argon2id).toHaveBeenCalledTimes(1);
    expect(p.argon2id).toHaveBeenCalledWith(expect.any(Uint8Array), fromHex(identity.inputs.salt_hex), {
      memoryKb: identity.inputs.memory_kb,
      time: identity.inputs.time,
      parallelism: identity.inputs.parallelism,
    });
    expect(socket.sent).toHaveLength(2);
    const proofFrame = socket.sent[1]!;
    const proofBody = proofFrame.subarray(4);
    expect(new TextDecoder().decode(proofBody)).toContain('client_proof');
  });
});
