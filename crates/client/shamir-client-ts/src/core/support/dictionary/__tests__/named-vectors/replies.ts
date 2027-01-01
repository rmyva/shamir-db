/**
 * `reply` rows: the bytes of the server and what the client gives its caller
 * for them. A reply is named by its request, so a row says which `request` row
 * it answers.
 *
 * A refusal reaches the caller as an error. Its row has `kind` of the reply,
 * `code`, the client's words as `message`, `faults` with the names the client
 * found in `fields`, and the positions of a visibility timeout.
 */

import { readFileSync } from 'node:fs';
import { VisibilityError } from '../../../../visibility/errors.js';
import { ShamirDbError } from '../../../errors.js';
import { fieldIdToKey } from '../../../wire-dict/adapters/impl/c4e/dval.js';
import { TYPED_REPLY_IDS } from '../../../wire-dict/adapters/impl/c4k/query-record.js';
import { DB_RESPONSE_IDS } from '../../../wire-dict/ids/generated/ids.gen.js';
import type { WireKey, WireValue } from '../../../wire-dict/primitives/reader.js';
import { WireWriter } from '../../../wire-dict/primitives/writer.js';
import { decodeDbResponse } from '../../../wire-dict/root/response.js';
import { createNumericExecutor } from '../../numeric/executor.js';
import { ADMIN_MEMBERS, LIST_MEMBERS } from '../../numeric/service-records.js';
import { hexOf, type Row } from './build-row.js';
import { provenLabels } from './coverage.js';
import { cacheOf } from './support/dictionaries.js';
import { bytes, RECORD_ID } from './support/requests.js';
import { tag } from './tags.js';

export interface ReplyCase {
  readonly name: string;
  /** Name of the `request` row it answers. */
  readonly answers: string;
  readonly covers: readonly string[];
  readonly reply: Uint8Array;
}

type Members = Record<string, unknown>;

// ── Replies as the server writes them ───────────────────────────────

function encoded(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

type Entry = readonly [key: WireKey, value: WireValue];

const map = (entries: readonly Entry[]): WireValue => ({ entries: entries.map(([key, value]) => ({ key, value })) });

/** `values` by their position. */
const numbered = (values: readonly WireValue[]): WireValue => map(values.map((value, index): Entry => [index, value]));

/** Data keyed by field ids. */
const fields = (entries: readonly (readonly [id: bigint, value: WireValue])[]): WireValue =>
  map(entries.map(([id, value]): Entry => [fieldIdToKey(id), value]));

/** A row of data: `{22: ...}` a record, `{23: ...}` columns, `{24: ...}` a result without names. */
const row = (kind: 22 | 23 | 24, value: WireValue, id?: string): WireValue =>
  map([[kind, map(id === undefined ? [[0, value]] : [[0, value], [1, id]])]]);

const whole = (entries: Parameters<typeof fields>[0]): WireValue => row(22, encoded(fields(entries)), RECORD_ID);
const columns = (values: readonly WireValue[], id?: string): WireValue => row(23, numbered(values), id);

/** A result: member 1 has the records, member 4 the value. */
const records = (...rows: WireValue[]): WireValue => map([[1, rows]]);
const valued = (value: WireValue): WireValue => map([[1, []], [4, value]]);

/** The result of a write that was committed as `version`. */
const written = (version: number): WireValue =>
  map([[0, map([[0, 1], [1, 0], [5, version - 1], [6, version], [7, true], [8, 0]])], [1, []]]);

const batch = (...results: WireValue[]): Uint8Array => encoded(map([[
  DB_RESPONSE_IDS.batch.id,
  map([[0, map([
    [0, 1],
    [1, numbered(results)],
    [2, [results.map((_, slot) => slot)]],
    [4, 5],
  ])]]),
]]));

/** The same batch around the bytes of one record. */
const batchAround = (record: string): Uint8Array =>
  new Uint8Array(Buffer.from(`81038100840001018100810191${record}029191000405`, 'hex'));

/** A refusal: the members of a fault by their numbers. */
const refusal = (fault: readonly Entry[]): Uint8Array => encoded(map([[DB_RESPONSE_IDS.error.id, map(fault)]]));

// ── The shared vectors ──────────────────────────────────────────────

const VECTORS = new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
);

