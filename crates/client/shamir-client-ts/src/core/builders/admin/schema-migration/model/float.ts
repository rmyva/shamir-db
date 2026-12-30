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
const FLOAT = Symbol.for('@shamir/client.float');

export class MigrationFloat {
  /** The value, stored verbatim (no normalization; `-0` preserved). */
  readonly value: number;
  /** Keeps the compiler from taking `{ value: 2 }` for a float. */
  private declare readonly isFloat: true;

  constructor(value: number) {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new TypeError(
        'migrationFloat: bound must be a finite number ' +
          '(canonical format v1 rejects non-finite f64 bounds)',
      );
    }
    this.value = value;
    // Not enumerable: it is not a member of the form.
    Object.defineProperty(this, FLOAT, { value: true });
    Object.freeze(this);
  }

  toString(): string {
    // Object.is distinguishes the negative zero for an honest debug string.
    return Object.is(this.value, -0) ? 'MigrationFloat(-0)' : `MigrationFloat(${this.value})`;
  }
}

/**
 * `value` as a float, whatever it looks like: `float(5)`, `float(-0)`,
 * `float(1e300)`. It stands wherever a value of a record, a condition or a
 * call does; without it an integral number is an integer.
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
