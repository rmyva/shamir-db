import { ShamirDbError, dbFaultDetail, faultDetail, fieldFaults } from '../support/errors.js';
import { position } from './positions.js';

/** Codes whose refusal is a {@link VisibilityError}. */
export const VISIBILITY_CODES: ReadonlySet<string> = new Set(['as_of_visibility_timeout', 'as_of_future_version',
'as_of_below_history_floor',
  'as_of_reopen_required', 'resync_required', 'visibility_future_version', 'visibility_wait_invalid',
  'write_committed_visibility_pending']);

/** The fault code of a decoded error reply: a plain `error` frame carries
 * `code`; the `as_of_visibility_timeout` frame carries it inside its numeric
 * `fault` member (`{0: WireFault, 1..3: positions}`). */
export function responseFaultCode(response: Record<string, unknown>): string | undefined {
  if (typeof response.code === 'string') return response.code;
  const fault = response.fault;
  if (fault !== null && typeof fault === 'object' && !Array.isArray(fault)) {
    const code = (fault as { code?: unknown }).code;
    if (typeof code === 'string') return code;
  }
  return undefined;
}

/** Only AsOf timeout currently has structured positions on the wire. */
export class VisibilityError extends ShamirDbError {
  readonly requested?: bigint;
  readonly visible_through?: bigint;
  readonly blocking_version?: bigint;

  constructor(response: Record<string, unknown>) {
    // The numeric WireFault carries NO server text (FK1 §15): render the
    // prose locally from the code; a structured visibility timeout reply
    // may still carry its own local message member.
    const code = String(responseFaultCode(response));
    super(code, typeof response.message === 'string'
      ? response.message
      : dbFaultDetail(code));
    this.name = 'VisibilityError';
    Object.setPrototypeOf(this, VisibilityError.prototype);
    if (response.kind === 'as_of_visibility_timeout') {
      this.requested = position(response.requested);
      this.visible_through = position(response.visible_through);
      this.blocking_version = position(response.blocking_version);
    }
  }
}

export function responseError(response: Record<string, unknown>): Error {
  try {
    const code = String(responseFaultCode(response) ?? 'unknown');
    if (VISIBILITY_CODES.has(code)) return new VisibilityError(response);
    const faults = fieldFaults(response);
    const trace = response.op_trace;
    const ops = Array.isArray(trace) ? ` ops=[${trace.join(',')}]` : '';
    const error = new ShamirDbError(code, faultDetail(code, faults, response.numeric_limit) + ops, faults);
    return code.startsWith('unknown_fault(')
      ? Object.assign(error, { retryable: false, unknownOutcome: true })
      : error;
  } catch (error) {
    return error instanceof Error ? error : new Error(String(error));
  }
}
