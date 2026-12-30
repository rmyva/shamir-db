/**
 * The QueryValue data lowering of the numeric dial bridge (lane A2).
 *
 * Input: what the public API accepts in a data position — an ordinary JS
 * value (`{name:"x", tags:["a"], blob:new Uint8Array(…), n:null}`).
 * Output: the `QueryValue` adapter's named form
 * (`adapters/impl/c4j/query-value.ts`): scalars untouched, arrays element-
 * wise, a MAP as `{entries:[{key,value},…]}` in insertion order (the Rust
 * `TMap` is an IndexMap, so wire order is preserved), a `bigint` above
 * `i64::MAX` as its exact decimal string in a
 * `QueryValue` slot, while a `DVal` slot keeps that `bigint` unsigned
 * (Rust `DVal::Uint`).
 *
 * Nothing in a DATA position is interpreted by key: a user field named
 * `entries`, `variant`, `op`, `f64` or `"0"` stays a user field, because the
 * map walk wraps every level (the wrapper is never confused with data).
 *
 * The ONE exception is the Rust write-operand rule (`ops/write/operand.rs`,
 * numeric wire mode), which applies to exactly four slots —
 * `InsertOp.values`, `UpdateOp.set`, `SetOp.key`, `SetOp.value` — marked by
 * `ctx.operandSlot`. There, a map carrying an executable `$`-marker
 * (`$fn`, `$param`, `$query`, `$cond`, `$expr`, `$event`) is NOT data: the Rust
 * encoder writes it as a MessagePack extension (type 1) whose payload is the
 * NUMERIC `FilterValue` frame, and its decoder REFUSES the plain map
 * ("numeric executable slot contains an unencoded operand map"). A
 * `$ref`-only map stays data (a `FieldRef` is not executable on its own),
 * exactly as `executable_map` decides. `writeQueryValueTree` writes the
 * extension from the `OperandExt` box this module produces.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { REQUEST_DEPTH_BUDGET } from '../../../../primitives/slice-depth.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { OperandExt } from '../../c4j/query-value.js';
import { sliceCodec } from '../../../slice-codec.js';
import { isPlainRecord, requirePlainObject, type BridgeContext, type LowerFn, type TypeLowerer } from './lower-schema.js';
import { isMigrationFloat } from '../../../../../../builders/admin/schema-migration/model/float.js';
import { DictionaryFieldError } from '../../../../../dictionary/dictionary-cache.js';
import { activeDictionary, resolveFieldNames } from '../field-path.js';

const I64_MAX = 0x7fff_ffff_ffff_ffffn;
const I64_MIN = -0x8000_0000_0000_0000n;

/** The six keys that make a map an EXECUTABLE operand (`operand.rs`). */
const EXECUTABLE_KEYS: readonly string[] = ['$fn', '$param', '$query', '$cond', '$expr', '$event'];

/** The seven reserved keys (`operand.rs` `RESERVED_KEYS`). */
const RESERVED_KEYS: readonly string[] = ['$ref', ...EXECUTABLE_KEYS];

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', `QueryValue: ${message}`);
}

/** True for a `FilterValue` named form that is valid at this operand node. */
function validWriteOperand(value: unknown, allowRef: boolean, label: string): void {
  if (!isPlainRecord(value)) {
    shapeError(`${label} is not a valid executable operand node`);
  }
  const variant = value['variant'];
  let children: readonly unknown[] = [];
  switch (variant) {
    case 'FieldRef':
      if (!allowRef) shapeError(`${label}: a $ref operand is not valid at this position (only inside a $fn argument)`);
      return;
    case 'FnCall': {
      const call = value['call'];
      if (typeof call === 'string') return;
      if (!isPlainRecord(call)) shapeError(`${label}: FnCall carries no callable`);
      children = Array.isArray(call['args']) ? call['args'] : [];
      for (const child of children) validWriteOperand(child, true, label);
      return;
    }
    case 'Array':
      children = Array.isArray(value['value']) ? value['value'] : [];
      for (const child of children) validWriteOperand(child, false, label);
      return;
    case 'Expr': {
      const expr = value['expr'];
      if (!isPlainRecord(expr)) shapeError(`${label}: Expr carries no expression`);
      children = Array.isArray(expr['args']) ? expr['args'] : [];
      for (const child of children) validWriteOperand(child, false, label);
      return;
    }
    case 'Cond': {
      const cond = value['cond'];
      if (!isPlainRecord(cond)) shapeError(`${label}: Cond carries no branches`);
      validWriteOperand(cond['then'], false, label);
      validWriteOperand(cond['else'], false, label);
      return;
    }
    case 'Param':
    case 'Reactive':
    case 'QueryRef':
    case 'Null':
    case 'Bool':
    case 'Int':
    case 'Float':
    case 'Binary':
    case 'String':
      return;
    default:
      shapeError(`${label}: "${String(variant)}" is not a valid executable operand node`);
  }
}

/** Encode the operand as its NUMERIC FilterValue frame (the ext payload). */
function encodeOperand(operand: Record<string, unknown>): Uint8Array {
  const writer = new WireWriter();
  sliceCodec().write(writer, 'FilterValue', operand, REQUEST_DEPTH_BUDGET);
  return writer.finish();
}

