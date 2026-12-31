import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { decodeDbReply } from '../../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';

interface Row {
  name: string;
  tx_id: string;
  abort_code: string | null;
  snapshot_version: string | null;
  commit_version: string | null;
}

const version = (value: string | null) => (value === null ? undefined : BigInt(value));

/** The table the Node client is tested against too. */
const INTEGERS = JSON.parse(readFileSync(new URL(
  '../../../../../shamir-client-node/src/tests/golden/transaction-integers.json',
  import.meta.url,
), 'utf8')) as { accepted: Row[]; refused: Row[] };

const aborted = (row: Row) => ({
  tx_id: BigInt(row.tx_id),
  status: 'aborted',
  materialized: false,
  ...(row.abort_code === null ? {} : { abort_code: BigInt(row.abort_code) }),
  ...(row.snapshot_version === null ? {} : { snapshot_version: BigInt(row.snapshot_version) }),
  ...(row.commit_version === null ? {} : { commit_version: BigInt(row.commit_version) }),
});

/** The replies that carry a transaction, each with the place it is read from. */
const REPLIES: [string, (row: Row) => object, (reply: any) => unknown][] = [
  ['tx_committed', (row) => ({ kind: 'tx_committed', transaction: aborted(row) }),
    (reply) => reply.transaction],
  ['batch', (row) => ({
    kind: 'batch',
    response: { id: 1, results: {}, execution_plan: [], execution_time_us: 0, transaction: aborted(row) },
  }), (reply) => reply.response.transaction],
];

const decoded = (reply: object) => decodeDbReply(encodeDbResponse(reply as never), undefined);

describe.each(REPLIES)('integers of a transaction in a %s reply', (_kind, reply, pick) => {
  it.each(INTEGERS.accepted)('$name', (row) => {
    const transaction = pick(decoded(reply(row))) as Record<string, unknown>;
    expect(transaction['tx_id']).toBe(BigInt(row.tx_id));
    expect(transaction['abort_code']).toBe(row.abort_code === null ? undefined : Number(row.abort_code));
    expect(transaction['snapshot_version']).toBe(version(row.snapshot_version));
    expect(transaction['commit_version']).toBe(version(row.commit_version));
  });

  it.each(INTEGERS.refused)('refuses $name', (row) => {
    expect(() => decoded(reply(row))).toThrow('abort_code');
  });
});

describe('opened transaction versions and optional timing limits', () => {
  it.each(INTEGERS.accepted.filter((row) => row.snapshot_version !== null))('$name', (row) => {
    const reply = decoded({
      kind: 'tx_opened', tx_handle: 5n,
      snapshot_version: BigInt(row.snapshot_version!), isolation: 'snapshot',
      idle_timeout_secs: 30, lifetime_secs: 300,
    });
    expect(reply['snapshot_version']).toBe(BigInt(row.snapshot_version!));
    expect(reply['idle_timeout_secs']).toBe(30n);
    expect(reply['lifetime_secs']).toBe(300n);
  });

  it('keeps both tx_opened timing fields absent for a legacy reply', () => {
    const reply = decoded({
      kind: 'tx_opened', tx_handle: 5n, snapshot_version: 1n, isolation: 'snapshot',
    });
    expect(reply['idle_timeout_secs']).toBeUndefined();
    expect(reply['lifetime_secs']).toBeUndefined();
  });
});
