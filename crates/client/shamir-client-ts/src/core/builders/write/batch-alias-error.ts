/** A batch builder refused an alias: the operation under it would be lost. */
export class BatchAliasError extends Error {
  readonly code = 'batch_alias';
  readonly retryable = false;

  constructor(readonly alias: string, why: string) {
    super(`batch alias "${alias}" ${why}`);
    this.name = 'BatchAliasError';
    Object.setPrototypeOf(this, BatchAliasError.prototype);
  }
}