/** One map inside an operand slot: executable operand or ordinary data. */
function lowerOperandMap(
  raw: Record<string, unknown>,
  ctx: BridgeContext,
  lower: LowerFn,
  label: string,
  dval: boolean,
): unknown {
  const keys = Object.keys(raw);
  const reserved = keys.filter((key) => RESERVED_KEYS.includes(key));
  const executable = keys.filter((key) => EXECUTABLE_KEYS.includes(key));
  const isOperand = reserved.length > 0 && !(keys.includes('$ref') && executable.length === 0);
  if (!isOperand) return lowerWriteSlotEntries(raw, ctx, lower, dval);
  if (executable.length !== 1) {
    shapeError(`a reserved operand map must carry exactly one of ${EXECUTABLE_KEYS.join(', ')} (got ${executable.length})`);
  }
  const operand = lower('FilterValue', raw, ctx);
  validWriteOperand(operand, false, label);
  return new OperandExt(encodeOperand(operand as Record<string, unknown>));
}

/** Lower one map into the adapter's ordered `{entries}` form. */
function lowerEntries(raw: Record<string, unknown>, ctx: BridgeContext, lower: LowerFn, dval: boolean): unknown {
  const entries: { key: string; value: unknown }[] = [];
  for (const [key, value] of Object.entries(raw)) {
    entries.push({ key, value: value === undefined ? null : lowerQueryValue(value, ctx, lower, dval) });
  }
  return { entries };
}

/**
 * One DATA map inside a write slot (`UpdateOp.set`, `SetOp.key`/`value`):
 * the Rust write-slot `DVal` serializes map keys as the canonical `K(F)`
 * field-key BINs (`ops/write/operand.rs` `serialize_write_dval` +
 * `field_key`), so the spellings lower through the delivered dictionary
 * exactly like the INSERT row lane (FK1-D SS4) — a missing spelling fails
 * closed with a `DictionaryFieldError` naming it, before any byte is
 * written. Without an active dictionary scope (the harness `numericRequestForm`
 * lowering, which carries no context) the string-keyed data form is kept
 * and the ENCODER refuses it at the write slot (`writeWriteDVal`) —
 * nothing is sent, the same fail-closed boundary the filter lane pins.
 */
function lowerWriteSlotEntries(
  raw: Record<string, unknown>,
  ctx: BridgeContext,
  lower: LowerFn,
  dval: boolean,
): unknown {
  const dictionary = activeDictionary(ctx);
  if (dictionary === undefined) {
    if (ctx.dictionary !== undefined || (ctx.dictionaries !== undefined && ctx.dictionaries.size > 0)) {
      throw new DictionaryFieldError(Object.keys(raw)[0] ?? '');
    }
    return lowerEntries(raw, ctx, lower, dval);
  }
  const names = Object.keys(raw);
  const ids = resolveFieldNames(dictionary, names);
  const entries: { key: bigint; value: unknown }[] = [];
  for (let index = 0; index < names.length; index += 1) {
    const key = names[index] as string;
    const value = raw[key];
    entries.push({ key: ids[index] as bigint, value: value === undefined ? null : lowerQueryValue(value, ctx, lower, dval) });
  }
  return { entries };
}

/** Lower one value in a DATA position. */
function lowerQueryValue(raw: unknown, ctx: BridgeContext, lower: LowerFn, dval: boolean): unknown {
  if (raw === null || raw === undefined) return null;
  if (typeof raw === 'boolean' || typeof raw === 'string') return raw;
  if (typeof raw === 'number') {
    if (!Number.isFinite(raw)) shapeError('a non-finite number is not a data value');
    if (Number.isInteger(raw) && !Number.isSafeInteger(raw)) {
      shapeError('an integer beyond the safe range must be passed as bigint (a number would lose precision)');
    }
    return raw;
  }
  if (typeof raw === 'bigint') {
    if (raw < I64_MIN) shapeError('a bigint below i64::MIN has no integer wire form (Rust Value::Big is unsigned)');
    if (dval) return raw;
    return raw > I64_MAX ? raw.toString() : raw;
  }
  if (raw instanceof Uint8Array) return raw;
  if (isMigrationFloat(raw)) return { f64: raw.value };
  if (Array.isArray(raw)) return raw.map((item) => lowerQueryValue(item, ctx, lower, dval));
  if (isPlainRecord(raw)) {
    requirePlainObject(raw, 'a value');
    return ctx.operandSlot === true
      ? lowerOperandMap(raw, ctx, lower, 'write operand', dval)
      : lowerEntries(raw, ctx, lower, dval);
  }
  return shapeError(`a ${typeof raw} value has no QueryValue form`);
}

/** The one handler row this module owns. */
export const VALUE_HANDLERS: Readonly<Record<string, TypeLowerer>> = Object.freeze({
  QueryValue: (value, ctx, lower) => lowerQueryValue(value, ctx, lower, false),
  DVal: (value, ctx, lower) => lowerQueryValue(value, ctx, lower, true),
});
