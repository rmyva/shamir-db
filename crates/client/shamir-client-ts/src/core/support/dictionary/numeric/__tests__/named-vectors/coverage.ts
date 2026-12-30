import { readFileSync } from 'node:fs';
import { DB_REQUEST_IDS, DB_RESPONSE_IDS } from '../../../../wire-dict/ids/generated/ids.gen.js';
import { SLICE_ENUMS, SLICE_EXT_ENUMS } from '../../../../wire-dict/ids/generated/nested.gen.js';
import { BATCH_OP_VARIANTS } from '../../../../wire-dict/adapters/c4m/batch-op.js';
import { FILTER_VARIANTS } from '../../../../wire-dict/adapters/impl/c4d/bridge/lower-filter.js';
import { TYPED_REPLY_IDS } from '../../../../wire-dict/adapters/impl/c4k/query-record.js';
import { decodeDbRequest } from '../../../../wire-dict/root/request.js';
import { decodeDbResponse } from '../../../../wire-dict/root/response.js';

const FILTER_VALUE_VARIANT_WIRES = (JSON.parse(readFileSync(
  new URL('../../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json', import.meta.url),
  'utf8',
)) as { types: { FilterValue: { variants: { wire: string }[] } } }).types.FilterValue.variants.map((v) => v.wire);
const FILTER_VALUE_VARIANTS = new Set(FILTER_VALUE_VARIANT_WIRES);
const REQUIRED_FILTER_VALUE_VARIANTS = FILTER_VALUE_VARIANT_WIRES;
const REQUIRED_FILTER_VALUE_EXPRESSIONS = [
  'expr:$ref', 'expr:$query', 'expr:$param', 'expr:$fn', 'expr:$fn:args', 'expr:$expr', 'expr:$cond', 'expr:$switch-case',
] as const;
const FILTER_VALUE_EXPRESSION_VARIANTS: Readonly<Record<string, string>> = Object.freeze({
  '$ref': 'FieldRef',
  '$query': 'QueryRef',
  '$param': 'Param',
  '$fn': 'FnCall',
  '$expr': 'Expr',
  '$cond': 'Cond',
  '$switch-case': 'Cond',
});

const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null;

function hexBytes(hex: string): Uint8Array {
  return Buffer.from(hex, 'hex');
}

function collectLabels(value: unknown, found = new Set<string>(), isRoot = true, filterValueContext = false): Set<string> {
  if (Array.isArray(value)) {
    for (const item of value) collectLabels(item, found, false, filterValueContext);
  } else if (record(value)) {
    const variant = value['variant'];
    const isFilterValue = filterValueContext && typeof variant === 'string' && FILTER_VALUE_VARIANTS.has(variant);
    if (typeof variant === 'string') {
      found.add(variant);
      if (isFilterValue) found.add(`value:${variant}`);
    }
    if (typeof value['func'] === 'string') found.add(`agg:${value['func']}`);
    if (typeof value['typedReply'] === 'number') found.add(`typed:${value['typedReply']}`);
    if (isFilterValue && variant === 'FnCall' && record(value['call'])) {
      const call = value['call'];
      if (call['variant'] === 'Complex' && Array.isArray(call['args']) && call['args'].length > 0) {
        found.add('expr:$fn:args');
      }
    }
    if (typeof value['op'] === 'string') found.add(`op:${value['op']}`);
    if (isRoot && typeof value['op'] === 'string') found.add(`root:${value['op']}`);
    if (isRoot && typeof value['kind'] === 'string') found.add(`root:${value['kind']}`);
    const nestedFilterValueContext = filterValueContext || (typeof variant === 'string' &&
      (FILTER_VARIANTS.includes(variant) || ['aggregate', 'aggregate_fn', 'function'].includes(variant)));
    for (const item of Object.values(value)) collectLabels(item, found, false, nestedFilterValueContext);
  }
  return found;
}

