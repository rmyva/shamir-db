/**
 * Completeness of the corpus. A label is `Type:variant` of the wire dictionary:
 * each one a request can hold needs a case that names it and whose bytes hold
 * it, or an entry in `WITHOUT_ROW`.
 */

import { readFileSync } from 'node:fs';
import { DB_REQUEST_PAYLOAD_FIELDS } from '../../../wire-dict/ids/generated/ids.gen.js';
import { StrictReader } from '../../../wire-dict/primitives/reader.js';
import { REQUEST_DEPTH_BUDGET } from '../../../wire-dict/primitives/slice-depth.js';
import type { RootPayloadFieldTables } from '../../../wire-dict/root/common.js';
import { SLICE_CODEC } from '../../../wire-dict/root/nested.js';
import { payloadReadersFromTables } from '../../../wire-dict/root/payload.js';
import { decodeDbRequest } from '../../../wire-dict/root/request.js';
import type { Row } from './build-row.js';
import { labelsIn, labelsOf, OWN_TYPES } from './support/shapes.js';

const DEFAULT = 'the default, which is left out of the bytes';
const NO_FORM = 'has no named form: functions whose arguments are keys or paths (section 8 of NAMED_FORM.md)';
const IDS = 'the migration client resolves field names itself, so the object has ids where the named form has names';

/** What no request of TypeScript holds, and why. */
export const WITHOUT_ROW: Readonly<Record<string, string>> = {
  'Pagination:None': DEFAULT,
  'Temporal:latest': DEFAULT,
  'FilterValue:LiteralKey': NO_FORM,
  'FilterValue:Navigation': NO_FORM,
  'FilterValue:LiteralDocument': NO_FORM,
  'NavStep:IndexFromEnd': 'a path of `$query` counts from the front only',
  'DVal:ReflectiveKey': 'stands only in replies',
  'SchemaMigrationOp:create_index': IDS,
  'SchemaMigrationOp:add_schema_rule': IDS,
  'SchemaMigrationOp:remove_schema_rule': IDS,
};

const DICTIONARY = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);

/** Variants the dictionary has and `support/shapes.ts` lacks. */
function missingShapes(known: ReadonlySet<string>): string[] {
  const { types } = JSON.parse(readFileSync(DICTIONARY, 'utf8')) as {
    types: Record<string, { variants?: { wire: string }[] }>;
  };
  return OWN_TYPES.flatMap((type) => (types[type]?.variants ?? []).map(({ wire }) => `${type}:${wire}`))
    .filter((label) => !known.has(label))
    .map((label) => `support/shapes.ts lacks ${label} of the wire dictionary`);
}

/** The labels that `required` asks for and the rows do not prove, and every wrong label, one line each. */
export function provenLabels(
  rows: readonly Row[],
  required: ReadonlySet<string>,
  labelsOfRow: (row: Row) => ReadonlySet<string>,
  without: Readonly<Record<string, string>> = {},
): string[] {
  const errors: string[] = [];
  const proven = new Set<string>();
  for (const row of rows) {
    const covers = row['covers'] as readonly string[];
    let found: ReadonlySet<string> = new Set();
    try {
      found = labelsOfRow(row);
    } catch (error) {
      errors.push(`${String(row['name'])}: ${String(error)}`);
    }
    for (const label of covers) {
      if (!required.has(label)) errors.push(`${String(row['name'])}: there is no ${label}`);
      else if (!found.has(label)) errors.push(`${String(row['name'])}: its bytes hold no ${label}`);
      else proven.add(label);
    }
  }
  for (const label of required) {
    if (!proven.has(label) && !Object.hasOwn(without, label)) errors.push(`no row for ${label}`);
  }
  for (const label of Object.keys(without)) {
    if (!required.has(label) || proven.has(label)) errors.push(`${label} needs no exception`);
  }
  return errors;
}

const BATCH_READERS = payloadReadersFromTables(
  DB_REQUEST_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables,
  SLICE_CODEC,
  REQUEST_DEPTH_BUDGET,
);

/** The client writes batches that nest deeper than its own `decodeDbRequest` reads. */
function decoded(row: Row): unknown {
  const bytes = new Uint8Array(Buffer.from(row['hex'] as string, 'hex'));
  const { op } = row['named'] as { op: string };
  if (op !== 'execute' && op !== 'tx_execute') return decodeDbRequest(bytes);
  const reader = new StrictReader(bytes);
  // `{number of the request: members}`.
  reader.readMapHeader();
  reader.readU64();
  const members = BATCH_READERS[op]!(reader);
  reader.finish();
  return { op, ...members };
}

/** What the `request` rows lack. */
export function requestCoverage(rows: readonly Row[]): string[] {
  const required = labelsOf('DbRequest');
  return [
    ...missingShapes(required),
    ...provenLabels(
      rows,
      required,
      (row) => labelsIn('DbRequest', decoded(row)),
      WITHOUT_ROW,
    ),
  ];
}
