/** What the cases share. */

import type { Batch } from '../../../../../builders/write/batch.js';
import type { HmacSigner } from '../../../../../types/schema/ddl.js';
import { execute } from '../../../numeric/__tests__/fixtures.js';
import type { NamedCase } from '../build-row.js';

/** `hmac` is an opaque text of the named form, so one text serves every operation. */
export const TAG = 'c0'.repeat(32);
export const signer: HmacSigner = { hmacTagHex: () => TAG };

/** A record id as text. */
export const RECORD_ID = '8DfbjXLth7APvt3qQPgtf';

export const bytes = (length: number, first = 1): Uint8Array =>
  Uint8Array.from({ length }, (_, index) => (first + index) % 256);

/** `execute` with the one operation `a`. */
export const alone = (operation: object): object => execute({ a: operation });

/** `execute` with a whole batch of the builder. */
export const executing = (batch: Batch): object =>
  ({ op: 'execute', query_version: 5, db: 'app', batch: batch.build() });

interface More {
  /** The name of the operation when left out. */
  readonly name?: string;
  readonly covers?: readonly string[];
}

/** A case of the batch operation `op`, alone in its batch. */
export function operation(op: string, build: () => object, { name = op, covers = [] }: More = {}): NamedCase {
  return { name, covers: [`BatchOp:${op}`, ...covers], request: () => alone(build()) };
}

type Send = (request: object) => Promise<Record<string, unknown>>;

/** The request a function of the client sends; it never sees a reply. */
export async function sentBy(call: (send: Send) => Promise<unknown>): Promise<object> {
  const sent: object[] = [];
  const stop = new Error('only the request is wanted');
  await call(async (request) => {
    sent.push(request);
    throw stop;
  }).catch((error: unknown) => {
    if (error !== stop) throw error;
  });
  const [request] = sent;
  if (request === undefined) throw new Error('nothing was sent');
  return request;
}
