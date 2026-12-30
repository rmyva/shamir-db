import { readFileSync } from 'node:fs';

import { QUERY_RECORD_ADAPTER } from '../../../../wire-dict/adapters/impl/c4k/query-record.js';
import { decodeDbReply } from '../../../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { StrictReader } from '../../../../wire-dict/primitives/reader.js';
import { REQUEST_DEPTH_BUDGET } from '../../../../wire-dict/primitives/slice-depth.js';
import { decodeDbResponse, encodeDbResponse } from '../../../../wire-dict/root/response.js';
import { tag } from './tags.js';

interface ReplyVector {
  readonly name: string;
  readonly kind: string;
  readonly type: string;
  readonly hex: string;
}

const VECTORS_URL = new URL(
  '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
);

function bytesFromHex(hex: string): Uint8Array {
  if (hex.length % 2 !== 0 || !/^[0-9a-f]*$/i.test(hex)) {
    throw new TypeError(`invalid vector hex: ${hex}`);
  }
  const bytes = new Uint8Array(hex.length / 2);
  for (let i = 0; i < bytes.length; i += 1) {
    bytes[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return bytes;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

export async function replyRows(): Promise<Record<string, unknown>[]> {
  const vectors = JSON.parse(readFileSync(VECTORS_URL, 'utf8')) as ReplyVector[];
  return vectors
    .filter((row) => row.kind === 'accept' && (row.type === 'DbResponse' || row.type === 'TypedReplyDto'))
    .map((row) => {
      let bytes = bytesFromHex(row.hex);
      const covers: string[] = [];
      if (row.type === 'TypedReplyDto') {
        const reader = new StrictReader(bytes);
        const record = QUERY_RECORD_ADAPTER.read(reader, REQUEST_DEPTH_BUDGET);
        reader.finish();
        if (typeof record !== 'object' || record === null || !('typedReply' in record)) {
          throw new TypeError(`typed reply vector ${row.name} did not decode to a typed reply record`);
        }
        bytes = encodeDbResponse({
          kind: 'batch',
          response: { id: 0, results: { '0': { records: [record] } }, execution_plan: [], execution_time_us: 0, edge_provenance: {} },
        } as never);
        covers.push(`typed:${record.typedReply}`);
      }

      const result = decodeDbReply(bytes);
      covers.push(`reply:${decodeDbResponse(bytes).kind}`);
      return {
        name: row.name,
        kind: 'reply',
        db: 'app',
        dictionary: 'full',
        named: tag(result),
        hex: hexOf(bytes),
        covers,
      };
    });
}
