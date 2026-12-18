/**
 * Lane A1 (task #2031, plan section 3 row A1): drift test for the frozen
 * semantic slot/role manifest of the numeric wire.
 *
 * The Rust gate (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/
 * ledger/wire_dictionary_ledger/removal_register/manifest.rs`) compares the
 * manifest file against
 * PRODUCTION (the snapshot, `ReplyTypeId` and the subscription wire
 * constants). This side compares the SAME file against the generated id
 * tables and the pinned subscription facts of the TypeScript dictionary, so
 * neither language can renumber, drop or invent a slot on its own.
 *
 * Every check is an independent recomputation: the manifest is the input,
 * the generated tables are the expectation, and a mutation of either side
 * fails. The trailing block proves the local validator can fail at all
 * (added alias, dropped case, changed id at constant count).
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import {
  DB_REQUEST_COUNT,
  DB_REQUEST_IDS,
  DB_RESPONSE_COUNT,
  DB_RESPONSE_IDS,
} from '../generated/ids.gen.js';
import {
  PUSH_KIND_IDS,
  SUBSCRIPTION_DATA_TAGS,
  SUBSCRIPTION_PUSH_FIELDS,
  SUBSCRIPTION_RESULT_VALUE_TAGS,
} from '../pinned-member-facts.js';

interface SnapshotVariant {
  readonly name: string;
  readonly wire: string;
}

interface SnapshotType {
  readonly variants?: readonly SnapshotVariant[];
}

interface Snapshot {
  readonly types: Record<string, SnapshotType>;
}

/** The part of a generated id row this test needs. */
interface HasId {
  readonly id: number;
}

/** One manifest row: `root<TAB>id<TAB>role<TAB>state`. */
interface SlotRow {
  readonly root: string;
  readonly id: number;
  readonly name: string;
  readonly state: 'live' | 'reserved';
}

const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const manifestUrl = new URL(
  '../../../../../../../../../crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/removal_register/slot_manifest.txt',
  import.meta.url,
);

const snapshot = JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot;
const manifestText = readFileSync(manifestUrl, 'utf8');

/** The closed root set, mirroring `manifest.rs::MANIFEST_ROOTS`. */
const SLOT_ROOTS = [
  'DbRequest',
  'DbResponse',
  'GrantResult',
  'PushKind',
  'ReplyRecord',
  'SubscribeGrant',
  'SubscriptionData',
  'SubscriptionDataOp',
  'SubscriptionKeyRecord',
  'SubscriptionPush',
  'SubscriptionRecord',
  'UnsubscribeGrant',
];

function parseManifest(text: string): readonly SlotRow[] {
  const rows: SlotRow[] = [];
  for (const raw of text.split('\n')) {
    const line = raw.replace(/\r$/, '');
    const trimmed = line.trim();
    if (trimmed.length === 0 || trimmed.startsWith('#')) {
      continue;
    }
    const columns = line.split('\t');
    expect(columns.length, `manifest row must have 4 columns: ${line}`).toBe(4);
    const [root = '', idText = '', name = '', state = ''] = columns;
    expect(name.length, `manifest row needs a role name: ${line}`).toBeGreaterThan(0);
    expect(['live', 'reserved'], `unknown slot state in ${line}`).toContain(state);
    const id = Number.parseInt(idText, 10);
    expect(idText, `slot ids are canonical decimal: ${line}`).toBe(String(id));
    rows.push({
      root,
      id,
      name,
      state: state === 'reserved' ? 'reserved' : 'live',
    });
  }
  return rows;
}

function rowsOf(rows: readonly SlotRow[], root: string): readonly SlotRow[] {
  return rows.filter((row) => row.root === root);
}

function liveIds(rows: readonly SlotRow[], root: string): readonly number[] {
  return rowsOf(rows, root)
    .filter((row) => row.state === 'live')
    .map((row) => row.id)
    .sort((left, right) => left - right);
}

