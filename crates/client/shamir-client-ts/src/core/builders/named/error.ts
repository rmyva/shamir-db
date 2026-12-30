/** Where a request cannot be written in the named form, or a reply is not in it. */

/** A member name or an index of an array. */
export type Step = string | number;

/** Characters of a name that a place shows. */
const MAX_SHOWN = 64;

function stepText(step: Step): string {
  if (typeof step === 'number') return `[${step}]`;
  const chars = [...step];
  const shown = chars.length > MAX_SHOWN ? `${chars.slice(0, MAX_SHOWN).join('')}...` : step;
  return /^[A-Za-z0-9_$@-]+$/.test(step) ? `.${shown}` : `[${JSON.stringify(shown)}]`;
}

/** `$.batch.queries.adults.where.field[0]`, as the server writes a place. */
export function placeText(path: readonly Step[]): string {
  return `$${path.map(stepText).join('')}`;
}

/**
 * The named form has no place for what `toNamedRequest` was given: nothing may
 * be sent. Or what `fromNamedReply` was given is no named reply: by then the
 * request has run, so `unknownOutcome` is `true`.
 */
export class NamedFormError extends Error {
  readonly code = 'named_form';
  readonly retryable = false;

  constructor(
    /** The path to the value, such as `$.batch.queries.adults.where.value`. */
    readonly place: string,
    readonly reason: string,
    readonly unknownOutcome = false,
  ) {
    super(`${place}: ${reason}`);
    this.name = 'NamedFormError';
    Object.setPrototypeOf(this, NamedFormError.prototype);
  }
}
