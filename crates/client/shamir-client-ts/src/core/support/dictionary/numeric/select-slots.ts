/**
 * Output slots of a numeric ReadQuery (field-id-wire.md §5/§6): the wire
 * carries item ordinals, public labels stay client-side. Used by both the
 * request lowering and the reply naming, so the two cannot drift.
 *
 * PLATFORM-AGNOSTIC.
 */

import { WireStrictError } from '../../wire-dict/primitives/errors.js';

type Rec = Record<string, unknown>;

export interface ShapedRead {
  /** The query with ordinal aliases, `output_slots` and slot references. */
  readonly query: Rec;
  /** Output slot -> public label; `undefined` for `SELECT *`. */
  readonly labels?: ReadonlyMap<number, string>;
}

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

function asPath(field: unknown): string[] | undefined {
  if (typeof field === 'string') return [field];
  if (Array.isArray(field) && field.length > 0 && field.every((part) => typeof part === 'string')) {
    return field as string[];
  }
  return undefined;
}

function samePath(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((part, i) => part === b[i]);
}

/** The server's default output label of one select item. */
function defaultLabel(item: Rec): string {
  const path = asPath(item['field']);
  switch (item['type']) {
    case 'field': return asPath(item['path'])?.at(-1) ?? 'field';
    case 'count_all': return 'count';
    case 'aggregate':
      return (path ? `${String(item['func'])}_${path.join('.')}` : String(item['func'])).toLowerCase();
    case 'aggregate_fn': return path ? `${String(item['name'])}_${path.join('.')}` : String(item['name']);
    case 'function': return String(item['name']);
    default: return 'expr';
  }
}

export function shapeReadQuery(query: Rec): ShapedRead {
  const select = isRec(query['select']) ? query['select'] : undefined;
  const items = select && Array.isArray(select['items']) ? (select['items'] as Rec[]) : [{ type: 'all' }];
  // Already shaped (numeric aliases): the lowering is idempotent.
  if (items.some((item) => typeof item['alias'] === 'number')) return { query };
  const all = items.some((item) => item['type'] === 'all');
  const labels = new Map<number, string>();
  const slotOf = new Map<string, number>();
  const addLabel = (slot: number, label: string): void => {
    if (slotOf.has(label)) {
      throw new WireStrictError('invalid-shape', `select: duplicate output label "${label}" (give one an alias)`);
    }
    labels.set(slot, label);
    slotOf.set(label, slot);
  };
  if (!all) {
    items.forEach((item, slot) => addLabel(slot, typeof item['alias'] === 'string' ? item['alias'] : defaultLabel(item)));
  }
  const out: Rec = { ...query };
  if (select && !all) out['select'] = { ...select, items: items.map((item, slot) => ({ ...item, alias: slot })) };

  const group = isRec(query['group_by']) ? query['group_by'] : undefined;
  const groupPaths = new Map<number, string[]>();
  let outputSlots: number[] | undefined;
  if (group && Array.isArray(group['fields'])) {
    const selectedSlots = new Map<string, number>();
    const pathKey = (path: readonly string[]): string => JSON.stringify(path);
    if (!all) {
      items.forEach((item, slot) => {
        const source = item['type'] === 'field' ? asPath(item['path']) : undefined;
        if (source === undefined) return;
        const key = pathKey(source);
        if (!selectedSlots.has(key)) selectedSlots.set(key, slot);
      });
    }
    let next = items.length;
    outputSlots = (group['fields'] as unknown[]).map((field, index) => {
      const path = asPath(field);
      const reused = path === undefined ? undefined : selectedSlots.get(pathKey(path));
      if (reused !== undefined) return reused;
      const slot = next++;
      if (path !== undefined) {
        groupPaths.set(slot, path);
        const label = path.at(-1) as string;
        if (slotOf.has(label)) {
          throw new WireStrictError(
            'invalid-shape',
            `group_by.fields[${index}]: another column has the label of this key, ${JSON.stringify(label)}: `
              + 'select the key as a field, with an alias where another column has its name',
          );
        }
        slotOf.set(label, slot);
        labels.set(slot, label);
      }
      return slot;
    });
  }

  /** A field reference that names a computed or renamed output becomes `{output}`. */
  const reference = (field: unknown): unknown => {
    const path = asPath(field);
    if (all || path === undefined || path.length !== 1) return field;
    const slot = slotOf.get(path[0] as string);
    if (slot === undefined || groupPaths.has(slot)) return field;
    const item = items[slot] as Rec;
    const source = item['type'] === 'field' ? asPath(item['path']) : undefined;
    return source !== undefined && samePath(source, path) ? field : { output: slot };
  };
  const filter = (node: unknown): unknown => {
    if (!isRec(node)) return node;
    const next: Rec = { ...node };
    if (Array.isArray(next['filters'])) next['filters'] = next['filters'].map(filter);
    if (next['filter'] !== undefined) next['filter'] = filter(next['filter']);
    if (next['field'] !== undefined) next['field'] = reference(next['field']);
    return next;
  };

  if (group) {
    out['group_by'] = {
      ...group,
      ...(outputSlots !== undefined && group['output_slots'] === undefined ? { output_slots: outputSlots } : {}),
      ...(group['having'] !== undefined && group['having'] !== null ? { having: filter(group['having']) } : {}),
    };
  }
  const order = isRec(query['order_by']) ? query['order_by'] : undefined;
  if (order && Array.isArray(order['items'])) {
    out['order_by'] = {
      ...order,
      items: (order['items'] as Rec[]).map((item) => ({ ...item, field: reference(item['field']) })),
    };
  }
  return all ? { query: out } : { query: out, labels };
}