function reservedIds(rows: readonly SlotRow[], root: string): readonly number[] {
  return rowsOf(rows, root)
    .filter((row) => row.state === 'reserved')
    .map((row) => row.id)
    .sort((left, right) => left - right);
}

/** Live rows only: a reserved row names a hole, not a wire tag. */
function namesById(rows: readonly SlotRow[], root: string): Readonly<Record<string, number>> {
  const table: Record<string, number> = {};
  for (const row of rowsOf(rows, root)) {
    if (row.state === 'live') {
      table[row.name] = row.id;
    }
  }
  return table;
}

/** Local mirror of `manifest.rs::validate_closure` + `validate_roots`. */
function assertFrozen(rows: readonly SlotRow[]): void {
  const present = [...new Set(rows.map((row) => row.root))].sort();
  expect(present).toEqual([...SLOT_ROOTS].sort());
  for (const root of SLOT_ROOTS) {
    const ids = rowsOf(rows, root)
      .map((row) => row.id)
      .sort((left, right) => left - right);
    // ReplyRecord is the sparse exception: its explicitly assigned
    // ReplyTypeId wire tags are pinned as the complete authorized set
    // (`manifest.rs::validate_closure`); every other root is the
    // contiguous slab 0..=max.
    const expected = root === 'ReplyRecord'
      ? [0, 1, 2, 3, 4, 5, 6, 7, 8, 13, 18, 25]
      : ids.map((_id, index) => index);
    expect(ids, `root ${root} must be ${root === 'ReplyRecord' ? 'the authorized sparse set' : 'the contiguous slab 0..=max'}`).toEqual(
      expected,
    );
  }
  const seen = new Set<string>();
  for (const row of rows) {
    const key = `${row.root}\u0000${row.id}`;
    expect(seen.has(key), `duplicate slot ${key}`).toBe(false);
    seen.add(key);
  }
}

/** `wire name -> {id, rust}` of a DB root, checked against the manifest. */
function assertDbRoot(
  root: string,
  table: Readonly<Record<string, unknown>>,
  count: number,
  rows: readonly SlotRow[],
): void {
  const slots = rowsOf(rows, root);
  expect(slots.length, `${root} slot count`).toBe(count);
  expect(reservedIds(rows, root), `${root} has no tombstone`).toEqual([]);
  const type = snapshot.types[root] as SnapshotType | undefined;
  const variants = type?.variants ?? [];
  expect(variants.length, `${root} snapshot variants`).toBe(count);
  const generated = Object.keys(table).length;
  expect(generated, `${root} generated keys`).toBe(count);
  for (const slot of slots) {
    const variant = variants[slot.id] as SnapshotVariant | undefined;
    expect(variant, `${root} variant at slot ${slot.id}`).toBeDefined();
    if (variant === undefined) {
      continue;
    }
    expect(slot.name, `${root} slot ${slot.id} role`).toBe(variant.name);
    const entry = table[variant.wire] as HasId | undefined;
    expect(entry, `${root} generated table is missing ${variant.wire}`).toBeDefined();
    if (entry === undefined) {
      continue;
    }
    expect(entry.id, `${root}.${variant.wire} id`).toBe(slot.id);
  }
}

/** A pinned name→tag record must equal the manifest's live rows of a root. */
function assertTagTable(
  root: string,
  table: Readonly<Record<string, number>>,
  rows: readonly SlotRow[],
): void {
  const manifest = namesById(rows, root);
  const pinned = Object.keys(table).sort();
  expect(Object.keys(manifest).sort(), `${root} role names`).toEqual(pinned);
  for (const name of pinned) {
    expect(manifest[name], `${root}.${name} tag`).toBe(table[name]);
  }
}

const rows = parseManifest(manifestText);

