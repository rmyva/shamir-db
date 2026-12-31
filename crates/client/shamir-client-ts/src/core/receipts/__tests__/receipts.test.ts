import { describe, it, expect, vi } from 'vitest';
import { fixture } from '../../visibility/__tests__/fixture.js';
import { insert } from '../../builders/index.js';
import { decodeChangesSince } from '../changes-since.js';
import { reconcileReceipts } from '../reconcile.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';
import type { AliasReceipt } from '../types.js';
import type { DictionarySnapshot } from '../../support/dictionary/dictionary-cache.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../protocol/scram.js';

const BIG = 9007199254740993n; // 2^53 + 1 — first unsafe-integer u64
const MAX_U64 = 18446744073709551615n;

/**
 * FK1-D §4: INSERT rows lower to id-keyed msgpack through the dictionary
 * delivered at authorization. The resume fixture's fake server has no
 * delivery channel (a resume NEVER redelivers — resume.ts), so the fixture
 * seeds exactly the snapshots a real auth_ok would have carried for the
 * repos these batches write ('main' and 'hot', spelling `id` = FieldId 1).
 */
async function fixtureWithDictionaries(requestTimeoutMs?: number) {
  const f = await fixture(requestTimeoutMs);
  const inc = new Uint8Array([
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
  ]);
  const snapshot = (repo: string): DictionarySnapshot => ({
    database: 'db', repo, incarnation: inc, watermark: 1n, complete: true,
    entries: [[1n, 'id']],
  });
  f.client.dictionaries.applySnapshots([snapshot('main'), snapshot('hot')]);
  return f;
}

function pendingReceipt(alias: string, repo: string | null, version: bigint): AliasReceipt {
  return {
    alias,
    repo,
    transaction: {
      tx_id: 1n,
      status: 'committed',
      commit_version: version,
      materialized: true,
      visibility: {
        state: 'pending',
        visible_through: version - 1n,
        blocking_version: version,
        reason: 'timeout',
      },
    },
    visibility: {
      state: 'pending',
      visible_through: version - 1n,
      blocking_version: version,
      reason: 'timeout',
    },
  };
}