/** Kind of a reply -> the request it answers. */
const REQUEST_OF: Readonly<Record<string, string>> = {
  pong: 'ping',
  visibility_observed: 'wait_for_visibility',
  as_of_visibility_timeout: 'read as of a version',
  batch: 'read everything',
  user_created: 'create_scram_user',
  superuser_set: 'set_superuser',
  replicator_set: 'set_replicator',
  activity_page: 'list_activity',
  shape_stats_page: 'list_shape_stats',
  shape_stats_reset: 'reset_shape_stats',
  error: 'insert',
  tx_opened: 'tx_begin',
  tx_batch: 'tx_execute',
  tx_committed: 'tx_commit',
  tx_rolled_back: 'tx_rollback',
  repl: 'repl hello',
  change_password_challenge: 'change_password_challenge',
  change_password_ok: 'change_password_verify keep_active',
  cursor_page: 'create_cursor',
  cursor_closed: 'cancel_cursor',
  ddl_op_status: 'get_ddl_op_status',
  cancel_outcome: 'cancel_request',
  status: 'status',
  record: 'get_record',
  auth_keys_listed: 'list_auth_keys',
  auth_key_enrollment_challenge: 'begin_auth_key_enrollment',
  auth_key_added: 'add_auth_key',
  auth_key_revoked: 'revoke_auth_key',
  sessions_ended: 'logout',
  rest_session_opened: 'open_rest_session',
  rest_nonces_issued: 'issue_rest_nonces',
  read_log: 'read_log',
  read_audit: 'read_audit',
  server_metrics: 'server_metrics',
};

const SCHEMA_OPERATIONS: Readonly<Record<string, string>> = {
  52: 'set_table_schema', 53: 'add_schema_rule', 54: 'remove_schema_rule', 55: 'get_table_schema',
};
const BACKUP_OPERATIONS: Readonly<Record<string, string>> = {
  start: 'start_backup', status: 'backup_status', cancel: 'cancel_backup',
};

/** Typed reply -> the operation it answers; a function where several share one reply. */
const OPERATION_OF: Readonly<Record<number, string | ((record: Members) => string | undefined)>> = {
  0: 'start_export',
  1: 'export_status',
  2: 'cancel_export',
  4: 'changes_since',
  5: 'application_schema_apply',
  6: 'application_schema_plan',
  7: 'application_schema_status',
  8: 'replication_status',
  11: 'list_subscriptions',
  12: 'list_publications',
  13: 'list_indexes',
  15: ({ op_kind }) => (op_kind === 'describe_repo' ? 'describe_repo' : 'alter_repo'),
  16: ({ op_kind }) => String(op_kind),
  17: ({ op_kind }) => String(op_kind),
  18: ({ schemaTag }) => SCHEMA_OPERATIONS[String(schemaTag)],
  20: ({ op_kind }) => `${String(op_kind)}_buffer_config`,
  21: (record) => (record['0'] === 60 ? 'interner_dump' : 'interner_touch'),
  25: 'describe_table',
  26: ({ target }) => (target === 'validators' ? 'list_validators of the server' : `list_${String(target)}`),
  27: ({ op_kind }) => BACKUP_OPERATIONS[String(op_kind)],
};

/** The records of a decoded batch reply, by operation. */
function recordsOf(reply: Uint8Array): readonly (readonly Members[])[] {
  const { response } = decodeDbResponse(reply) as unknown as { response?: { results?: Record<string, { records?: Members[] }> } };
  return Object.values(response?.results ?? {}).map((result) => result.records ?? []);
}

interface Vector {
  readonly name: string;
  readonly kind: string;
  readonly type: string;
  readonly hex: string;
}

function fromVector({ name, type, hex }: Vector): ReplyCase[] {
  if (type === 'DbResponse') {
    const reply = new Uint8Array(Buffer.from(hex, 'hex'));
    const { kind } = decodeDbResponse(reply);
    const answers = REQUEST_OF[kind];
    if (answers === undefined) throw new Error(`${name}: no request for a reply ${kind}`);
    return [{ name, answers, covers: [`DbResponse:${kind}`], reply }];
  }
  const reply = batchAround(hex);
  const record: Members = recordsOf(reply)[0]?.[0] ?? {};
  const { typedReply } = record;
  if (typeof typedReply !== 'number') return [];
  const operation = OPERATION_OF[typedReply];
  const answers = typeof operation === 'function' ? operation(record) : operation;
  if (answers === undefined) throw new Error(`${name}: no request for the typed reply ${typedReply}`);
  return [{ name, answers, covers: [`TypedReply:${typedReply}`], reply }];
}

function sharedVectors(): ReplyCase[] {
  const types = ['DbResponse', 'TypedReplyDto', 'QueryRecord'];
  return (JSON.parse(readFileSync(VECTORS, 'utf8')) as Vector[])
    .filter(({ kind, type }) => kind === 'accept' && types.includes(type))
    .flatMap(fromVector);
}