describe('frozen slot/role manifest', () => {
  it('manifest_shape_is_a_unique_contiguous_slab_per_root', () => {
    assertFrozen(rows);
    expect(rows.length, 'frozen slab size').toBe(106);
  });

  it('db_roots_agree_with_the_generated_id_tables', () => {
    assertDbRoot('DbRequest', DB_REQUEST_IDS, DB_REQUEST_COUNT, rows);
    assertDbRoot('DbResponse', DB_RESPONSE_IDS, DB_RESPONSE_COUNT, rows);
    expect(DB_REQUEST_COUNT, 'request root size').toBe(23);
    expect(DB_RESPONSE_COUNT, 'response root size').toBe(28);
  });

  it('reply_records_keep_the_reserved_id_and_the_live_ids', () => {
    // Ids 0-2 and 4-8 are live receipts, id 3 is the reserved legacy shape;
    // 13/18/25 are the sparse list-indexes / schema-receipt / describe-table
    // receipts (`typed_reply_id_decode.rs`).
    expect(liveIds(rows, 'ReplyRecord')).toEqual([0, 1, 2, 4, 5, 6, 7, 8, 13, 18, 25]);
    expect(reservedIds(rows, 'ReplyRecord')).toEqual([3]);
    // The grant slot reuses the WHOLE record-only hole as reserved ids.
    expect(reservedIds(rows, 'GrantResult')).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 8]);
    expect(liveIds(rows, 'GrantResult')).toEqual([9, 10]);
  });

  it('grant_and_data_tags_agree_with_the_pinned_subscription_facts', () => {
    assertTagTable('GrantResult', SUBSCRIPTION_RESULT_VALUE_TAGS, rows);
    assertTagTable('SubscriptionData', SUBSCRIPTION_DATA_TAGS, rows);
    assertTagTable('PushKind', PUSH_KIND_IDS, rows);
    // The grant tags deliberately skip the record hole: 9/10, not 0/1.
    expect(namesById(rows, 'GrantResult').Subscribe, 'subscribe grant tag').toBe(9);
    expect(namesById(rows, 'GrantResult').Unsubscribe, 'unsubscribe grant tag').toBe(10);
    expect(reservedIds(rows, 'GrantResult').length, 'record-only hole size').toBe(9);
  });

  it('push_member_ids_agree_with_the_pinned_field_table', () => {
    const slots = rowsOf(rows, 'SubscriptionPush');
    expect(slots.length, 'push member count').toBe(SUBSCRIPTION_PUSH_FIELDS.length);
    for (const field of SUBSCRIPTION_PUSH_FIELDS) {
      const slot = slots[field.id] as SlotRow | undefined;
      expect(slot, `push member ${field.id}`).toBeDefined();
      if (slot === undefined) {
        continue;
      }
      expect(slot.name, `push member ${field.id} name`).toBe(field.name);
      expect(slot.state, `push member ${field.id} is a live member`).toBe('live');
    }
  });

  it('local_validator_refuses_a_mutation_of_the_frozen_slab', () => {
    // A named alias: an unclassified root carrying a slot id.
    expect(() =>
      assertFrozen([...rows, { root: 'NamedAlias', id: 0, name: 'Alias', state: 'live' }]),
    ).toThrow();

    // A dropped case leaves a hole at constant row count minus one.
    const dropped = rows.filter((row) => !(row.root === 'DbRequest' && row.id === 2));
    expect(() => assertFrozen(dropped)).toThrow();

    // A role swap at constant count keeps the slab shape, so only the pinned
    // name-to-id comparison can see it.
    const swapped = rows.map((row) =>
      row.root === 'SubscriptionData' && row.name === 'Keys'
        ? { ...row, name: 'Records' }
        : row,
    );
    expect(() => assertTagTable('SubscriptionData', SUBSCRIPTION_DATA_TAGS, swapped)).toThrow();

    // An invented number is not canonical decimal.
    expect(() => parseManifest('PushKind\t00\tEvent\tlive\n')).toThrow();
  });
});
