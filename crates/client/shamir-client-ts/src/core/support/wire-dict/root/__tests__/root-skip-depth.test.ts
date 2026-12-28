import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS, DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../../ids/generated/ids.gen.js';
import { MAX_SKIP_DEPTH, SLICE_DEPTH_BUDGET, StrictReader } from '../../primitives/reader.js';
import { SLICE_STRUCTS, SLICE_EXT_ENUMS } from '../../ids/generated/nested.gen.js';
import type { RootStructField } from '../common.js';
import { decodeDbRequest } from '../request.js';
import { readSliceValue } from '../nested.js';
import { decodeDbResponse } from '../response.js';

interface RootVariant {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

interface SliceStructTable {
  readonly fields: readonly RootStructField[];
}

const SLICE_STRUCT_TABLES = SLICE_STRUCTS as unknown as Readonly<Record<string, SliceStructTable>>;
const SLICE_EXT_ENUMS_TABLES = SLICE_EXT_ENUMS as unknown as Readonly<Record<string, { readonly variants: readonly { readonly fields: readonly RootStructField[] }[] }>>;
const REQUEST_IDS = DB_REQUEST_IDS as unknown as Readonly<Record<string, RootVariant>>;
const RESPONSE_IDS = DB_RESPONSE_IDS as unknown as Readonly<Record<string, RootVariant>>;
const REQUEST_FIELDS = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>;
const RESPONSE_FIELDS = DB_RESPONSE_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>;

function bytes(...parts: readonly (readonly number[] | Uint8Array)[]): Uint8Array {
  const length = parts.reduce((sum, part) => sum + part.length, 0);
  const out = new Uint8Array(length);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

function deepArrays(depth: number): Uint8Array {
  const out = new Uint8Array(depth + 1);
  out.fill(0x91, 0, depth);
  out[depth] = 0xc0;
  return out;
}


function rootPayload(variantId: number, payload: Uint8Array): Uint8Array {
  return bytes([0x81, variantId], payload);
}

function payloadMap(...entries: readonly (readonly [number, Uint8Array])[]): Uint8Array {
  const body: number[][] = [[0x80 | entries.length]];
  for (const [key, value] of entries) body.push([key], Array.from(value));
  return bytes(...body);
}

function assertDepthError(run: () => unknown, what: string, slice = false): void {
  try {
    run();
    expect.unreachable('over-budget nesting must be rejected');
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect(error).toMatchObject({
      name: 'WireStrictError',
      kind: 'decode',
      message: `${what}: nested ${slice ? 'slice ' : ''}depth budget exceeded`,
    });
    expect(error).not.toBeInstanceOf(RangeError);
  }
}

function assertWireError(run: () => unknown): void {
  try {
    run();
    expect.unreachable('malformed typed input must be rejected');
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect(error).toMatchObject({ name: 'WireStrictError', kind: 'decode' });
    expect(error).not.toBeInstanceOf(RangeError);
  }
}

function shapeStatsRow(shapeHex: Uint8Array): Uint8Array {
  return payloadMap([0, shapeHex], [1, new Uint8Array([0])], [2, new Uint8Array([0])], [3, new Uint8Array([0])]);
}

function shapeStatsPage(rows: Uint8Array): Uint8Array {
  return payloadMap(
    [0, rows],
    [1, payloadMap([0, new Uint8Array([0])], [1, new Uint8Array([0])], [2, new Uint8Array([0])])],
    [2, new Uint8Array([0])], [3, new Uint8Array([0xc2])],
  );
}
describe('root skip depth budget', () => {
  it('keeps the typed-slice and physical skip bounds distinct', () => {
    expect(SLICE_DEPTH_BUDGET).toBe(6); // round C4k remainder: ReadQuery admitted, the derived graph budget moved 5 -> 6 (ReadQuery -> Select -> SelectItem -> SelectExpr -> SelectExprValue)
    expect(MAX_SKIP_DEPTH).toBe(256);
  });

  it('accepts at the derived generated root-to-expression limit and rejects one past', () => {
    const request = REQUEST_IDS['create_cursor'];
    const rootFields = REQUEST_FIELDS['create_cursor'];
    const readQueryFields = SLICE_STRUCT_TABLES['ReadQuery']?.fields;
    const selectFields = SLICE_STRUCT_TABLES['Select']?.fields;
    const selectItemFields = SLICE_EXT_ENUMS_TABLES['SelectItem']?.variants[6]?.fields;
    const exprFields = SLICE_EXT_ENUMS_TABLES['SelectExpr']?.variants[0]?.fields;
    if (request === undefined || rootFields === undefined || readQueryFields === undefined || selectFields === undefined || selectItemFields === undefined || exprFields === undefined) {
      throw new Error('generated SelectExpr root tables changed');
    }
    expect(rootFields[2]?.type).toBe('ReadQuery');
    expect(readQueryFields[1]?.type).toBe('Select');
    expect(selectFields[0]?.type).toBe('SelectItem');
    expect(selectItemFields[0]?.type).toBe('SelectExpr');
    expect(exprFields[0]?.type).toBe('SelectExpr');

    const expressionBudget = SLICE_DEPTH_BUDGET - 3;
    expect(expressionBudget).toBe(3);
    // SelectExpr field leaf with the NUMERIC field-id path `[1]`
    // (select_expr_tests.rs: the `path` member is the IdPath grammar).
    const leaf = new Uint8Array([0x81, 0x04, 0x81, 0x00, 0x91, 0x01]);
    const wrapAdd = (inner: Uint8Array): Uint8Array => bytes([0x81, 0x00, 0x82, 0x00], inner, [0x01], leaf);
    const expressionAtDepth = (frames: number): Uint8Array => {
      let expression: Uint8Array = leaf;
      for (let i = 1; i < frames; i += 1) expression = wrapAdd(expression);
      return expression;
    };
    // The SelectItem Expression payload carries the required alias member 1
    // (read/core/select.rs `validate_select_items`: alias == ordinal).
    const expressionItem = (expression: Uint8Array): Uint8Array => bytes([0x81, 0x06, 0x82, 0x00], expression, [0x01, 0x00]);
    const selectValue = (expression: Uint8Array): Uint8Array => bytes([0x82, 0x00, 0x91], expressionItem(expression), [0x01, 0xc2]);
    const queryStruct = (expression: Uint8Array): Uint8Array => payloadMap(
      [0, new Uint8Array([0xa5, 0x75, 0x73, 0x65, 0x72, 0x73])],
      [1, selectValue(expression)],
    );
    // Member 4 `scopes` is mandatory at v5 (db_message.rs CreateCursor; the
    // SS B.6 scope table `[[repo, bin16]]`).
    const scopesValue = bytes([0x91, 0x92, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0xc4, 0x10], new Uint8Array(16));
    const rootFrame = (expression: Uint8Array): Uint8Array => rootPayload(request.id, payloadMap(
      [0, new Uint8Array([4])],
      [1, new Uint8Array([0xa3, 0x64, 0x62, 0x30])],
      [2, queryStruct(expression)],
      [3, new Uint8Array([50])],
      [4, scopesValue],
    ));

    const deepestAccepted = decodeDbRequest(rootFrame(expressionAtDepth(expressionBudget)));
    expect(deepestAccepted).toMatchObject({ op: 'create_cursor', query: { select: { items: [{ variant: 'expr' }] } } });
    assertDepthError(() => decodeDbRequest(rootFrame(expressionAtDepth(expressionBudget + 1))), 'SelectExpr', true);
  });

  it('bounds the CreateReplicationProfileOp -> ReplStream -> ReplScope chain at the derived budget', () => {
    const profileFields = SLICE_STRUCT_TABLES['CreateReplicationProfileOp']?.fields;
    const streamFields = SLICE_STRUCT_TABLES['ReplStream']?.fields;
    const scopeFields = SLICE_STRUCT_TABLES['ReplScope']?.fields;
    if (profileFields === undefined || streamFields === undefined || scopeFields === undefined) {
      throw new Error('generated replication tables changed');
    }
    expect(profileFields[1]?.type).toBe('ReplStream');
    expect(streamFields[0]?.type).toBe('ReplScope');
    expect(scopeFields[0]?.wire).toBe('db');
    // Depth trace over `root/payload.ts` (`readStructPayload` ->
    // `readFieldValue` -> the slice codec of `root/nested.ts`): one
    // `readSliceValue` level per generated-graph frame —
    // CreateReplicationProfileOp, then its `streams` ReplStream member,
    // then ReplStream's `scope` ReplScope member; ReplScope's string
    // terminals consume nothing. Rooted at the derived budget the chain
    // consumes exactly three levels, so the accepted chain depth is
    // SLICE_DEPTH_BUDGET - 3 and one level less strands ReplScope at 0.
    const chainDepth = SLICE_DEPTH_BUDGET - 3;
    expect(chainDepth).toBe(3);
    // 82 {0: "x", 1: [81 {0: 81 {0: "db"}}]} — the profile with one stream
    // whose scope carries only the required `db` (the `repo`/`table`
    // options and the `direction`/`mode` defaults are omitted).
    const frame = new Uint8Array([
      0x82, 0x00, 0xa1, 0x78, 0x01, 0x91, 0x81, 0x00, 0x81, 0x00, 0xa2, 0x64, 0x62,
    ]);
    expect(readSliceValue(new StrictReader(frame), 'CreateReplicationProfileOp', chainDepth)).toEqual({
      create_replication_profile: 'x',
      streams: [{ scope: { db: 'db', repo: null, table: null }, direction: 'pull', mode: 'read_only' }],
    });
    assertDepthError(
      () => readSliceValue(new StrictReader(frame), 'CreateReplicationProfileOp', chainDepth - 1),
      'ReplScope',
      true,
    );
  });

  it('skips an unknown field within the 256-container TOTAL ledger and resumes at the following known member', () => {
    const variant = REQUEST_IDS['create_scram_user'];
    const fields = REQUEST_FIELDS['create_scram_user'];
    if (variant === undefined || fields === undefined) throw new Error('generated request tables changed');
    // The ledger counts EVERY container of the frame (Rust `push_frame`):
    // the root variant map and the payload map are levels 1-2, so the
    // unknown member may carry 254 containers; one more refuses.
    const frame = (depth: number): Uint8Array => rootPayload(variant.id, payloadMap(
      [4, deepArrays(depth)], [0, new Uint8Array([0xa1, 0x61])], [1, new Uint8Array([0xa1, 0x70])],
      [2, new Uint8Array([0x90])], [3, new Uint8Array([0xc0])],
    ));
    expect(decodeDbRequest(frame(MAX_SKIP_DEPTH - 2))).toMatchObject({ op: 'create_scram_user', name: 'a', password: 'p' });
    expect(fields[0]?.wire).toBe('name');
    assertDepthError(() => decodeDbRequest(frame(MAX_SKIP_DEPTH - 1)), 'create_scram_user');
  });

  it('a supported payload variant with deep arrays fails as a BOUNDED typed decode, not the unsupported path', () => {
    // Round C4m admitted `execute`, so NO unsupported payload variant remains
    // in either root (every non-unit variant has a member-map or enum
    // reader): the unsupported-skip path is unreachable on decode. The deep
    // array at `execute.query_version` now fails through the TYPED member
    // read — a bounded WireStrictError decode, never a RangeError.
    const variant = REQUEST_IDS['execute'];
    if (variant === undefined) throw new Error('generated execute id missing');
    const frame = (depth: number): Uint8Array => rootPayload(variant.id, payloadMap([0, deepArrays(depth)], [1, new Uint8Array([9])]));
    assertWireError(() => decodeDbRequest(frame(MAX_SKIP_DEPTH)));
    assertWireError(() => decodeDbRequest(frame(MAX_SKIP_DEPTH + 1)));
  });

  it('rejects 100,000 nested arrays iteratively in unknown-member skips and known typed slices', () => {
    const deep = deepArrays(100_000);
    const unknown = REQUEST_IDS['create_scram_user'];
    const supported = REQUEST_IDS['execute'];
    const known = RESPONSE_IDS['shape_stats_page'];
    if (unknown === undefined || supported === undefined || known === undefined || RESPONSE_FIELDS['shape_stats_page'] === undefined) {
      throw new Error('generated tables changed');
    }
    const knownFields = RESPONSE_FIELDS['shape_stats_page'];
    if (knownFields === undefined) throw new Error('generated response fields changed');
    expect(knownFields[0]?.type).toBe('ShapeStatsPage');
    const unknownFrame = rootPayload(unknown.id, payloadMap(
      [4, deep], [0, new Uint8Array([0xa1, 0x61])], [1, new Uint8Array([0xa1, 0x70])],
      [2, new Uint8Array([0x90])], [3, new Uint8Array([0xc0])],
    ));
    assertDepthError(() => decodeDbRequest(unknownFrame), 'create_scram_user');
    // The C4m execute admission removed the unsupported-skip route; the deep
    // array now rides a SUPPORTED payload member read (iterative, bounded).
    assertWireError(() => decodeDbRequest(rootPayload(supported.id, payloadMap([0, deep], [1, new Uint8Array([9])]))));
    const nested = rootPayload(known.id, payloadMap([0, shapeStatsPage(bytes([0x91], shapeStatsRow(deep)))]));
    assertWireError(() => decodeDbResponse(nested));
  });

  it('rejects a known root terminal mismatch as decode without labeling it a slice-depth failure', () => {
    const variant = REQUEST_IDS['create_scram_user'];
    const fields = REQUEST_FIELDS['create_scram_user'];
    if (variant === undefined || fields === undefined) throw new Error('generated request tables changed');
    expect(fields[0]?.wire).toBe('name');
    const frame = rootPayload(variant.id, payloadMap([0, deepArrays(100_000)]));
    expect(() => decodeDbRequest(frame)).toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('skips a wide unknown array and remains aligned for the next known field', () => {
    const variant = RESPONSE_IDS['tx_rolled_back'];
    if (variant === undefined) throw new Error('generated response id missing');
    const siblingCount = 5_000;
    const siblings = new Uint8Array(siblingCount + 3);
    siblings[0] = 0xdc;
    siblings[1] = siblingCount >> 8;
    siblings[2] = siblingCount & 0xff;
    siblings.fill(0, 3);
    const frame = rootPayload(variant.id, payloadMap([1, siblings], [0, new Uint8Array([9])]));
    expect(decodeDbResponse(frame)).toEqual({ kind: 'tx_rolled_back', tx_handle: 9 });
  });
});