// Oracle: implicit-batch per-alias receipts are committed outcomes scoped
// to the write alias's own repository; pending never resends.
describe('implicit batch receipts (VIS-5b)', () => {
  it('extracts one visible and one pending receipt with their own repos', async () => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client
        .db('db')
        .batch()
        .add('w1', insert('items', [{ id: 1 }]))
        .add('w2', insert('sessions', [{ id: 2 }], { repo: 'hot' }))
        .build();
      const run = f.client.executeWithReceipts('db', batch, { mode: 'bounded', timeout_ms: 0 });
      const request = await f.nextRequest();
      expect(request).toMatchObject({
        op: 'execute',
        batch: { visibility_wait: { variant: 'bounded', timeout_ms: 0 } },
      });
      // Implicit path: the batch is NOT flipped transactional.
      expect((request.batch as Record<string, unknown>).transactional).toBeFalsy();
      f.respondNumeric({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            // Numeric wire: top-level results are keyed by op slot.
            0: {
              records: [],
              receipt: { tx_id: 7, status: 'committed', commit_version: 43, materialized: true,
                visibility: 'visible' },
            },
            1: {
              records: [],
              receipt: { tx_id: 8, status: 'committed', commit_version: BIG, materialized: true,
                visibility: { variant: 'pending', visible_through: BIG - 1n, blocking_version: BIG, reason: 'timeout' } },
            },
          },
        },
      });
      const { receipts } = await run;
      expect(receipts).toHaveLength(2);
      const w1 = receipts.find((r) => r.alias === 'w1');
      const w2 = receipts.find((r) => r.alias === 'w2');
      expect(w1).toMatchObject({ repo: 'main', visibility: { state: 'visible' },
        transaction: { commit_version: 43n } });
      expect(w2).toMatchObject({ repo: 'hot', visibility: { state: 'pending', reason: 'timeout' },
        transaction: { commit_version: BIG } });
      expect(w2?.transaction.commit_version).toBe(BIG);
      expect(f.requests).toHaveLength(1);
    } finally { await f.client.close(); }
  });

  it('a suppressed write alias still yields its row-less receipt', async () => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client
        .db('db')
        .batch()
        .add('w1', insert('items', [{ id: 1 }]), { returnResult: false })
        .build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      f.respondNumeric({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            0: {
              records: [],
              receipt: { tx_id: 7, status: 'committed', commit_version: 4, materialized: true,
                visibility: { variant: 'pending', visible_through: 3, blocking_version: 4, reason: 'reopen_required' } },
            },
          },
        },
      });
      const { receipts } = await run;
      expect(receipts).toHaveLength(1);
      expect(receipts[0]).toMatchObject({ alias: 'w1', repo: 'main',
        visibility: { state: 'pending', visible_through: 3n, blocking_version: 4n, reason: 'reopen_required' } });
    } finally { await f.client.close(); }
  });

  it.each([
    { status: 'committed', visibility: { variant: 'pending', visible_through: 3, blocking_version: 5, reason: 'timeout' } },
    { status: 'committed', visibility: undefined },
    // Numeric WireFault: a TransactionInfo reason is the flat numeric fault
    // map (grant.ts GrantWireFault: numeric code, closed space 0..=59) —
    // 15 = tx_conflict. The reason's PRESENCE on a committed/aborted
    // receipt is still the malformed-metadata refusal.
    { status: 'aborted', reason: { code: 15 }, visibility: undefined },
  ])('rejects malformed receipt metadata %#', async (receipt) => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client.db('db').batch().add('w1', insert('items', [{ id: 1 }])).build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      f.respondNumeric({
        kind: 'batch',
        response: { id: 1, execution_plan: [], execution_time_us: 0,
          results: { 0: { records: [], receipt: { tx_id: 7, ...receipt, materialized: true } } } },
      });
      await expect(run).rejects.toThrow(/malformed (receipt|transaction visibility) metadata/);
      expect(f.requests).toHaveLength(1);
    } finally { await f.client.close(); }
  });

  it('transport timeout does not trigger a second request', async () => {
    vi.useFakeTimers();
    const f = await fixtureWithDictionaries(50);
    try {
      const batch = f.client.db('db').batch().add('w1', insert('items', [{ id: 1 }])).build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      // Attach the rejection handler BEFORE the timer fires, otherwise the
      // rejection is reported as unhandled while time advances.
      const rejected = expect(run).rejects.toMatchObject({
        code: 'client_timeout',
        retryable: false,
        acknowledgement: 'unknown',
      });
      await vi.advanceTimersByTimeAsync(50);
      await rejected;
      expect(f.requests.map((r) => r.op)).toEqual(['execute']);
    } finally { await f.client.close(); vi.useRealTimers(); }
  });

  it('surfaces nested sub-batch and for-each receipts with path aliases and no repo', async () => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client
        .db('db')
        .batch()
        .add('outer', { batch: { id: 1, queries: { inner: insert('items', [{ id: 1 }]) } } })
        .add('loop', {
          over: [1], bind_row: 'row',
          for_each: { id: 2, queries: { w: insert('items', [{ id: 2 }]) } },
        })
        .build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      f.respondNumeric({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            // Real server shape (query_runner.rs): sub-batch container has
            // NO own receipt; its `value` is a MAP op slot -> QueryResult.
            // Top-level BatchResponse results keys are decimal op slots.
            0: {
              records: [],
              value: {
                // Numeric wire: the nested value map is keyed by the child
                // batch's op slot.
                0: {
                  records: [],
                  // Nested receipts travel INSIDE `value` — the data
                  // position — so they keep the QueryValue named form: the
                  // `state` tag and decimal-string `Big` positions (the
                  // strict named-form shapes `extract.ts` reads).
                  receipt: { tx_id: 3, status: 'committed', commit_version: 2, materialized: true,
                    visibility: { state: 'visible' } },
                },
              },
            },
            // for-each container: `value` is a LIST of iteration maps.
            1: {
              records: [],
              value: [
                { 0: { records: [], receipt: { tx_id: 4, status: 'committed', commit_version: 5,
                  materialized: true, visibility: { state: 'visible' } } } },
              ],
            },
          },
        },
      });
      const { receipts } = await run;
      expect(receipts.map((r) => [r.alias, r.repo])).toEqual([
        ['outer.inner', null],
        ['loop[0].w', null],
      ]);
      expect(receipts[0].transaction.commit_version).toBe(2n);
      expect(receipts[1].visibility).toEqual({ state: 'visible' });
    } finally { await f.client.close(); }
  });

  it('u64::MAX receipt positions survive the wire losslessly', async () => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client.db('db').batch().add('w1', insert('items', [{ id: 1 }])).build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      f.respondNumeric({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            0: {
              records: [],
              receipt: { tx_id: 7, status: 'committed', commit_version: MAX_U64, snapshot_version: 1,
                materialized: true,
                visibility: { variant: 'pending', visible_through: MAX_U64 - 1n, blocking_version: MAX_U64,
                  reason: 'timeout' } },
            },
          },
        },
      });
      const { receipts } = await run;
      expect(receipts[0].transaction.commit_version).toBe(MAX_U64);
      expect(receipts[0].visibility).toEqual({ state: 'pending',
        visible_through: MAX_U64 - 1n, blocking_version: MAX_U64, reason: 'timeout' });
      expect(f.requests).toHaveLength(1);
    } finally { await f.client.close(); }
  });

  it('maps the fail-closed Bounded rejection to its typed error without retrying', async () => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client.db('db').batch().add('w1', insert('items', [{ id: 1 }])).build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      // Real server code for receipt-less Call/admin writes under Bounded
      // (engine/.../receipts/policy.rs): code "validation" (numeric fault
      // code 6). The numeric wire carries NO message member — the prose is
      // the client's local code→text rendering.
      f.respondNumeric({ kind: 'error', code: 'validation' });
      await expect(run).rejects.toMatchObject({ code: 'validation', retryable: false });
      expect(f.requests.map((r) => r.op)).toEqual(['execute']);
    } finally { await f.client.close(); }
  });

  it('reconcile sends the real WaitForVisibility wire requests and refuses guesses', async () => {
    const f = await fixture();
    try {
      const receipts = [
        pendingReceipt('a', 'main', 5n),
        pendingReceipt('b', 'main', BIG),
        pendingReceipt('c', 'hot', 3n),
        { ...pendingReceipt('d', 'hot', 4n), visibility: { state: 'visible' as const } },
      ];
      // PRODUCTION reconciliation: grouping (per repository, max pending
      // position, one observation per repository) happens inside
      // reconcileReceipts; the observer drives the CLIENT so the mock
      // socket records the actual wire objects written.
      const observed: Array<{ repo: string; version: bigint }> = [];
      const observations = await reconcileReceipts(
        receipts,
        (repo, version) => {
          const requestDone = f.client.waitForVisibility('db', repo, version, {
            mode: 'bounded', timeout_ms: 0,
          });
          // Await the request ARRIVING on the wire, assert it, answer it —
          // then await the observation. (Responding only after requestDone
          // resolves would deadlock: the response IS what resolves it.)
          return f.nextRequest().then((request) => {
            expect(request).toMatchObject({
              // the numeric decoder yields a number for a safe integer and a bigint above it
              op: 'wait_for_visibility', query_version: CURRENT_QUERY_LANG_VERSION, db: 'db', repo,
              version: version <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(version) : version,
              visibility_wait: { variant: 'bounded', timeout_ms: 0 },
            });
            observed.push({ repo, version });
            f.respondNumeric({ kind: 'visibility_observed', version, visibility: 'visible' });
            return requestDone.then((state) => {
              expect(state).toEqual({ state: 'visible' });
              return state;
            });
          });
        },
      );
      expect(observed).toEqual([{ repo: 'main', version: BIG }, { repo: 'hot', version: 3n }]);
      expect(observations).toHaveLength(2);
      await expect(
        reconcileReceipts([pendingReceipt('nested', null, 9n)], async () => ({ state: 'visible' })),
      ).rejects.toThrow(/no derivable repository/);
    } finally { await f.client.close(); }
  });

  it('nested receipts accept positions above 2^53 and i64::MAX losslessly', async () => {
    const f = await fixtureWithDictionaries();
    try {
      const batch = f.client
        .db('db')
        .batch()
        .add('outer', { batch: { id: 1, queries: { w: insert('items', [{ id: 1 }]) } } })
        .build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      f.respondNumeric({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            0: {
              records: [],
              value: {
                0: {
                  records: [],
                  // Nested receipts are QueryValue data: Big positions travel
                  // as DECIMAL STRINGS (a data Int carries at most i64::MAX).
                  receipt: { tx_id: 7, status: 'committed',
                    commit_version: '18446744073709551615', snapshot_version: '9007199254740993',
                    materialized: true,
                    visibility: { state: 'pending', visible_through: '18446744073709551614',
                      blocking_version: '18446744073709551615', reason: 'timeout' } },
                },
              },
            },
          },
        },
      });
      const { receipts } = await run;
      expect(receipts[0].alias).toBe('outer.w');
      expect(receipts[0].repo).toBeNull();
      expect(receipts[0].transaction.commit_version).toBe(MAX_U64);
      expect(receipts[0].transaction.tx_id).toBe(7n);
      expect(receipts[0].visibility).toEqual({ state: 'pending',
        visible_through: MAX_U64 - 1n, blocking_version: MAX_U64, reason: 'timeout' });
    } finally { await f.client.close(); }
  });

  it('a READ result whose application value member carries a receipt yields NO receipt', async () => {
    const f = await fixture();
    try {
      // Non-container READ entry (a real query op through the builder).
      const batch = f.client.db('db').batch().add('w1', f.client.db('db').query('items')).build();
      const run = f.client.executeWithReceipts('db', batch);
      await f.nextRequest();
      f.respondNumeric({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            0: {
              records: [],
              // Application data shaped like the old walker's target: a
              // value MAP whose MEMBER carries its own valid-looking
              // receipt. Non-container ops are never inspected, so this
              // must fabricate NOTHING.
              value: {
                phantom: {
                  records: [],
                  receipt: { tx_id: 9, status: 'committed', commit_version: 1,
                    materialized: true, visibility: { state: 'visible' } },
                },
              },
            },
          },
        },
      });
      const { receipts } = await run;
      expect(receipts).toEqual([]);
    } finally { await f.client.close(); }
  });
});

