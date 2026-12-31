/** The tags that hold one scalar (section 3 of `NAMED_FORM.md`), read strictly. */

import { base64UrlDecode } from '../../../../session-wire/proof.js';

const INTEGER = /^(?:0|-?[1-9][0-9]*)$/;
const DECIMAL = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/;
const FLOAT = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;
const NOT_FINITE: ReadonlySet<string> = new Set(['NaN', 'Infinity', '-Infinity']);

type Refusal = (reason: string) => Error;

function bytesOf(text: string, refusal: Refusal): Uint8Array {
  try {
    return base64UrlDecode(text);
  } catch {
    throw refusal('$bin takes base64url without padding, in its canonical form');
  }
}

/** The value of the tag `name` with `content`, or `undefined` when it is no tag of a scalar. */
export function scalarTag(
  name: string,
  content: unknown,
  refusal: Refusal,
): { readonly value: unknown } | undefined {
  const textOf = (form: RegExp): string => {
    if (typeof content === 'string' && form.test(content)) return content;
    throw refusal(`${name} does not take ${JSON.stringify(content)}`);
  };
  const integer = (isInRange: (value: bigint) => boolean): { readonly value: bigint } => {
    const value = BigInt(textOf(INTEGER));
    if (!isInRange(value)) throw refusal(`${name}: ${value} is out of range`);
    return { value };
  };
  switch (name) {
    case '$i64':
      return integer((value) => BigInt.asIntN(64, value) === value);
    case '$u64':
      return integer((value) => BigInt.asUintN(64, value) === value);
    case '$big':
      return integer(() => true);
    case '$dec':
      // The wire has no decimal and JavaScript no type for one: it is its text.
      return { value: textOf(DECIMAL) };
    case '$f64': {
      if (typeof content === 'string' && NOT_FINITE.has(content)) return { value: Number(content) };
      const value = Number(textOf(FLOAT));
      if (!Number.isFinite(value)) throw refusal(`${name}: ${String(content)} is no 64-bit float`);
      return { value };
    }
    case '$bin':
      return { value: bytesOf(textOf(/^/), refusal) };
    default:
      return undefined;
  }
}
