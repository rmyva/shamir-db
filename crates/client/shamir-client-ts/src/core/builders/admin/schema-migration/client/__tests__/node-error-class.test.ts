import { describe, it, expect, afterEach } from 'vitest';

import { ApplicationMigrationClient } from '../client.js';
import { MigrationError } from '../error.js';
import { ApplicationMigrationSet } from '../../canonical/set.js';
import { schemaMigration, migrationDdl } from '../../model/index.js';
import { encode } from '../../../../../protocol/framing.js';
import { ShamirClient } from '../../../../../client/client.js';
import { encodeDbResponse } from '../../../../../support/wire-dict/root/response.js';
import { decodeDbRequest } from '../../../../../support/wire-dict/root/request.js';
import { decodeProofRequestFrame } from '../../../../../../session-wire/proof.js';
import {
  openFakeSessionClient,
  waitFor,
  type FakePeerSocket,
} from '../../../../../../__tests__/connection/session-wire/session-peer.js';
import { numericResponseEnvelope } from '../../../../../support/wire-dict/__tests__/numeric-envelope.js';

// Node-binding look-alike: same stable shape, DIFFERENT prototype (never
// `instanceof` the TS `ShamirDbError` of `support/errors.js`).
class NodeShamirDbError {
  name = 'ShamirDbError';
  constructor(
    readonly code: string,
    readonly detail?: string,
  ) {}
}

const IDENTITY = '1111111111111111';
const M1 = 'node-err-class-mig';
const STATUS_ALIAS = 'application_schema_status';
const APPLY_ALIAS = 'apply_application_schema_migration';

function toAdapterValue(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(toAdapterValue);
  if (value === null || typeof value !== 'object' || value instanceof Uint8Array) return value;
  const entries = Object.entries(value as Record<string, unknown>).map(([key, item]) => ({ key, value: toAdapterValue(item) }));
  return { entries };
}

function toAdapterResponse(response: Record<string, unknown>): Record<string, unknown> {
  if (response.kind !== 'batch' && response.kind !== 'tx_batch') return response;
  const batch = response.response as Record<string, unknown>;
  const results = batch['results'] as Record<string, Record<string, unknown>>;
  const adaptedResults: Record<string, unknown> = {};
  for (const [alias, result] of Object.entries(results)) {
    adaptedResults[alias] = {
      ...(Array.isArray(result['records']) ? { records: result['records'].map(toAdapterValue) } : {}),
      ...('value' in result ? { value: toAdapterValue(result['value']) } : {}),
      ...Object.fromEntries(Object.entries(result).filter(([key]) => key !== 'records' && key !== 'value')),
    };
  }
  return { ...response, response: { ...batch, id: toAdapterValue(batch['id']), results: adaptedResults } };
}

function emptyJournal(): Record<string, unknown> {
  return {
    protocol_version: 1,
    target: { database_identity: IDENTITY },
    last_applied_ordinal: 0,
    checksum_validation: 'valid',
    fence_generation: 0,
  };
}

type Behavior = (
  alias: string,
) => { ok: true; record: unknown } | { ok: false; error: unknown };

function transport(behavior: Behavior): {
  execute(
    db: string,
    batch: object,
  ): Promise<{
    id: number;
    results: Record<string, { records: Array<Record<string, never>> }>;
    execution_plan: string[][];
    execution_time_us: number;
  }>;
  readonly seenAliases: string[];
} {
  const seenAliases: string[] = [];
  return {
    seenAliases,
    async execute(_db: string, batch: object) {
      const queries = (
        batch as { queries?: Record<string, unknown> } | undefined
      )?.queries;
      // Sent batches key queries by zero-based op slot; the ALIAS is the
      // key this fake transport received — `sendSingle` builds the batch
      // through the public builder, so the entries are still the NAMED
      // wire maps (`{application_schema: true, operation, payload}`) and
      // the operation name rides the entry's own `operation` member.
      const slots = Object.keys(queries ?? {});
      const aliasOf = (slot: string): string =>
        (queries?.[slot] as { operation?: unknown })?.operation as string;
      seenAliases.push(...slots.map(aliasOf));
      for (const slot of slots) {
        const outcome = behavior(aliasOf(slot));
        if (!outcome.ok) throw outcome.error;
        return {
          id: 1,
          results: {
            [slot]: { records: [outcome.record as Record<string, never>] },
          },
          execution_plan: [],
          execution_time_us: 0,
        };
      }
      throw new Error('scripted transport received no known alias');
    },
  };
}

function makeSet(): ApplicationMigrationSet {
  return new ApplicationMigrationSet([
    schemaMigration(M1, 1n, 'create goods table', [
      migrationDdl.createTable('node_err_goods'),
    ]),
  ]);
}

