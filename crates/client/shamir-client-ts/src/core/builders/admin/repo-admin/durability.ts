import type { DurabilityOverride, NormalizedDurabilityOverride } from '../../../types/schema/ddl.js';

export type WalRetentionBudget = number | string | bigint;

const U64_MAX = 18446744073709551615n;
const U64_DECIMAL = /^(?:0|[1-9][0-9]*)$/;

/** Validate any supported exact input form and normalize to bigint. */
export function validateWalRetentionBudget(
  value: number | string | bigint,
  field = 'wal_retention_max_bytes',
): bigint {
  let exact: bigint;
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value) || value <= 0) {
      throw new RangeError(`${field} number must be a positive safe integer; use bigint for larger values`);
    }
    exact = BigInt(value);
  } else if (typeof value === 'string') {
    if (!U64_DECIMAL.test(value)) throw new RangeError(`${field} must be a canonical decimal u64 string`);
    exact = BigInt(value);
  } else if (typeof value === 'bigint') {
    exact = value;
  } else {
    throw new RangeError(`${field} must be a number, a bigint or a decimal string`);
  }
  if (exact <= 0n || exact > U64_MAX) throw new RangeError(`${field} must be in the positive u64 range`);
  return exact;
}

const U64_KEYS = [
  'wal_retention_max_bytes',
  'changelog_retention_max_age_secs',
  'changelog_retention_max_bytes',
] as const;

export function durabilityOverride(value: DurabilityOverride): NormalizedDurabilityOverride {
  const out: Record<string, unknown> = { ...value };
  for (const key of U64_KEYS) {
    const limit = value[key];
    if (limit !== undefined) out[key] = validateWalRetentionBudget(limit, key);
  }
  return out as NormalizedDurabilityOverride;
}
