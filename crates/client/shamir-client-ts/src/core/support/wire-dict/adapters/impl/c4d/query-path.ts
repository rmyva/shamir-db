/**
 * `$query` path lowering (task #2434): the builder's path string becomes the
 * numeric `RefStep.steps` (query_ref.rs `NavStep`), typed by the operation
 * the alias names.
 *
 * PLATFORM-AGNOSTIC.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { shapeReadQuery } from '../../../../dictionary/numeric/select-slots.js';
import { dictionaryFor, resolveFieldNames } from './field-path.js';
import { BridgeUnsupportedError, isPlainRecord, type BridgeContext } from './bridge/lower-schema.js';

/** What one alias of the current body produces. */
export interface RefTarget {
  readonly kind: 'records' | 'sub' | 'loop' | 'value';
  readonly repo: string;
  /** Projection label -> output slot. */
  readonly labels?: ReadonlyMap<string, number>;
  /** Aliases of a nested body, with their operation slots. */
  readonly body?: ReadonlyMap<string, { readonly slot: number; readonly target: RefTarget }>;
}

function repoOf(entry: Record<string, unknown>): string {
  for (const key of ['from', 'insert_into', 'update', 'delete_from', 'set']) {
    const ref = entry[key];
    if (Array.isArray(ref) && ref.length === 2 && typeof ref[0] === 'string') return ref[0];
    if (isPlainRecord(ref) && typeof ref['repo'] === 'string') return ref['repo'];
    if (typeof ref === 'string') break;
  }
  return typeof entry['repo'] === 'string' ? entry['repo'] : 'main';
}

function targetOf(entry: Record<string, unknown>): RefTarget {
  const nested = entry['batch'] ?? entry['for_each'];
  if (isPlainRecord(nested) && isPlainRecord(nested['queries'])) {
    const body = new Map<string, { slot: number; target: RefTarget }>();
    Object.entries(nested['queries']).forEach(([alias, inner], slot) => {
      if (isPlainRecord(inner)) body.set(alias.replace(/^@/, ''), { slot, target: targetOf(inner) });
    });
    return { kind: entry['batch'] !== undefined ? 'sub' : 'loop', repo: 'main', body };
  }
  if (entry['call'] !== undefined) return { kind: 'value', repo: repoOf(entry) };
  let labels: Map<string, number> | undefined;
  if (entry['from'] !== undefined) {
    const slots = shapeReadQuery(entry).labels;
    if (slots !== undefined) labels = new Map([...slots].map(([slot, label]) => [label, slot]));
  }
  return { kind: 'records', repo: repoOf(entry), ...(labels !== undefined ? { labels } : {}) };
}

/** The targets of every alias of one `queries` map. */
export function refTargets(queries: Record<string, unknown>): ReadonlyMap<string, RefTarget> {
  const out = new Map<string, RefTarget>();
  for (const [alias, entry] of Object.entries(queries)) {
    if (isPlainRecord(entry) && entry['op'] === undefined) out.set(alias.replace(/^@/, ''), targetOf(entry));
  }
  return out;
}

const TOKEN = /\[(\d*)\]|\.?([^.[\]]+)/y;

type Level = 'sub' | 'loop' | 'records' | 'row' | 'value';

function levelOf(target: RefTarget): Level {
  return target.kind;
}

export function lowerQueryPath(path: string, start: RefTarget | undefined, ctx: BridgeContext): unknown[] {
  let target = start ?? { kind: 'records' as const, repo: 'main' };
  let level = levelOf(target);
  const steps: unknown[] = [];
  TOKEN.lastIndex = 0;
  while (TOKEN.lastIndex < path.length) {
    const match = TOKEN.exec(path);
    if (match === null) throw new WireStrictError('invalid-shape', `$query path "${path}" is malformed`);
    const [, index, name] = match;
    if (index !== undefined) {
      steps.push(index === '' ? 'all' : { index: Number(index) });
      if (level === 'loop') level = 'sub';
      else if (level === 'records') level = 'row';
      continue;
    }
    const field = name as string;
    if (level === 'sub' || level === 'loop') {
      const inner = target.body?.get(field.replace(/^@/, ''));
      if (inner === undefined) {
        throw new WireStrictError('invalid-shape', `$query path "${path}": no nested alias "${field}"`);
      }
      steps.push({ nestedResult: inner.slot });
      target = inner.target;
      level = levelOf(target);
    } else if (level === 'records' && field === 'records') {
      continue;
    } else if (level === 'records' && field === 'count') {
      steps.push('count');
      level = 'value';
    } else if (level === 'row' && target.labels?.has(field)) {
      steps.push({ projectedColumn: target.labels.get(field) });
      level = 'value';
    } else if (level === 'row' && field === '_id') {
      steps.push('identity');
      level = 'value';
    } else {
      const dictionary = dictionaryFor(ctx, target.repo);
      if (dictionary === undefined) {
        throw new BridgeUnsupportedError(`$query path needs a field-id resolver for repo "${target.repo}"`);
      }
      steps.push({ field: resolveFieldNames(dictionary, [field])[0] });
      level = 'value';
    }
  }
  return steps;
}
