import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { decodeDbReply } from '../../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';

interface Row { name: string; tx_id: string; abort_code: string | null }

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
  });

  it.each(INTEGERS.refused)('refuses $name', (row) => {
    expect(() => decoded(reply(row))).toThrow('abort_code');
  });
});
