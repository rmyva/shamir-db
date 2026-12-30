/**
 * The types of a request with their members and variants: from the generated
 * tables, and here for the types whose codec is written by hand. A value is
 * walked by its type, so `field` of a filter is never `field` of a select item.
 */

import { MIGRATION_OPERATION_KINDS } from '../../../../../builders/admin/schema-migration/model/index.js';
import { BATCH_OP_ENUM_PAYLOADS, BATCH_OP_VARIANTS } from '../../../../wire-dict/adapters/c4m/batch-op.js';
import { FILTER_VARIANTS } from '../../../../wire-dict/adapters/impl/c4d/bridge/lower-filter.js';
import { readGeneralDVal } from '../../../../wire-dict/adapters/impl/c4e/dval.js';
import { sliceCodec } from '../../../../wire-dict/adapters/slice-codec.js';
import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS } from '../../../../wire-dict/ids/generated/ids.gen.js';
import { SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_STRUCTS } from '../../../../wire-dict/ids/generated/nested.gen.js';
import { StrictReader } from '../../../../wire-dict/primitives/reader.js';
import { REQUEST_DEPTH_BUDGET } from '../../../../wire-dict/primitives/slice-depth.js';

interface Member {
  readonly wire: string;
  readonly type: string;
  /** A list, or a map whose values are of `type`. */
  readonly many?: true;
}

interface Shape {
  readonly members?: readonly Member[];
  readonly variants?: Readonly<Record<string, readonly Member[]>>;
}

type Members = Readonly<Record<string, unknown>>;

interface Field {
  readonly wire: string;
  readonly type: string;
  readonly vec?: boolean;
}

const I64_MAX = (1n << 63n) - 1n;

const ENUMS: Readonly<Record<string, readonly string[]>> = SLICE_ENUMS;
const TAGGED = SLICE_EXT_ENUMS as unknown as Readonly<
  Record<string, { readonly variants: readonly { readonly wire: string; readonly fields: readonly Field[] }[] }>
>;
const STRUCTS = SLICE_STRUCTS as unknown as Readonly<Record<string, { readonly fields: readonly Field[] }>>;
const ROOTS = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly Field[]>>;

const one = (wire: string, type: string): Member => ({ wire, type });
const many = (wire: string, type: string): Member => ({ wire, type, many: true });

/** Members the codec reads as another type than the tables say (`root/nested.ts`). */
const RETYPED: Readonly<Record<string, string>> = {
  'SelectItem.path': 'FieldTarget',
  'SelectExpr.path': 'FieldTarget',
  'OrderByItem.field': 'FieldTarget',
  'CreateIndexOp.functional_args': 'DVal',
};

function fromField(owner: string, { wire, type, vec }: Field): Member {
  const member = one(wire, RETYPED[`${owner}.${wire}`] ?? type);
  return vec === true ? { ...member, many: true } : member;
}

const OPERANDS: readonly Member[] = [
  one('field', 'FieldTarget'),
  one('value', 'FilterValue'),
  one('from', 'FilterValue'),
  one('to', 'FilterValue'),
  one('left', 'FilterValue'),
  one('right', 'FilterValue'),
  many('values', 'FilterValue'),
  many('expr_args', 'FilterValue'),
  many('filters', 'Filter'),
  one('filter', 'Filter'),
];

const payloadOf = new Map(BATCH_OP_VARIANTS);

/** The variants of `names`, each with the same members. */
const alike = (names: readonly string[], members: readonly Member[] = []): Record<string, readonly Member[]> =>
  Object.fromEntries(names.map((name) => [name, members]));