/** The shared status, whose repository gets limits of its own: `effective` is member 2, `stored` member 3. */
function statusWithLimits(): Uint8Array {
  const vectors = JSON.parse(readFileSync(VECTORS, 'utf8')) as Vector[];
  const parts = vectors.find(({ name }) => name === 'dbresponse-status-sample')?.hex.split('028003c004');
  if (parts?.length !== 2) throw new Error('the shared status has no repository without limits');
  // A limit travels as a text.
  const limits = hexOf(encoded(map([[1, '4096'], [4, '60'], [5, String((1n << 64n) - 1n)]])));
  return new Uint8Array(Buffer.from(parts.join(`02${limits}03${limits}04`), 'hex'));
}

// ── Results of administration, which come without names ─────────────

const FLAGS: ReadonlySet<string> = new Set(['created', 'existed', 'unique', 'sorted', 'ok']);
const NUMBERS: ReadonlySet<string> = new Set([
  'group_id', 'dropped_group_id', 'purged', 'size', 'abi', 'functions', 'imports', 'exports',
]);

/** Only the naming is under test: any value of about the right kind serves. */
function sample(member: string): WireValue {
  if (member === 'journal_holds') return [['hold-7', 'alice', 'f1', 'n1', 12, 60], ['hold-8', null, null, null, 13, 61]];
  if (Object.hasOwn(LIST_MEMBERS, member)) return ['one', 'two'];
  if (NUMBERS.has(member)) return 7;
  return FLAGS.has(member) ? true : `the ${member}`;
}

function adminReplies(): ReplyCase[] {
  const lists = Object.entries(LIST_MEMBERS)
    .map(([list, members]): [string, readonly (readonly string[])[]] => [`list_${list}`, [members]]);
  return [...Object.entries(ADMIN_MEMBERS), ...lists].flatMap(([operation, forms]) =>
    forms.map((members, form) => ({
      name: `reply ${operation}${form === 0 ? '' : ` in form ${form + 1}`}`,
      answers: operation,
      covers: ['Row:result', `AdminReply:${operation}`],
      reply: batch(records(row(24, members.map(sample)))),
    })));
}

// ── Rules of a schema ───────────────────────────────────────────────

/** `{number: {0: value}}`: a reference, or an expression. */
const part = (variant: number, value: WireValue): WireValue => map([[variant, map([[0, value]])]]);
const reference = (...path: number[]): WireValue => part(7, path);
const calling = (name: string, ...args: WireValue[]): WireValue => part(9, map([[1, map([[0, name], [1, args]])]]));

/** The rule for one field; member 12 is its default. */
const rule = (id: number, type: string, ...members: readonly Entry[]): WireValue =>
  map([[0, [id]], [1, type], ...members]);

/** The schema of `users`, for `get_table_schema`. */
const schemaOf = (...rules: WireValue[]): Uint8Array =>
  batch(records(map([[18, map([[0, 55], [1, map([[0, 'users'], [1, 'main'], [2, rules], [3, 4]])]])]])));

// ── Rows of data ────────────────────────────────────────────────────

const found = (age: number): WireValue => map([[0, records(whole([[1n, 'x'], [3n, age]]))]]);

const groupedReply = batch(records(columns(['Paris', 'Rome', 3])), records(), records());

