/**
 * What each alias of a public batch will answer with: the reply carries only
 * slots and field ids, so the client keeps the names it needs.
 *
 * PLATFORM-AGNOSTIC.
 */

import { BATCH_OP_VARIANTS } from '../../wire-dict/adapters/c4m/batch-op.js';
import { shapeReadQuery } from './select-slots.js';

export interface AliasPlan {
  /** BatchOp discriminator key. */
  readonly op: string;
  readonly request: Record<string, unknown>;
  /** Repository whose dictionary names the rows. */
  readonly repo: string;
  /** Output slot -> label of a projection. */
  readonly labels?: ReadonlyMap<number, string>;
  /** Nested body (`batch` / `for_each`), aliases in slot order. */
  readonly body?: BatchPlan;
}

export type BatchPlan = ReadonlyMap<string, AliasPlan>;

/**
 * A copy of what the caller hands over, taken when it is sent: what is retried
 * and what a refusal is judged by is what was sent, whatever the caller does
 * with its own object afterwards. The non-enumerable marks (of an expression)
 * come along. What is refused when it is lowered stays the same object, and so
 * stays refused.
 */
export function snapshotRequest(value: unknown, copies: Map<object, unknown> = new Map()): unknown {
  if (typeof value !== 'object' || value === null) return value;
  const done = copies.get(value);
  if (done !== undefined) return done;
  if (Array.isArray(value)) {
    const list: unknown[] = [];
    copies.set(value, list);
    for (const item of value) list.push(snapshotRequest(item, copies));
    return list;
  }
  if (value instanceof Uint8Array) return new Uint8Array(value);
  // A `MigrationFloat` has `toJSON` too, and is frozen.
  if (Object.prototype.toString.call(value) !== '[object Object]'
    || typeof (value as { toJSON?: unknown }).toJSON === 'function') return value;
  const copy = Object.create(Object.getPrototypeOf(value) as object | null) as object;
  copies.set(value, copy);
  for (const key of Reflect.ownKeys(value)) {
    const member = Object.getOwnPropertyDescriptor(value, key) as PropertyDescriptor;
    if ('value' in member) member.value = snapshotRequest(member.value, copies);
    Object.defineProperty(copy, key, member);
  }
  return copy;
}

const OP_KEYS: ReadonlySet<string> = new Set(BATCH_OP_VARIANTS.map(([wire]) => wire));

function isRec(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

function opOf(entry: Record<string, unknown>): string {
  const keys = Object.keys(entry).filter((key) => OP_KEYS.has(key));
  if (keys.includes('update')) return 'update';
  return keys[0] ?? '';
}

export function repoOfEntry(entry: Record<string, unknown>): string {
  for (const key of ['from', 'insert_into', 'update', 'delete_from', 'set']) {
    const ref = entry[key];
    if (Array.isArray(ref) && ref.length === 2 && typeof ref[0] === 'string') return ref[0];
    if (isRec(ref) && typeof ref['repo'] === 'string') return ref['repo'];
    if (typeof ref === 'string') break;
  }
  return typeof entry['repo'] === 'string' ? entry['repo'] : 'main';
}

export function planRead(query: Record<string, unknown>): AliasPlan {
  const labels = shapeReadQuery(query).labels;
  return { op: 'from', request: query, repo: repoOfEntry(query), ...(labels ? { labels } : {}) };
}

export function planBatch(batch: unknown): BatchPlan {
  const out = new Map<string, AliasPlan>();
  const queries = isRec(batch) ? batch['queries'] : undefined;
  if (!isRec(queries)) return out;
  for (const [alias, entry] of Object.entries(queries)) {
    if (!isRec(entry)) continue;
    const label = alias.replace(/^@/, '');
    const op = opOf(entry);
    if (op === 'from') {
      out.set(label, planRead(entry));
      continue;
    }
    const nested = op === 'batch' ? entry['batch'] : op === 'for_each' ? entry['for_each'] : undefined;
    out.set(label, {
      op,
      request: entry,
      repo: repoOfEntry(entry),
      ...(nested !== undefined ? { body: planBatch(nested) } : {}),
    });
  }
  return out;
}

const KEYED_OPS: ReadonlySet<string> = new Set([
  'from', 'insert_into', 'update', 'set', 'delete_from', 'call', 'changes_since', 'get_table_schema', 'describe_table',
]);

/**
 * Repos whose data a batch reads, writes or subscribes to: the replies and
 * pushes are keyed by their field ids, so the request declares their
 * dictionaries.
 */
export function keyedReplyRepos(plan: BatchPlan, out = new Set<string>()): Set<string> {
  for (const alias of plan.values()) {
    if (KEYED_OPS.has(alias.op)) out.add(alias.repo);
    if (alias.body) keyedReplyRepos(alias.body, out);
    if (alias.op !== 'subscribe') continue;
    const push = planSubscribe(alias.request);
    for (const repo of push.repos) out.add(repo);
    if (push.reactive) keyedReplyRepos(planBatch(push.reactive), out);
  }
  return out;
}

/** What the pushes of one subscribe op are named with. */
export interface PushPlan {
  /** Repo of each source, by source ordinal. */
  readonly repos: readonly string[];
  /** The batch a reactive delivery runs; its reply is what a push carries. */
  readonly reactive?: object;
}

export function planSubscribe(entry: object): PushPlan {
  const op = entry as Record<string, unknown>;
  const sources = Array.isArray(op['subscribe']) ? (op['subscribe'] as unknown[]) : [];
  const repos = sources.map((source) => repoOfEntry({ from: isRec(source) ? source['table'] : undefined }));
  const deliver = op['deliver'];
  if (!isRec(deliver)) return { repos };
  const batch = isRec(deliver['batch']) ? deliver['batch']['batch'] : undefined;
  if (isRec(batch)) return { repos, reactive: batch };
  // The server runs a delivered call as the only operation of a batch.
  return deliver['call'] === undefined ? { repos } : { repos, reactive: { queries: { call: deliver['call'] } } };
}