/** Types of hand-written codecs. The variants are named as in the wire dictionary. */
const OWN: Readonly<Record<string, Shape>> = {
  DbRequest: {
    variants: Object.fromEntries(Object.keys(DB_REQUEST_IDS).map((op) => [
      op,
      op === 'repl' ? [one('repl', 'ReplRequest')] : (ROOTS[op] ?? []).map((field) => fromField('DbRequest', field)),
    ])),
  },
  BatchRequest: {
    members: [
      one('isolation', 'IsolationLevel'),
      one('durability', 'RequestDurability'),
      one('index_visibility', 'IndexVisibility'),
      one('visibility_wait', 'VisibilityWait'),
      many('queries', 'QueryEntry'),
    ],
  },
  QueryEntry: { members: [one('op', 'BatchOp'), one('when', 'Filter')] },
  BatchOp: { variants: Object.fromEntries(BATCH_OP_VARIANTS.map(([op, payload]) => [op, [one('payload', payload)]])) },
  SubBatchOp: { members: [one('batch', 'BatchRequest'), many('bind', 'FilterValue')] },
  ForEachOp: { members: [one('over', 'FilterValue'), one('batch', 'BatchRequest')] },
  SubscribeOp: { members: [many('subscribe', 'SubscriptionSource'), one('deliver', 'DeliverMode')] },
  SubscriptionSource: { members: [one('events', 'EventMask'), one('filter', 'Filter')] },
  DeliverMode: { variants: { records: [], keys: [], batch: [one('0', 'SubBatchOp')], call: [one('0', 'CallOp')] } },
  InsertOp: { members: [many('records_idmsgpack', 'InsertRow'), one('on_conflict', 'InsertConflict')] },
  InsertRow: { members: [one('row', 'DVal')] },
  DVal: {
    variants: {
      ...alike(['Null', 'Bool', 'Int', 'Uint', 'Float', 'Binary', 'String', 'ReflectiveKey']),
      ...alike(['Array', 'Map'], [many('items', 'DVal')]),
      Executable: [one('operand', 'FilterValue')],
    },
  },
  Filter: {
    variants: { ...alike(FILTER_VARIANTS, OPERANDS), value_compare: [...OPERANDS, one('cmp', 'ValueCompareOp')] },
  },
  FieldTarget: { variants: alike(['Source', 'Output', 'RecordIdentity']) },
  FilterValue: {
    variants: {
      ...alike(['Null', 'Bool', 'Int', 'Float', 'Binary', 'String', 'Param']),
      ...alike(['LiteralKey', 'Navigation', 'LiteralDocument']),
      Array: [many('value', 'FilterValue')],
      FieldRef: [one('path', 'FieldTarget')],
      QueryRef: [many('steps', 'NavStep')],
      FnCall: [one('call', 'FnCall')],
      Expr: [one('expr', 'FilterExpr')],
      Cond: [one('cond', 'Cond')],
      Reactive: [one('field', 'ReactiveEventField')],
    },
  },
  FnCall: { variants: { Simple: [], Complex: [many('args', 'FilterValue')] } },
  FilterExpr: { members: [one('op', 'FilterExprOp'), many('args', 'FilterValue')] },
  Cond: { members: [one('if', 'Filter'), one('then', 'FilterValue'), one('else', 'FilterValue')] },
  NavStep: {
    variants: alike([
      'Field', 'Index', 'IndexFromEnd', 'All', 'Count', 'ProjectedColumn', 'Identity', 'NestedResult',
    ]),
  },
  FieldRuleDto: {
    members: [
      one('min', 'NumDto'),
      one('max', 'NumDto'),
      many('one_of', 'DVal'),
      one('default', 'FilterValue'),
      one('foreign_key', 'ForeignKeyDto'),
    ],
  },
  DurabilityOverride: {
    members: [
      one('wal_commit', 'WalCommitTier'),
      one('on_wal_retention_exceeded', 'RetentionOverflow'),
      one('replication_serve', 'ReplicationServe'),
    ],
  },
  ListActivityReq: { members: [one('scope', 'ActivityScope'), one('kind', 'ActivityKind')] },
  SchemaMigrationAdminOp: {
    variants: {
      application_schema_status: [],
      application_schema_plan: [many('migrations', 'SchemaMigrationSubmission')],
      apply_application_schema_migration: [one('migration', 'SchemaMigrationSubmission')],
    },
  },
  SchemaMigrationSubmission: { members: [many('operations', 'SchemaMigrationOp')] },
  SchemaMigrationOp: {
    variants: Object.fromEntries(MIGRATION_OPERATION_KINDS.map((op) => [op, [one('payload', payloadOf.get(op)!)]])),
  },
};

export const OWN_TYPES: readonly string[] = Object.keys(OWN);

function shapeOf(type: string): Shape | undefined {
  if (Object.hasOwn(OWN, type)) return OWN[type];
  if (Object.hasOwn(ENUMS, type)) return { variants: alike(ENUMS[type]!) };
  if (Object.hasOwn(TAGGED, type)) {
    return {
      variants: Object.fromEntries(TAGGED[type]!.variants.map(({ wire, fields }) => [
        wire,
        fields.map((field) => fromField(type, field)),
      ])),
    };
  }
  if (Object.hasOwn(STRUCTS, type)) return { members: STRUCTS[type]!.fields.map((field) => fromField(type, field)) };
  return undefined;
}

interface Opened {
  readonly variant?: string;
  readonly members: Members;
}

const isMembers = (value: unknown): value is Members => typeof value === 'object' && value !== null;

