import { WireStrictError } from '../../../primitives/errors.js';

function decodeError(message: string): never {
  throw new WireStrictError('decode', message);
}

function isLiteralKeyArg(value: unknown): boolean {
  return typeof value === 'object' && value !== null && (value as Record<string, unknown>)['variant'] === 'LiteralKey';
}

function isKeyArrayArg(value: unknown): boolean {
  return typeof value === 'object' && value !== null
    && (value as Record<string, unknown>)['variant'] === 'Array'
    && Array.isArray((value as Record<string, unknown>)['value'])
    && ((value as Record<string, unknown>)['value'] as unknown[]).every(isLiteralKeyArg);
}

function isNavigationArg(value: unknown): boolean {
  return typeof value === 'object' && value !== null && (value as Record<string, unknown>)['variant'] === 'Navigation';
}

/** Validate one decoded FnCall payload and return it (`decode` class). */
export function validatedFnCall<T>(payload: T): T {
  validateFnCallArguments(payload);
  return payload;
}

/** Row-10 closed argument shapes (`fn_call.rs` lines 68-95): refuse a call
 * whose name/args do not match, as the `decode` class. */
function validateFnCallArguments(call: unknown): void {
  let name: unknown;
  let args: unknown;
  if (typeof call === 'string') {
    name = call;
    args = [];
  } else if (typeof call === 'object' && call !== null) {
    name = (call as Record<string, unknown>)['name'];
    args = (call as Record<string, unknown>)['args'];
  } else {
    decodeError('FnCall payload must be a name string or a Complex object');
  }
  const list = Array.isArray(args) ? args : [];
  const lower = String(name).replace(/[A-Z]/g, (ch) => ch.toLowerCase());
  if (lower === 'pick' || lower === 'omit' || lower === 'object') {
    if (list.length !== 1 || !isKeyArrayArg(list[0]!)) {
      decodeError('function requires one array of literal keys');
    }
  } else if (lower === 'has_key') {
    if (list.length !== 1 || !isLiteralKeyArg(list[0]!)) {
      decodeError('function requires exactly one literal key');
    }
  } else if (lower === 'value_nav' || lower === 'exists') {
    if (list.length !== 1 || !isNavigationArg(list[0]!)) {
      decodeError('function requires one navigation operand');
    }
  } else if (lower === 'get_path') {
    if (list.length !== 1 || !(isKeyArrayArg(list[0]!) || isNavigationArg(list[0]!))) {
      decodeError('function requires a key array or one navigation operand');
    }
  }
}