async function applyError(
  behavior: Behavior,
): Promise<MigrationError | undefined> {
  const migrations = new ApplicationMigrationClient(
    transport(behavior),
    { database_identity: IDENTITY },
    makeSet(),
  );
  try {
    await migrations.applyNext('db');
  } catch (error) {
    return error as MigrationError;
  }
  return undefined;
}

async function statusError(
  behavior: Behavior,
): Promise<MigrationError | undefined> {
  const migrations = new ApplicationMigrationClient(
    transport(behavior),
    { database_identity: IDENTITY },
    makeSet(),
  );
  try {
    await migrations.status('db');
  } catch (error) {
    return error as MigrationError;
  }
  return undefined;
}

describe('definitive server rejection across ShamirDbError runtimes', () => {
  it('applyDefiniteNodeClassCodeIsTypedNotUnknown', async () => {
    const seenAliases: string[] = [];
    const caught = await applyError((alias) => {
      seenAliases.push(alias);
      return alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError(
              'schema_migration_predecessor_mismatch',
              'predecessor does not match the journal head',
            ),
          }
        : { ok: true, record: emptyJournal() };
    });
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('schema_migration_predecessor_mismatch');
    expect(caught?.serverCode).toBe('schema_migration_predecessor_mismatch');
    expect(caught?.retryable).toBe(false);
    expect(caught?.attempt).toBeUndefined();
    expect(seenAliases).toEqual([STATUS_ALIAS, APPLY_ALIAS]);
  }, 120000);

  it('readNodeClassCodeIsTyped', async () => {
    const caught = await statusError(() => ({
      ok: false,
      error: new NodeShamirDbError(
        'schema_migration_durability_unavailable',
        'journal is unreadable',
      ),
    }));
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('schema_migration_durability_unavailable');
  }, 120000);

  it('uncertainCodesAndNonCarriersStayUnknownOutcome', async () => {
    for (const failure of [
      new NodeShamirDbError('timeout', 'deferred'),
      new NodeShamirDbError('validation'),
      new NodeShamirDbError('result_too_large'),
      new NodeShamirDbError('cancelled'),
      new NodeShamirDbError('internal'),
      new NodeShamirDbError('wal_durability'),
      new NodeShamirDbError('wal_outcome_unknown'),
      new NodeShamirDbError('wal_requires_reopen'),
      new NodeShamirDbError('decode'),
      new NodeShamirDbError('unknown_fault(9999)'),
      new Error('connection reset'),
      { name: 'NotShamirDbError', code: 'schema_migration_gap', detail: 'x' },
      'schema_migration_gap',
      null,
    ]) {
      const caught = await applyError((alias) =>
        alias === APPLY_ALIAS
          ? { ok: false, error: failure }
          : { ok: true, record: emptyJournal() },
      );
      expect(caught, String(failure)).toBeInstanceOf(MigrationError);
      expect((caught as MigrationError).code).toBe('unknown_outcome');
      expect((caught as MigrationError).attempt?.migrationId).toBe(M1);
    }
  }, 120000);

  it('malformedApplyRepliesAfterSendStayUnknownOutcomeWithAttempt', async () => {
    // A nil reply record and a record without a `kind` field are both
    // malformed protocol replies AFTER the send — the apply may already
    // have taken effect, so both must surface `unknown_outcome` carrying
    // the exact frozen attempt token, never a shape error without one.
    for (const [label, record] of [
      ['nil', null],
      [
        'kind-less',
        { migration_id: M1, status: 'applied' } as Record<string, unknown>,
      ],
    ] as const) {
      const caught = await applyError((alias) =>
        alias === APPLY_ALIAS
          ? { ok: true, record }
          : { ok: true, record: emptyJournal() },
      );
      expect(caught, label).toBeInstanceOf(MigrationError);
      expect((caught as MigrationError).code).toBe('unknown_outcome');
      expect((caught as MigrationError).attempt?.migrationId).toBe(M1);
      expect((caught as MigrationError).attempt?.ordinal).toBe(1n);
      expect((caught as MigrationError).attempt?.databaseIdentity).toBe(
        IDENTITY,
      );
      expect((caught as MigrationError).attempt?.checksum).toMatch(
        /^[0-9a-f]{64}$/,
      );
    }
  }, 120000);

  it('protocolViolationAfterSendIsUnknownOutcomeNotServer', async () => {
    // A coded `protocol_violation` ShamirDbError after the apply send is a
    // malformed peer reply, not a definitive rejection: the apply may have
    // taken effect, so it must follow the unknown-outcome path with the
    // attempt token — never the `server` fallback.
    const caught = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError(
              'protocol_violation',
              'outer frame was not an envelope map',
            ),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('unknown_outcome');
    expect(caught?.attempt?.migrationId).toBe(M1);
    expect(caught?.attempt?.databaseIdentity).toBe(IDENTITY);
  }, 120000);

  it('genuineCodedRejectionStillMapsToServerUnchanged', async () => {
    // The unknown-outcome widening must not swallow a genuine coded
    // rejection: an unrecognized non-definitive carrier code still falls
    // back to `server` with the original code preserved verbatim.
    const caught = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError('some_future_code', 'refused'),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('server');
    expect(caught?.serverCode).toBe('some_future_code');
    expect(caught?.message).toBe('refused');
  }, 120000);

  it('missingDetailCarrierStillDefiniteWithSafeFallback', async () => {
    const caught = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: { name: 'ShamirDbError', code: 'schema_migration_gap' },
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('schema_migration_gap');
    expect(caught?.message).not.toContain('undefined');
  }, 120000);

  it('unsupportedServerMatchesTheCodeOnly', async () => {
    const unsupported = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError(
              'unsupported_operation',
              'client-rendered prose',
            ),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(unsupported?.code).toBe('unsupported_server');
    expect(unsupported?.serverCode).toBe('unsupported_operation');

    const other = await applyError((alias) =>
      alias === APPLY_ALIAS
        ? {
            ok: false,
            error: new NodeShamirDbError('invalid_request', 'bad payload'),
          }
        : { ok: true, record: emptyJournal() },
    );
    expect(other?.code).toBe('server');
    expect(other?.serverCode).toBe('invalid_request');
  }, 120000);
});

