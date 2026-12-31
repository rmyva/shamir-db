/**
 * What the declarations let through; `npm run typecheck` is what fails when
 * one of them drifts.
 */

import { describe, expect, it } from 'vitest';
import type {
  NamedReply as NodeNamedReply,
  NamedRequest as NodeNamedRequest,
} from '../../../../../../shamir-client-node/js/wrapper.js';
import * as browser from '../../../../browser.js';
import * as node from '../../../../index.js';
import type { ShamirDbError } from '../../../support/errors.js';
import type { DB_REQUEST_IDS, DB_RESPONSE_IDS } from '../../../support/wire-dict/ids/generated/ids.gen.js';
import type { BatchResponse } from '../../../types/write/batch.js';
import { float } from '../../index.js';
import { filter } from '../../read/filter.js';
import { Query } from '../../read/query.js';
import { createCursor } from '../../read/cursor.js';
import { Batch } from '../../write/batch.js';
import { call } from '../../write/call.js';
import { insert, update } from '../../write/write.js';
import {
  dbRequest,
  fromNamedReply,
  toNamedRequest,
  type NamedReply,
  type NamedRequest,
  type RootRequest,
} from '../index.js';

type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;

type Answer<Kind extends NamedReply['kind']> = Extract<NamedReply, { kind: Kind }>;

/** The interface of the npm client of mcp-jack 0.1.0, as far as a request needs it. */
interface JackClient {
  callTool(tool: string, args?: Record<string, unknown>): Promise<unknown>;
}

const DECLARED: [
  Same<Answer<'tx_opened'>['snapshot_version'], bigint>,
  Same<Answer<'tx_opened'>['idle_timeout_secs'], bigint | undefined>,
  Same<Answer<'tx_opened'>['lifetime_secs'], bigint | undefined>,
  Same<Extract<NodeNamedReply, { kind: 'tx_opened' }>['idle_timeout_secs'], bigint | undefined>,
  Same<Extract<NodeNamedReply, { kind: 'tx_opened' }>['lifetime_secs'], bigint | undefined>,
  Same<Answer<'visibility_observed'>['version'], bigint>,
  Same<Answer<'auth_keys_listed'>['keys'][number]['created_at_ns'], bigint>,
  Same<Answer<'read_audit'>['records'][number]['seq'], bigint>,
  Same<Answer<'cursor_page'>['has_more'], boolean>,
  // Every request and every reply of the protocol; the two left out are refusals.
  Same<RootRequest['op'], keyof typeof DB_REQUEST_IDS>,
  Same<NamedReply['kind'], Exclude<keyof typeof DB_RESPONSE_IDS, 'error' | 'as_of_visibility_timeout'>>,
  Same<NodeNamedReply['kind'], NamedReply['kind']>,
  Same<NodeNamedRequest['op'], NamedRequest['op']>,
  Same<NonNullable<ShamirDbError['transaction']>['tx_id'], bigint>,
] = [true, true, true, true, true, true, true, true, true, true, true, true, true, true];

async function sent(client: JackClient): Promise<BatchResponse> {
  const request = toNamedRequest(Query.from('users'), { db: 'app' });
  const reply = fromNamedReply(await client.callTool('request', request), request);
  if (reply.kind !== 'batch') throw new Error(`an unexpected reply: ${reply.kind}`);
  return reply.response;
}

/** Never called: each comment is an error the compiler has to give. */
export function refusedByTheCompiler(): void {
  // @ts-expect-error a batch runs on a database
  toNamedRequest(Batch.create());
  // @ts-expect-error so does a query
  toNamedRequest(Query.from('users'), { confirm: true });
  // @ts-expect-error a cursor names its database itself
  toNamedRequest(createCursor('app', Query.from('users'), 5), { db: 'app' });
  // @ts-expect-error a handle is no text
  toNamedRequest({ op: 'tx_rollback', db: 'app', tx_handle: '7' });
  // @ts-expect-error there is no such request
  toNamedRequest({ op: 'pong' });
}

describe('the declarations', () => {
  it('hold', () => {
    expect(DECLARED).not.toContain(false);
  });

  it('take every builder', () => {
    const requests: NamedRequest[] = [
      toNamedRequest(Batch.create().add('a', Query.from('users')), { db: 'app' }),
      toNamedRequest(update('users').set({ age: 1 }), { db: 'app', confirm: false }),
      toNamedRequest(createCursor('app', Query.from('users'), 5)),
      toNamedRequest(dbRequest.txBegin('app'), { confirm: true }),
    ];
    expect(requests.map(({ op }) => op)).toEqual(['execute', 'execute', 'create_cursor', 'tx_begin']);
  });

  it('take a float wherever a value stands', () => {
    const bodies = [
      insert('users', { age: 1, scores: [float(5), { best: float(-0) }] }),
      update('users').set({ score: float(5) }),
      Query.from('users').where(filter.between('score', float(1), float(1e300))),
      call('f', [float(5)]),
    ];
    for (const body of bodies) expect(JSON.stringify(toNamedRequest(body, { db: 'app' }))).toContain('$f64');
  });

  it('fit the client of mcp-jack', async () => {
    const calls: unknown[] = [];
    const response = await sent({
      async callTool(tool, args) {
        calls.push([tool, args]);
        return { kind: 'batch', response: { id: 1, results: {}, execution_plan: [], execution_time_us: 1 } };
      },
    });
    expect(calls).toEqual([['request', toNamedRequest(Query.from('users'), { db: 'app' })]]);
    expect(response.id).toBe(1);
  });

  it.each(['toNamedRequest', 'fromNamedReply', 'dbRequest', 'offlineSigner', 'NamedFormError', 'float'])(
    '%s is exported for Node and for the browser',
    (name) => {
      expect(node).toHaveProperty(name);
      expect(browser).toHaveProperty(name);
    },
  );
});