// Oracle: `changes_since` is a settlement sample; u64 positions stay
// lossless end to end (2^53+1 and u64::MAX) on the MessagePack path.
describe('typed changesSince (VIS-5b)', () => {
  it.each([BIG, MAX_U64])('keeps cursor %s and visible_through lossless', async (cursor) => {
    const f = await fixture();
    try {
      const run = f.client.changesSince('db', 'archive', cursor, 7);
      expect(await f.nextRequest()).toMatchObject({
        op: 'execute',
        batch: { queries: { 0: {
          op: { variant: 'changes_since', changes_since: cursor, repo: 'archive', limit: 7 },
          return_result: true, after: [], abort_on_skip: false,
        } } },
      });
      f.respondNumeric(encodeDbResponse({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            0: {
              records: [{
                typedReply: 4,
                changes_since: cursor,
                gap_at: null,
                visible_through: MAX_U64,
                events: [{
                  repo: 'archive', commit_version: cursor, tx_id: 7, actor: { User: 42 },
                  timestamp_ns: BIG,
                  changes: [
                    // bin wire form (framing Uint8Array).
                    { table: 'items', key: new Uint8Array([1, 2]), op: 'Put', value: new Uint8Array([9]) },
                    // array-of-byte-integers wire form (the optional value
                    // adapter of the server emits a fixarray, NOT bin).
                    { table: 'logs', key: new Uint8Array([3, 4]), op: 'Delete', value: null },
                  ],
                }],
              }],
            },
          },
        },
      }));
      const result = await run;
      expect(result.changes_since).toBe(cursor);
      expect(result.gap_at).toBeNull();
      expect(result.visible_through).toBe(MAX_U64);
      expect(result.events).toHaveLength(1);
      expect(result.events[0]).toMatchObject({ repo: 'archive', commit_version: cursor, tx_id: 7n,
        timestamp_ns: BIG,
        changes: [
          { table: 'items', op: 'Put' },
          { table: 'logs', op: 'Delete' },
        ] });
      expect(result.events[0].changes[0].key).toEqual(new Uint8Array([1, 2]));
      expect(result.events[0].changes[0].value).toEqual(new Uint8Array([9]));
      expect(result.events[0].changes[1].key).toEqual(new Uint8Array([3, 4]));
      expect(result.events[0].changes[1].value).toBeNull();
      expect(f.requests).toHaveLength(1);
    } finally { await f.client.close(); }
  });

  it('decodes a pre-VIS-4c payload without visible_through as null', async () => {
    const f = await fixture();
    try {
      const run = f.client.changesSince('db', 'main', 41);
      await f.nextRequest();
      f.respondNumeric(encodeDbResponse({
        kind: 'batch',
        response: {
          id: 1,
          execution_plan: [],
          execution_time_us: 0,
          results: {
            // The numeric wire knows only the typed reply envelope (the
            // QueryRecord unsigned-tag rule): the pre-VIS-4c payload rides
            // reply ID 4; the absent optionals still decode to null.
            0: { records: [{ typedReply: 4, changes_since: 41, gap_at: 38, events: [] }] },
          },
        },
      }));
      const result = await run;
      expect(result).toEqual({ changes_since: 41n, events: [], gap_at: 38n, visible_through: null });
    } finally { await f.client.close(); }
  });

  it('number cursors below 2^53 keep compiling and travelling', async () => {
    const f = await fixture();
    try {
      const run = f.client.changesSince('db', 'main', 41);
      await f.nextRequest();
      f.respondNumeric(encodeDbResponse({
        kind: 'batch',
        response: { id: 1, execution_plan: [], execution_time_us: 0,
          results: { 0: { records: [{ typedReply: 4, changes_since: 41, events: [] }] } } },
      }));
      expect((await run).changes_since).toBe(41n);
    } finally { await f.client.close(); }
  });
});