// ─── REAL transport regression: ShamirClient over a fake reconnect peer ─────
//
// The blocks above script a transport's thrown errors; the block below drives
// a REAL `ShamirClient` (working readLoop + WsFramer) bootstrapped through the
// reconnect flow against `openFakeSessionClient` (real crypto): the apply
// request is actually SENT as a proof frame, and the malformed replies are
// actual framed session response frames fed back through the socket.

const openedClients: ShamirClient[] = [];
afterEach(async () => {
  while (openedClients.length > 0) {
    const c = openedClients.pop()!;
    try {
      await c.close();
    } catch {
      /* socket may already be closed */
    }
  }
});

/** The proof request frames sent AFTER the two reconnect handshake frames. */
function sentRequestFrames(socket: FakePeerSocket) {
  return socket.bodySent.slice(2).map(decodeProofRequestFrame);
}

function decodeRequestAt(socket: FakePeerSocket, index: number): Record<string, unknown> {
  const frame = sentRequestFrames(socket)[index]!;
  return decodeDbRequest(frame.envelope.body) as unknown as Record<string, unknown>;
}

function requestQueries(req: Record<string, unknown>): Record<string, unknown> | undefined {
  const batch = req['batch'];
  return batch !== null &&
    typeof batch === 'object' &&
    typeof (batch as { queries?: unknown }).queries === 'object' &&
    (batch as { queries?: unknown }).queries !== null
    ? ((batch as { queries: Record<string, unknown> }).queries as Record<
        string,
        unknown
      >)
    : undefined;
}

/** Push an actual framed reply envelope for the given rid. */
function pushReply(socket: FakePeerSocket, rid: number, nested: unknown): void {
  const res = nested instanceof Uint8Array
    ? nested
    : (() => {
        const normalized = nested !== null && typeof nested === 'object' && 'kind' in nested
          ? toAdapterResponse(nested as Record<string, unknown>)
          : nested;
        return normalized !== null && typeof normalized === 'object' && 'kind' in normalized
          ? encodeDbResponse(normalized as { kind: string })
          : encode(normalized);
      })();
  socket.pushFrame(numericResponseEnvelope(rid, res));
}

/**
 * Run `applyNext` against a real reconnected `ShamirClient` in its OWN
 * session: a fresh socket, a fresh client bootstrapped through the reconnect
 * flow, a VALID framed preflight `application_schema_status` reply, then —
 * once the APPLY proof frame is actually on the wire, decoded to prove the
 * send and capture its rid — the exact observed rid is answered with
 * `nested` (possibly malformed).
 */
