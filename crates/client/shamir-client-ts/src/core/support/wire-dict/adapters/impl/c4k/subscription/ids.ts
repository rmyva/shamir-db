/**
 * Shared subscription id/integer semantics (task #2030, lane 3).
 *
 * Every u64 subscription id, sequence number and gap position crosses the
 * JS boundary as a `SubId`: a safe non-negative `number`, or a `bigint`
 * when the value exceeds `Number.MAX_SAFE_INTEGER` (the report 451 §2
 * "routing-width oracle": sub 2^53+1 and seq u64::MAX must survive
 * exactly — never a lossy `Number` projection). Both demuxes, the
 * builders (`unsubscribe`, `from_version`), the handle and both routers
 * normalize through the SAME helpers so equal u64 values compare equal.
 *
 * PLATFORM-AGNOSTIC.
 */

/** A u64 wire value at the JS boundary: safe number or in-range bigint. */
export type SubId = number | bigint;

const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);
const U64_MAX = 0xffff_ffff_ffff_ffffn;

/**
 * Normalize a non-negative bigint u64 to `number` when it fits the safe
 * range, else keep the exact `bigint`. Values above u64::MAX are a
 * programming error and refuse.
 */
export function normalizeU64(value: bigint): SubId {
  if (value < 0n || value > U64_MAX) {
    throw new RangeError(`subscription id ${value} is outside the unsigned 64-bit range`);
  }
  return value <= MAX_SAFE_BIGINT ? Number(value) : value;
}

/**
 * Accept an already-normalized `SubId` (or an exact in-range bigint) and
 * normalize it identically on every call site. A lossy float (non-safe
 * integer, negative, fractional) is refused — a rounded id must never
 * silently alias another subscription.
 */
export function normalizeSubId(value: SubId): SubId {
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value) || value < 0) {
      throw new RangeError(`subscription id ${value} must be a non-negative safe integer`);
    }
    return value;
  }
  return normalizeU64(value);
}

/** Exact equality for two normalized `SubId` values (number/bigint mix). */
export function subIdsEqual(a: SubId, b: SubId): boolean {
  return typeof a === typeof b ? a === b : BigInt(a) === BigInt(b);
}
