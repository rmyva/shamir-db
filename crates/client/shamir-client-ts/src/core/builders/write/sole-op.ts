/**
 * The operations that read the server itself: each has to be the only one of a
 * plain batch. The server refuses any other form without naming the reason, so
 * the batch builder and the client say it before anything is sent.
 *
 * PLATFORM-AGNOSTIC.
 */

type Rec = Record<string, unknown>;

const SOLE_OPS = ['read_log', 'read_audit', 'server_metrics'] as const;

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function entriesOf(batch: unknown): Rec[] {
  if (!isRec(batch) || !isRec(batch['queries'])) return [];
  return Object.values(batch['queries']).filter(isRec);
}

function soleOpOf(entry: Rec): string | undefined {
  return SOLE_OPS.find((op) => Object.hasOwn(entry, op));
}

/** The first such operation in a body under `entry`: a sub-batch, a loop or a delivery. */
function soleOpUnder(entry: Rec): string | undefined {
  const delivered = isRec(entry['deliver']) ? entry['deliver']['batch'] : undefined;
  const bodies = [entry['batch'], entry['for_each'], isRec(delivered) ? delivered['batch'] : undefined];
  for (const inner of bodies.flatMap(entriesOf)) {
    const op = soleOpOf(inner) ?? soleOpUnder(inner);
    if (op !== undefined) return op;
  }
  return undefined;
}

/**
 * Why `batch` cannot be sent as it is because of such an operation, `undefined`
 * when nothing is wrong. `inTransaction`: it goes to an open transaction.
 */
export function soleOpMisuse(batch: unknown, inTransaction = false): string | undefined {
  const entries = entriesOf(batch);
  let own: string | undefined;
  for (const entry of entries) {
    const nested = soleOpUnder(entry);
    if (nested !== undefined) return `${nested} cannot stand in a nested batch, a loop or a delivery`;
    own ??= soleOpOf(entry);
  }
  if (own === undefined) return undefined;
  if (inTransaction || (batch as Rec)['transactional'] === true) return `${own} cannot run in a transaction`;
  return entries.length === 1 ? undefined : `${own} has to be the only operation of its batch`;
}