// ── typed changes_since reply record (reply ID 4, brief G consumer matrix)

// The typed changes_since record is the projected envelope
// `{typedReply: 4, ...wire members}` — the wire-dict adapter now DECODES
// ID 4 into exactly this shape (`c4k/changes-since-reply.ts`, task #454);
// the reader-level contract is pinned here.
// It must decode to EXACTLY the result the legacy named record produces.
describe('typed changes_since reply record (ID 4)', () => {
  const NAMED = {
    changes_since: 41,
    gap_at: 38,
    visible_through: 5,
    events: [
      {
        repo: 'archive',
        commit_version: 41,
        tx_id: 7,
        actor: { User: 42 },
        timestamp_ns: 41,
        changes: [
          // key as msgpack bin (framing Uint8Array), value absent (nil).
          { table: 'items', key: new Uint8Array([1, 2]), op: 'Put', value: null },
          // the optional value arrives as the byte-integer array form.
          { table: 'logs', key: [3, 4], op: 'Delete', value: [9, 0, 8] },
        ],
      },
    ],
  };

  it('decodes the typed envelope to the same result as the named record', () => {
    const typed = { typedReply: 4, ...NAMED };
    const fromNamed = decodeChangesSince(NAMED);
    const fromTyped = decodeChangesSince(typed);
    expect(fromTyped).toEqual(fromNamed);
    expect(fromTyped).toEqual({
      changes_since: 41n,
      events: [
        {
          repo: 'archive',
          commit_version: 41n,
          tx_id: 7n,
          actor: { User: 42 },
          timestamp_ns: 41n,
          changes: [
            { table: 'items', key: new Uint8Array([1, 2]), op: 'Put', value: null },
            { table: 'logs', key: new Uint8Array([3, 4]), op: 'Delete', value: new Uint8Array([9, 0, 8]) },
          ],
        },
      ],
      gap_at: 38n,
      visible_through: 5n,
    });
    // Present-nil vs missing: an omitted optional and an explicit nil both
    // decode to `null` on both forms.
    const omitted = decodeChangesSince({ changes_since: 41, events: [] });
    const typedNil = decodeChangesSince({
      typedReply: 4,
      changes_since: 41,
      events: [],
      gap_at: null,
      visible_through: null,
    });
    expect(typedNil).toEqual(omitted);
    expect(omitted.gap_at).toBeNull();
    expect(omitted.visible_through).toBeNull();
  });

  it('decodes optional durable lineage and epoch, preserving absence on legacy replies', () => {
    const identity = decodeChangesSince({
      changes_since: 3,
      events: [],
      lineage_id: '00112233445566778899aabbccddeeff',
      history_epoch: 7,
    });
    expect(identity).toEqual({
      changes_since: 3n,
      events: [],
      gap_at: null,
      visible_through: null,
      lineage_id: '00112233445566778899aabbccddeeff',
      history_epoch: 7n,
    });
    expect(decodeChangesSince({ changes_since: 3, events: [] })).toEqual({
      changes_since: 3n,
      events: [],
      gap_at: null,
      visible_through: null,
    });
  });

  it('a WRONG reply kind and a Direct numeric-slot substitute fail malformed', () => {
    // A migration status record (typedReply 7) offered to this reader.
    expect(() => decodeChangesSince({ typedReply: 7, changes_since: 41, events: [] })).toThrow(
      'malformed changes_since payload',
    );
    // requireTyped: the legacy named record without the envelope fails.
    expect(() => decodeChangesSince(NAMED, { requireTyped: true })).toThrow(
      'malformed changes_since payload',
    );
    // The typed envelope itself passes strict mode.
    expect(decodeChangesSince({ typedReply: 4, ...NAMED }, { requireTyped: true })).toEqual(
      decodeChangesSince(NAMED),
    );
    // A missing payload record fails too.
    expect(() => decodeChangesSince(undefined)).toThrow('malformed changes_since payload');
    expect(() => decodeChangesSince(null)).toThrow('malformed changes_since payload');
  });
});