/** Stored data as `readGeneralDVal` gives it. */
function openData(value: unknown): Opened {
  const scalar = (variant: string): Opened => ({ variant, members: {} });
  if (value === null) return scalar('Null');
  if (typeof value === 'boolean') return scalar('Bool');
  if (typeof value === 'number' || typeof value === 'bigint') return scalar(value > I64_MAX ? 'Uint' : 'Int');
  if (typeof value === 'string') return scalar('String');
  if (value instanceof Uint8Array) return scalar('Binary');
  if (Array.isArray(value)) return { variant: 'Array', members: { items: value } };
  const { f64, entries, extType, data } = value as {
    f64?: number; entries?: { value: unknown }[]; extType?: number; data?: Uint8Array;
  };
  if (f64 !== undefined) return scalar('Float');
  if (entries !== undefined) return { variant: 'Map', members: { items: entries.map((entry) => entry.value) } };
  if (extType !== 1 || data === undefined) return scalar('ReflectiveKey');
  const operand = sliceCodec().read(new StrictReader(data), 'FilterValue', REQUEST_DEPTH_BUDGET);
  return { variant: 'Executable', members: { operand } };
}

function openRow(bytes: unknown): unknown {
  const reader = new StrictReader(bytes as Uint8Array);
  const row = readGeneralDVal(reader, 'row');
  reader.finish();
  return row;
}

/** The variant and the members of a decoded value. */
function open(type: string, value: unknown): Opened {
  const members: Members = isMembers(value) ? value : {};
  const variant = typeof value === 'string' ? value : members['variant'] as string | undefined;
  switch (type) {
    case 'DbRequest':
      return { variant: members['op'] as string, members: { ...members, repl: members } };
    case 'BatchOp': {
      const op = variant!;
      const payload = BATCH_OP_ENUM_PAYLOADS.has(payloadOf.get(op) ?? '') ? members[op] : members;
      return { variant: op, members: { payload } };
    }
    case 'InsertRow':
      return { members: { row: openRow(value) } };
    case 'DVal':
      return openData(value);
    case 'FieldTarget':
      // A filter has `{0: slot}` where a select item has `{output: slot}`.
      if (Array.isArray(value)) return { variant: 'Source', members };
      return { variant: 'output' in members || '0' in members ? 'Output' : 'RecordIdentity', members };
    case 'NavStep': {
      const step = typeof value === 'string' ? value : Object.keys(members)[0]!;
      return { variant: step[0]!.toUpperCase() + step.slice(1), members };
    }
    case 'FnCall':
      return { variant: typeof value === 'string' ? 'Simple' : 'Complex', members };
    case 'FilterValue':
      return variant === 'Reactive'
        ? { variant, members: { field: SLICE_ENUMS.ReactiveEventField[members['field'] as number] } }
        : { variant, members };
    case 'SchemaMigrationOp':
      return { variant: members['operation'] as string, members };
    default:
      return { variant, members };
  }
}

/** Every `Type:variant` that stands in `value`, which is of `type`. */
export function labelsIn(type: string, value: unknown, found = new Set<string>()): ReadonlySet<string> {
  const shape = shapeOf(type);
  if (shape === undefined) return found;
  const { variant, members } = open(type, value);
  let declared: readonly Member[] = shape.members ?? [];
  if (shape.variants !== undefined) {
    const own = variant === undefined ? undefined : shape.variants[variant];
    if (own === undefined) throw new Error(`${type} has no variant ${String(variant)}`);
    found.add(`${type}:${String(variant)}`);
    declared = own;
  }
  for (const { wire, type: inner, many: isMany } of declared) {
    const member = members[wire];
    if (isMany === true) {
      for (const item of isMembers(member) ? Object.values(member) : []) labelsIn(inner, item, found);
    } else if (member !== undefined && (member !== null || inner === 'DVal')) {
      labelsIn(inner, member, found);
    }
  }
  return found;
}

/** Every `Type:variant` a value of `root` can hold at any depth. */
export function labelsOf(root: string): ReadonlySet<string> {
  const labels = new Set<string>();
  const types = new Set([root]);
  // A set gives what is added while it is walked, each type once.
  for (const type of types) {
    const shape = shapeOf(type);
    const variants: Readonly<Record<string, readonly Member[]>> = shape?.variants ?? {};
    for (const variant of Object.keys(variants)) labels.add(`${type}:${variant}`);
    for (const member of [...(shape?.members ?? []), ...Object.values(variants).flat()]) types.add(member.type);
  }
  return labels;
}