const own: readonly ReplyCase[] = [
  {
    name: 'reply grouped aliases',
    answers: 'read grouped city keys under distinct aliases',
    covers: ['Row:projection'],
    reply: groupedReply,
  },
  {
    name: 'reply with every kind of value',
    answers: 'read everything',
    covers: ['Row:full'],
    reply: batch(records(whole([
      [1n, 1],
      [2n, 'Ada'],
      [13n, true],
      [7n, { f64: 2.5 }],
      // TypeScript gives 5 for the float 5.0 and for the integer 5.
      [14n, { f64: 5 }],
      [15n, (1n << 53n) + 1n],
      [1n << 33n, (1n << 64n) - 1n],
      [6n, ['a', null, [-1]]],
      [8n, bytes(3)],
      [5n, fields([[300n, 'Z'], [70_000n, 5]])],
    ]))),
  },
  {
    name: 'reply with maps that look like tags and expressions',
    answers: 'read everything',
    covers: ['Row:full'],
    reply: batch(records(whole([
      [8n, fields([[9n, 'no field']])],
      [5n, fields([[16n, 'adults'], [17n, '[0].name']])],
      [6n, [fields([[10n, 1]]), fields([[10n, 1], [1n, 2]])]],
    ]))),
  },
  {
    name: 'reply with renamed columns',
    answers: 'read renamed columns',
    covers: ['Row:projection'],
    reply: batch(records(columns([37, 2]), columns([null, 0], RECORD_ID))),
  },
  {
    name: 'reply with a column named like an expression',
    answers: 'read a column named like an expression',
    covers: ['Row:projection'],
    reply: batch(records(columns(['NOW']), columns(['NOW'], RECORD_ID))),
  },
  {
    // The same rules can be set again: a whole float is one, and the names stand inside, too.
    name: 'reply with the bounds and values of rules',
    answers: 'get_table_schema',
    covers: ['TypedReply:18'],
    reply: schemaOf(
      rule(14, 'f64', [6, map([[1, { f64: 0 }]])], [7, map([[1, { f64: 0.5 }]])]),
      rule(3, 'int', [6, map([[0, 0]])], [12, map([[2, 18]])]),
      rule(5, 'map', [11, [fields([[300n, 'Z'], [70_000n, { f64: 5 }]]), null]], [12, 0]),
      rule(7, 'any', [11, [{ f64: 5 }, 5, 0.5, 'x', (1n << 64n) - 1n]], [12, map([[3, { f64: 2 }]])]),
    ),
  },
  {
    name: 'reply with the defaults of rules',
    answers: 'get_table_schema',
    covers: ['TypedReply:18'],
    reply: schemaOf(
      rule(15, 'int', [12, part(9, map([[0, 'NOW']]))]),
      rule(7, 'int', [12, calling('math/abs', reference(3))]),
      rule(4, 'string', [12, reference(5, 300)]),
      rule(6, 'list', [12, map([[6, [map([[2, 1]]), map([[3, { f64: 2 }]]), reference(5, 300)]]])]),
      // `age = 18` decides between a text and null.
      rule(2, 'string', [12, part(11, map([
        [0, map([[0, map([[0, [3]], [1, map([[2, 18]])]])]])],
        [1, map([[5, 'adult']])],
        [2, 0],
      ]))]),
    ),
  },
  {
    // A key as an argument: no request can say it, so it is marked.
    name: 'reply with a default that has no form',
    answers: 'get_table_schema',
    covers: ['TypedReply:18'],
    reply: schemaOf(rule(13, 'bool', [12, calling('has_key', part(13, 300))])),
  },
  {
    // Id 1 is `id` in one repository and `age` in the other.
    name: 'reply from two repositories',
    answers: 'read two repositories',
    covers: ['Row:full'],
    reply: batch(records(whole([[1n, 'x'], [3n, 5]])), records(whole([[1n, 5], [3n, 'Z']]))),
  },
  {
    name: 'reply from a nested batch',
    answers: 'read in a nested batch',
    covers: ['DbResponse:batch'],
    reply: batch(valued(found(37))),
  },
  {
    name: 'reply from a loop',
    answers: 'read in a loop',
    covers: ['Row:projection'],
    reply: batch(records(columns([18]), columns([65])), valued([found(18), found(65)])),
  },
  {
    name: 'reply from a function',
    answers: 'call',
    covers: ['DbResponse:batch'],
    reply: batch(valued(fields([[2n, 'Ada'], [300n, ['Z', { f64: 1.5 }]]]))),
  },
  {
    name: 'reply with a receipt',
    answers: 'insert',
    covers: ['DbResponse:batch'],
    reply: batch(written(42)),
  },
  {
    name: 'reply with a receipt in a nested batch',
    answers: 'batch in a batch',
    covers: ['Row:projection'],
    reply: batch(records(columns([37])), valued(map([[0, written(42)]]))),
  },
  {
    name: 'reply with the receipts of a loop',
    answers: 'loop in another repository',
    covers: ['DbResponse:batch'],
    reply: batch(valued([map([[0, written(42)]]), map([[0, written(43)]])])),
  },
  {
    name: 'reply with the limits of a repository',
    answers: 'status',
    covers: ['DbResponse:status'],
    reply: statusWithLimits(),
  },
  {
    name: 'reply to an id of text',
    answers: 'batch with a name and an id of text',
    covers: ['DbResponse:batch'],
    reply: batch(records()),
  },
  {
    name: 'reply with a page of a cursor',
    answers: 'create_cursor in another repository',
    covers: ['DbResponse:cursor_page'],
    reply: encoded(map([[
      DB_RESPONSE_IDS.cursor_page.id,
      map([[0, 17], [1, records(whole([[1n, 37], [2n, 'Ada']]))], [2, true]]),
    ]])),
  },
  {
    // Code 86 is `missing_required`; ids 4 and 3 are `address`, `city` of the other repository.
    name: 'reply that refuses a field',
    answers: 'insert into another repository',
    covers: ['DbResponse:error'],
    reply: refusal([[0, 86], [2, 0], [3, [4, 3]], [5, 0]]),
  },
  {
    // `validation` around `type_mismatch` and `too_long`.
    name: 'reply that refuses two fields',
    answers: 'insert',
    covers: ['DbResponse:error'],
    reply: refusal([[0, 6], [10, [
      map([[0, 87], [2, 0], [3, [3]]]),
      map([[0, 92], [2, 0], [3, [5, 300]]]),
    ]]]),
  },
];

