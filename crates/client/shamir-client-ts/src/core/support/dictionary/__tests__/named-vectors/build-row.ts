/** One case -> one `request` row: the named object of the builder and the bytes the client sends. */

import { toNamedRequest, type RootRequest } from '../../../../builders/named/index.js';
import { encodeDbRequest } from '../../../wire-dict/root/request.js';
import { lowerForWire } from '../../dictionary-execute.js';
import { NumericSession } from '../../numeric/session.js';
import { cacheOf, readOnlyServer, type DictionaryName } from './support/dictionaries.js';
import { namesOfRequest, noResults } from './support/names.js';

export interface NamedCase {
  readonly name: string;
  /** What the case is for, as `Type:variant` of the wire dictionary (`coverage.ts`). */
  readonly covers: readonly string[];
  readonly request: () => object | Promise<object>;
  /** `full` when left out. */
  readonly dictionary?: DictionaryName;
}

export type Row = Record<string, unknown>;

/** The bytes the client sends for `request` when it may register nothing. */
export async function requestBytes(request: object, dictionary: DictionaryName = 'full'): Promise<Uint8Array> {
  const cache = cacheOf(dictionary);
  const sent: Uint8Array[] = [];
  await new NumericSession(cache, readOnlyServer(dictionary)).send(request, async (req, absent, ready) => {
    if (dictionary === 'full' && absent.size > 0) {
      const names = [...absent].map(([repo, missing]) => `${repo}: ${[...missing].join(', ')}`);
      throw new Error(`the full dictionary lacks names of this request (${names.join('; ')})`);
    }
    sent.push(encodeDbRequest((ready ?? lowerForWire(cache, req, absent)) as never));
    return noResults();
  });
  const [bytes] = sent;
  if (bytes === undefined || sent.length > 1) throw new Error(`the request was sent ${sent.length} times`);
  return bytes;
}

export const hexOf = (bytes: Uint8Array): string => Buffer.from(bytes).toString('hex');

export async function requestRow(testCase: NamedCase): Promise<Row> {
  const dictionary = testCase.dictionary ?? 'full';
  const request = await testCase.request();
  return {
    name: testCase.name,
    kind: 'request',
    db: 'app',
    dictionary,
    covers: testCase.covers,
    named: toNamedRequest(request as RootRequest),
    hex: hexOf(await requestBytes(request, dictionary)),
    names: await namesOfRequest(request),
  };
}
