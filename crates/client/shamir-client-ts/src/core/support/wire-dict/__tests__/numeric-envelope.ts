/**
 * Shared test helper: builds the numeric session frames the server-side mock
 * peers feed to the client. Production code owns the bytes through the new
 * session frame codecs in `src/session-wire/session.ts`; this
 * helper only adapts the per-test inputs to that owner.
 */

import type { SubId } from '../adapters/impl/c4k/subscription/ids.js';
import {
  pushKindId,
  type PushKindName,
  type SubscriptionPush,
} from '../adapters/impl/c4k/subscription/push.js';
import {
  encodePushSessionFrame,
  encodeSessionErrorFrame,
  encodeSessionResponseFrame,
  SESSION_ROLE_PUSH,
} from '../../../../session-wire/session.js';

export function numericResponseEnvelope(
  requestId: number | null | undefined,
  res: Uint8Array,
): Uint8Array {
  return encodeSessionResponseFrame({ requestId: requestId ?? undefined, res });
}

export function numericErrorEnvelope(
  requestId: number | null | undefined,
  error: string,
): Uint8Array {
  return encodeSessionErrorFrame({ requestId: requestId ?? undefined, error });
}

export function numericPushEnvelope(
  kind: PushKindName,
  sub: SubId,
  seq: SubId,
  options: { readonly data?: Uint8Array; readonly gapAt?: SubId } = {},
): Uint8Array {
  const push: SubscriptionPush = {
    kind,
    kindId: pushKindId(kind),
    sub,
    seq,
    ...(options.data !== undefined ? { data: options.data } : {}),
    ...(options.gapAt !== undefined ? { gapAt: options.gapAt } : {}),
  };
  return encodePushSessionFrame(push);
}

/** Tag an already encoded SubscriptionPush root bytes verbatim as role 3. */
export function numericPushEnvelopeFromPayload(payload: Uint8Array): Uint8Array {
  const out = new Uint8Array(2 + payload.length);
  out[0] = 0x92;
  out[1] = SESSION_ROLE_PUSH;
  out.set(payload, 2);
  return out;
}

/**
 * Encode a mock peer's ordinary session reply value (`{rid, res}` or
 * `{error}`) through the shared frame owner. Returns undefined for
 * auth/binding payload maps so callers keep their own binding encoder.
 */
export function mockSessionEnvelope(value: unknown): Uint8Array | undefined {
  if (value === null || typeof value !== 'object' || value instanceof Uint8Array || Array.isArray(value)) {
    return undefined;
  }
  const record = value as Record<string, unknown>;
  if ('res' in record) {
    return numericResponseEnvelope(
      record.rid as number | null | undefined,
      record.res as Uint8Array,
    );
  }
  if ('error' in record) {
    return numericErrorEnvelope(
      record.rid as number | null | undefined,
      String(record.error),
    );
  }
  return undefined;
}