export const replyCases = (): readonly ReplyCase[] => [...sharedVectors(), ...adminReplies(), ...own];

// ── What the caller gets ────────────────────────────────────────────

/** The members of a refusal, as a row has them. */
export function refusalOf(kind: string, error: ShamirDbError): Members {
  return {
    kind,
    code: error.code,
    message: error.detail,
    ...(error.faults.length === 0 ? {} : { faults: error.faults }),
    ...(error instanceof VisibilityError && error.requested !== undefined ? {
      requested: error.requested,
      visible_through: error.visible_through,
      blocking_version: error.blocking_version,
    } : {}),
  };
}

/** What the client gives the sender of `request` for `reply`. */
export async function answerTo(request: object, reply: Uint8Array): Promise<unknown> {
  const dictionary = reply === groupedReply ? 'empty' : 'full';
  const cache = cacheOf(dictionary);
  const client = createNumericExecutor({
    execute: async () => {
      // The read-only refresh for home and work returns an unchanged empty dictionary.
      if (dictionary === 'empty') {
        const incarnation = cache.incarnationOf('app', 'main')!;
        return batch(records(map([[21, numbered([60, incarnation, 0, []])]])));
      }
      throw new Error('the reply has an id that is not in the dictionary');
    },
    request: async () => reply,
  }, cache);
  try {
    return await client.request(request);
  } catch (error) {
    const { kind } = decodeDbResponse(reply);
    const isRefusal = kind === 'error' || kind === 'as_of_visibility_timeout';
    if (isRefusal && error instanceof ShamirDbError) return refusalOf(kind, error);
    throw error;
  }
}

export async function replyRow({ name, answers, covers, reply }: ReplyCase, request: object): Promise<Row> {
  return {
    name,
    kind: 'reply',
    db: 'app',
    dictionary: reply === groupedReply ? 'empty' : 'full',
    request: answers,
    covers,
    named: tag(await answerTo(request, reply), 'reply'),
    hex: hexOf(reply),
  };
}

/** The variants a reply row proves: by its bytes, and by its names where the bytes have none. */
function labelsOfReply(row: Row): ReadonlySet<string> {
  const reply = new Uint8Array(Buffer.from(row['hex'] as string, 'hex'));
  const labels = new Set([`DbResponse:${decodeDbResponse(reply).kind}`]);
  for (const { typedReply, rowKind } of recordsOf(reply).flat()) {
    labels.add(typedReply === undefined ? `Row:${String(rowKind)}` : `TypedReply:${String(typedReply)}`);
  }
  const { response } = row['named'] as { response?: { results?: Record<string, { records?: Members[] }> } };
  const names = Object.keys(response?.results?.['a']?.records?.[0] ?? {}).join();
  for (const [operation, forms] of Object.entries(ADMIN_MEMBERS)) {
    if (forms.some((members) => members.join() === names)) labels.add(`AdminReply:${operation}`);
  }
  for (const [list, members] of Object.entries(LIST_MEMBERS)) {
    if (members.join() === names) labels.add(`AdminReply:list_${list}`);
  }
  return labels;
}

/** What the `reply` rows lack. */
export function replyCoverage(rows: readonly Row[]): string[] {
  const required = new Set([
    ...Object.keys(DB_RESPONSE_IDS).map((kind) => `DbResponse:${kind}`),
    ...TYPED_REPLY_IDS.map((id) => `TypedReply:${id}`),
    ...['full', 'projection', 'result'].map((kind) => `Row:${kind}`),
    ...Object.keys(ADMIN_MEMBERS).map((operation) => `AdminReply:${operation}`),
    ...Object.keys(LIST_MEMBERS).map((list) => `AdminReply:list_${list}`),
  ]);
  return provenLabels(rows, required, labelsOfReply);
}