function normalizeCoverageLabel(label: string): string[] {
  const separator = label.indexOf(':');
  if (separator < 0) return [label];
  const category = label.slice(0, separator);
  const variant = label.slice(separator + 1);
  if (category === 'filter') {
    if (variant.startsWith('value-compare:')) return ['filter:value_compare'];
    if (variant === 'switchCase') return ['filter:switchCase', 'expr:$switch-case'];
    return [`filter:${variant.replaceAll('-', '_')}`];
  }
  if (category === 'expr') {
    const mapped = FILTER_VALUE_EXPRESSION_VARIANTS[variant.split(':')[0]!];
    return mapped === undefined ? [label] : [label, `value:${mapped}`];
  }
  if (category === 'select') {
    const normalized = variant.replaceAll('-', '_');
    if (['count', 'sum', 'avg', 'min', 'max'].includes(normalized)) {
      return ['select:aggregate', `agg:${normalized}`];
    }
    return [`select:${normalized}`];
  }
  return [label];
}

/** Assert complete generated-variant coverage and verify every label against its row's wire bytes. */
export function checkCoverage(rows: readonly Record<string, unknown>[]): void {
  const required = new Set<string>();
  for (const [name] of BATCH_OP_VARIANTS) required.add(`op:${name}`);
  for (const name of FILTER_VARIANTS) required.add(`filter:${name}`);
  for (const wire of SLICE_EXT_ENUMS.SelectItem.variants.map((v) => v.wire)) required.add(`select:${wire}`);
  for (const name of SLICE_ENUMS.AggFunc) required.add(`agg:${name}`);
  for (const name of Object.keys(DB_REQUEST_IDS)) required.add(`root:${name}`);
  for (const name of Object.keys(DB_RESPONSE_IDS)) required.add(`reply:${name}`);
  for (const id of TYPED_REPLY_IDS) required.add(`typed:${id}`);
  for (const variant of REQUIRED_FILTER_VALUE_VARIANTS) required.add(`value:${variant}`);
  for (const label of REQUIRED_FILTER_VALUE_EXPRESSIONS) required.add(label);

  const covered = new Set<string>();
  const errors: string[] = [];
  for (const [index, row] of rows.entries()) {
    const covers = row['covers'];
    if (!Array.isArray(covers) || !covers.every((label) => typeof label === 'string')) {
      if (covers !== undefined) errors.push(`row ${index}: covers must be a string array`);
      continue;
    }
    if (covers.length === 0) continue;

    const hex = row['hex'];
    if (typeof hex !== 'string') {
      errors.push(`row ${index}: missing hex string`);
      continue;
    }

    const labels = covers as string[];
    const isResponse = row['kind'] === 'reply';
    let decoded: unknown;
    try {
      decoded = isResponse ? decodeDbResponse(hexBytes(hex)) : decodeDbRequest(hexBytes(hex));
    } catch {
      errors.push(`row ${index}: hex does not decode as its ${isResponse ? 'response' : 'request'} kind`);
      continue;
    }

    const found = collectLabels(decoded);
    const normalizedLabels = new Set(labels.flatMap(normalizeCoverageLabel));
    for (const label of normalizedLabels) {
      if (!required.has(label)) continue;
      const separator = label.indexOf(':');
      const category = separator < 0 ? '' : label.slice(0, separator);
      const variant = separator < 0 ? label : label.slice(separator + 1);
      const normalizedVariant = variant.replaceAll('-', '_');
      let structurallyPresent: boolean;
      if (category === 'typed') {
        structurallyPresent = found.has(`typed:${variant}`);
      } else if (category === 'agg') {
        structurallyPresent = found.has(`agg:${normalizedVariant}`);
      } else if (category === 'expr') {
        const mapped = FILTER_VALUE_EXPRESSION_VARIANTS[variant.split(':')[0]!];
        structurallyPresent = variant === '$fn:args'
          ? found.has('expr:$fn:args')
          : mapped !== undefined && found.has(`value:${mapped}`);
      } else if (category === 'op' && variant === 'read') {
        structurallyPresent = found.has('op:from');
      } else if (category === 'root') {
        structurallyPresent = found.has(`root:${normalizedVariant}`);
      } else if (category === 'reply') {
        structurallyPresent = found.has(`root:${variant}`);
      } else {
        structurallyPresent = found.has(variant) || found.has(normalizedVariant) ||
          found.has(`${category}:${normalizedVariant}`);
      }
      if (!structurallyPresent) {
        errors.push(`row ${index}: ${label} is not present in its decoded hex variant`);
      } else {
        covered.add(label);
      }
    }
  }

  const missing = [...required].filter((label) => !covered.has(label));
  if (missing.length > 0) errors.push(`missing coverage: ${missing.join(', ')}`);
  if (errors.length > 0) throw new Error(errors.join('\n'));
}
