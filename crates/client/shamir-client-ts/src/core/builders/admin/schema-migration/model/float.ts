/**
 * A float that stays one. JavaScript has one number: `2.0` is `2`, and `-0`
 * and `1e300` are integers to it. A `MigrationFloat` says that its value is a
 * float; it is written with all its bits, `-0` included.
 *
 * The canonical format v1 of a migration (`canonical/ddl.rs::encode_num`)
 * encodes a rule bound as EITHER `NumDto::Int(i64)` (tag byte 0) OR
 * `NumDto::F64(f64)` (tag byte 1 + 8 big-endian IEEE-754 bits): different
 * bytes for the same mathematical value.
 *
 * PLATFORM-AGNOSTIC.
 */

/** Registered, so that two copies of this package understand each other. */
const FLOAT: unique symbol = Symbol.for('@shamir/client.float');

export class MigrationFloat {
  /** The value, stored verbatim (no normalization; `-0` preserved). */
  readonly value: number;

  constructor(value: number) {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new TypeError('float takes a finite number');
    }
    this.value = value;
    // Not enumerable: it is not a member of the form.
    Object.defineProperty(this, FLOAT, { value: true });
    Object.freeze(this);
  }

  /** What a copy has that kept the class and lost the mark. */
  get [FLOAT](): boolean {
    return false;
  }

  /** Out of a schema that was read it computes and prints as its number. */
  valueOf(): number {
    return this.value;
  }

  /** Use the numeric value for arithmetic and normal string interpolation. */
  [Symbol.toPrimitive](_hint: string): number {
    return this.value;
  }

  toJSON(): number {
    return this.value;
  }

  toString(): string {
    // Object.is distinguishes the negative zero for an honest debug string.
    return Object.is(this.value, -0) ? 'MigrationFloat(-0)' : `MigrationFloat(${this.value})`;
  }
}

/**
 * `value` as a float, whatever it looks like: `float(5)`, `float(-0)`,
 * `float(1e300)`. It stands wherever a value does: in a record, a condition, a
 * call, the key of a page, a schema rule. Without it an integral number is an
 * integer.
 *
 * `migrationFloat` is the same function: a bound of a migration needs it
 * whenever it must be a float on purpose (`NumDto::F64`).
 */
export function migrationFloat(value: number): MigrationFloat {
  return new MigrationFloat(value);
}

/** Whether `v` is a `MigrationFloat`, of whichever copy of this package. */
export function isMigrationFloat(v: unknown): v is MigrationFloat {
  return typeof v === 'object' && v !== null && Object.hasOwn(v, FLOAT);
}

/** Whether `v` is a copy of a `MigrationFloat` that kept the class and lost the mark. */
export function isCopiedFloat(v: object): boolean {
  return FLOAT in v && !isMigrationFloat(v);
}
