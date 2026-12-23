/**
 * Typed errors of the strict wire-dictionary decoder (TS mirror of
 * `crates/query/shamir-query-types/src/wire/codec/strict_ids.rs::StrictIdsError`).
 *
 * `WireStrictErrorKind` has exactly five kinds, mapped to Rust variants:
 *   decode              <- StrictIdsError::Decode(_)
 *   invalid-identifier  <- StrictIdsError::InvalidIdentifier
 *   multiple-entries    <- StrictIdsError::MultipleEntries
 *   invalid-shape       <- StrictIdsError::InvalidShape
 *   positional-struct   <- StrictIdsError::PositionalStruct
 *
 * `UnsupportedRootVariantError` is a separate error outside this taxonomy.
 */

export type WireStrictErrorKind =
  | 'decode'
  | 'invalid-identifier'
  | 'multiple-entries'
  | 'invalid-shape'
  | 'positional-struct';

export class UnsupportedRootVariantError extends Error {
  readonly root: 'DbRequest' | 'DbResponse';
  readonly variant: string;

  constructor(root: 'DbRequest' | 'DbResponse', variant: string) {
    super(`${root} variant "${variant}" is outside the implemented root codec slice`);
    this.name = 'UnsupportedRootVariantError';
    this.root = root;
    this.variant = variant;
  }
}

/** Error thrown by the strict reader and the wire enum helpers. */
export class WireStrictError extends Error {
  /** Discriminant mirroring one of the five Rust `StrictIdsError` variants. */
  readonly kind: WireStrictErrorKind;

  constructor(kind: WireStrictErrorKind, message: string) {
    super(message);
    this.name = 'WireStrictError';
    this.kind = kind;
  }
}