async function realApplyOutcome(
  nested: unknown,
): Promise<MigrationError | undefined> {
  const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });
  openedClients.push(client);
  const migrations = new ApplicationMigrationClient(
    client,
    { database_identity: IDENTITY },
    makeSet(),
  );
  const pending = migrations.applyNext('db');
  // Attach the rejection handler IMMEDIATELY so a harness failure (assertion
  // throw / waitFor bail) below can never leave an unhandled rejection;
  // the outcome stays available for the final assertions.
  let outcome: MigrationError | undefined;
  pending.then(
    () => {
      outcome = undefined;
    },
    (error: unknown) => {
      outcome = error as MigrationError;
    },
  );
  // Requests travel the claim→sign→send chain asynchronously: wait until the
  // preflight status request frame is actually on the wire.
  await waitFor(() => sentRequestFrames(socket).length >= 1, 30_000, 'status request frame');
  // Valid preflight status reply for the observed rid.
  // The status record rides the numeric typed-reply envelope (reply kind 7),
  // pre-encoded: the named adapter would re-key its members.
  pushReply(socket, sentRequestFrames(socket)[0]!.envelope.requestId ?? 1, encodeDbResponse({
    kind: 'batch',
    response: {
      id: 1,
      // Single-op batch: the numeric wire keys results by slot 0.
      results: { 0: { records: [{ typedReply: 7, ...emptyJournal() }] } },
      execution_plan: [],
      execution_time_us: 0,
    },
  } as never));
  // The apply request is only sent once the status reply resolved its slot.
  await waitFor(() => sentRequestFrames(socket).length >= 2, 30_000, 'apply request frame');
  const applyFrame = sentRequestFrames(socket)[1]!;
  const rid = applyFrame.envelope.requestId;
  if (rid === undefined) throw new Error('apply proof frame carries no rid');
  const req = decodeRequestAt(socket, 1);
  const statusReq = decodeRequestAt(socket, 0);
  const statusQueries = requestQueries(statusReq);
  expect(statusQueries).toBeDefined();
  expect(statusReq['op']).toBe('execute');
  expect(statusReq['db']).toBe('db');
  // Single-op batch: the sent queries are keyed by slot 0.
  expect(Object.keys(statusQueries!)).toEqual(['0']);
  const queries = requestQueries(req);
  expect(queries, `apply frame req shape: ${JSON.stringify(req, (_key, value) =>
    typeof value === 'bigint' ? value.toString() : value,
  )}`).toBeDefined();
  expect(req['op']).toBe('execute');
  expect(req['db']).toBe('db');
  expect(Object.keys(queries!)).toEqual(['0']);
  // Answer the exact observed rid with the (possibly malformed) nested reply.
  pushReply(socket, rid, nested);
  // The rejection handler is already attached above; drain the promise so
  // awaited errors surface identically while no rejection goes unobserved.
  await pending.catch(() => {});
  return outcome;
}

describe('real ShamirClient transport: malformed framed replies after the apply send', () => {
  it('nil, kind-less and incomplete error replies stay unknown_outcome with the attempt token', async () => {
    // Each malformed case runs in a SEPARATE session via realApplyOutcome:
    // fresh socket, a fresh client bootstrapped through the reconnect flow,
    // fresh valid preflight.
    for (const [label, nested] of [
      ['nil nested response', encode(null)],
      [
        'kind-less nested map',
        encode({ migration_id: M1, status: 'applied' }),
      ],
      ['error reply missing code', Uint8Array.of(0x81, 0x0e, 0x81, 0x01, 0xa4, 0x62, 0x6f, 0x6f, 0x6d)],
      ['error reply missing message', Uint8Array.of(0x81, 0x0e, 0x81, 0x00, 0xaa, 0x76, 0x61, 0x6c, 0x69, 0x64, 0x61, 0x74, 0x69, 0x6f, 0x6e)],
    ] as const) {
      if (!(nested instanceof Uint8Array)) throw new Error('unreachable');
      const caught = await realApplyOutcome(nested);
      expect(caught, label).toBeInstanceOf(MigrationError);
      expect((caught as MigrationError).code).toBe('unknown_outcome');
      expect((caught as MigrationError).attempt?.migrationId).toBe(M1);
      expect((caught as MigrationError).attempt?.ordinal).toBe(1n);
      expect((caught as MigrationError).attempt?.databaseIdentity).toBe(
        IDENTITY,
      );
      expect((caught as MigrationError).attempt?.checksum).toMatch(
        /^[0-9a-f]{64}$/,
      );
    }
  }, 120000);

  it('control: a valid coded error reply still maps to server with the code preserved', async () => {
    // The numeric wire carries a message-less WireFault from a closed code
    // namespace: the code survives verbatim, the prose is rendered locally.
    const caught = await realApplyOutcome({
      kind: 'error',
      code: 'access_denied',
    });
    expect(caught).toBeInstanceOf(MigrationError);
    expect(caught?.code).toBe('server');
    expect(caught?.serverCode).toBe('access_denied');
    expect(typeof caught?.message).toBe('string');
    expect(caught?.message.length).toBeGreaterThan(0);
    expect(caught?.attempt).toBeUndefined();
  }, 120000);
});
