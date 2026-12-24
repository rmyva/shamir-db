/**
 * Builders and tools of this package driven by another client, the Node one
 * above all, without a cast. `npm run typecheck` is the check of the types.
 */

import { describe, it, expect } from 'vitest';
import type {
  BatchResponse as NodeBatchResponse,
  ShamirClient as NodeShamirClient,
} from '../../../../../../shamir-client-node/js/wrapper.js';
import { Query } from '../../read/query.js';
import { Batch } from '../batch.js';
import { ApplicationMigrationClient } from '../../admin/schema-migration/client/client.js';

type MigrationArgs = ConstructorParameters<typeof ApplicationMigrationClient>;

/** Never called. */
export async function withTheNodeClient(node: NodeShamirClient): Promise<NodeBatchResponse> {
  const transport: MigrationArgs[0] = node;
  void transport;
  return Batch.create('r').add('r', Query.from('items')).execute(node, 'db');
}

describe('Batch.execute with a client of its own reply type', () => {
  it('returns that reply', async () => {
    const own = {
      execute: async (): Promise<unknown> => undefined,
      executeWithTouch: async (db: string): Promise<{ db: string; at: bigint }> => ({ db, at: 1n }),
    };
    const reply = await Batch.create('r').add('r', Query.from('items')).execute(own, 'shop');
    const at: bigint = reply.at;
    expect([reply.db, at]).toEqual(['shop', 1n]);
  });
});
