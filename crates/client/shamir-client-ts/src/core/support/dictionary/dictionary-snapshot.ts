/**
 * Parser for the optional `dictionaries` tail of the `auth_ok` positional
 * array (FK1-D §1, task #2333): the LAST member, present at index 10 of the
 * hinted 11-member form and index 8 of the plain 9-member form (the Rust
 * `WireAuthOk` defaults — `crates/client/shamir-client/src/client/handshake/
 * wire.rs`).
 *
 * Each element is the numeric positional map
 * `{0:database, 1:repo, 2:Inc BIN16, 3:watermark, 4:complete, 5:entries}`
 * of `RepoDictionarySnapshot` (`crates/net/shamir-connect/src/common/
 * messages/wire.rs`); the same validation the Rust `SnapshotVisitor` applies
 * is mirrored here: unknown members, duplicates, a non-16-byte Inc,
 * `complete=false` with entries, zero or non-ascending or duplicate ids and
 * out-of-range names are all refusals — never silently accepted.
 *
 * PLATFORM-AGNOSTIC.
 */

import { decode as msgpackDecode } from '@msgpack/msgpack';
import type { DictionarySnapshot } from './dictionary-cache.js';

/** Maximum registered spellings per snapshot (wire.rs dictionary_caps). */
const MAX_ENTRIES = 1 << 20;
/** Maximum registered spelling length in bytes. */
const MAX_NAME_BYTES = 256;
/** `Inc` = opaque BIN16 dictionary-instance token. */
const INC_BYTES = 16;

function refuse(detail: string): never {
  throw new Error(`auth_ok.dictionaries: ${detail}`);
}

function asIndex(raw: unknown, what: string): bigint {
  if (typeof raw === 'bigint') return raw;
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && raw >= 0) return BigInt(raw);
  refuse(`${what} must be an unsigned integer, got ${typeof raw}`);
}

function asText(raw: unknown, what: string): string {
  if (typeof raw === 'string') return raw;
  refuse(`${what} must be a string, got ${typeof raw}`);
}

function asFlag(raw: unknown, what: string): boolean {
  if (typeof raw === 'boolean') return raw;
  refuse(`${what} must be a boolean, got ${typeof raw}`);
}

/** Parse one snapshot map into the typed `DictionarySnapshot`. */
function parseSnapshot(raw: unknown, index: number): DictionarySnapshot {
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw) || raw instanceof Uint8Array) {
    refuse(`snapshot ${index} must be a positional map`);
  }
  const members = raw as Record<string, unknown>;
  let database: string | undefined;
  let repo: string | undefined;
  let incarnation: Uint8Array | undefined;
  let watermark: bigint | undefined;
  let complete: boolean | undefined;
  let entries: [bigint, string][] | undefined;
  for (const key of Object.keys(members)) {
    const member = Number(key);
    if (!Number.isInteger(member) || member < 0 || member > 5) {
      refuse(`snapshot ${index} has an unknown member ${key} (0..=5)`);
    }
    switch (member) {
      case 0: database = asText(members[key], `snapshot ${index} member 0 (database)`); break;
      case 1: repo = asText(members[key], `snapshot ${index} member 1 (repo)`); break;
      case 2: {
        const inc = members[key];
        if (!(inc instanceof Uint8Array) || inc.length !== INC_BYTES) {
          refuse(`snapshot ${index} member 2 (Inc) must be a 16-byte bin`);
        }
        incarnation = inc;
        break;
      }
      case 3: watermark = asIndex(members[key], `snapshot ${index} member 3 (watermark)`); break;
      case 4: complete = asFlag(members[key], `snapshot ${index} member 4 (complete)`); break;
      default: {
        const list = members[key];
        if (!Array.isArray(list)) {
          refuse(`snapshot ${index} member 5 (entries) must be an array`);
        }
        entries = (list as unknown[]).map((entry, position) => {
          if (!Array.isArray(entry) || entry.length !== 2) {
            refuse(`snapshot ${index} entry ${position} must be an [F, name] pair`);
          }
          return [asIndex(entry[0], `snapshot ${index} entry ${position} id`),
            asText(entry[1], `snapshot ${index} entry ${position} name`)] as [bigint, string];
        });
      }
    }
  }
  if (database === undefined) refuse(`snapshot ${index} is missing member 0 (database)`);
  if (repo === undefined) refuse(`snapshot ${index} is missing member 1 (repo)`);
  if (incarnation === undefined) refuse(`snapshot ${index} is missing member 2 (Inc)`);
  if (watermark === undefined) refuse(`snapshot ${index} is missing member 3 (watermark)`);
  if (complete === undefined) refuse(`snapshot ${index} is missing member 4 (complete)`);
  const list = entries ?? [];
  if (!complete && list.length > 0) {
    refuse(`snapshot ${index} member 5 must be empty when member 4 (complete) is false`);
  }
  if (list.length > MAX_ENTRIES) {
    refuse(`snapshot ${index} member 5 exceeds the entry cap`);
  }
  let previous = 0n;
  const names = new Set<string>();
  for (const [id, name] of list) {
    if (id === 0n) refuse(`snapshot ${index} entry id must be nonzero`);
    if (id <= previous) {
      refuse(`snapshot ${index} entries must be strictly ascending by id`);
    }
    previous = id;
    const byteLength = new TextEncoder().encode(name).length;
    if (name.length === 0 || byteLength > MAX_NAME_BYTES) {
      refuse(`snapshot ${index} name length out of range`);
    }
    if (names.has(name)) {
      refuse(`snapshot ${index} duplicate name '${name}' (bijection required)`);
    }
    names.add(name);
  }
  return { database, repo: repo as string, incarnation: incarnation as Uint8Array, watermark: watermark as bigint, complete: complete as boolean, entries: list };
}

/** The snapshots a host's own transport was delivered, as msgpack. */
export function decodeDictionarySnapshots(bytes: Uint8Array): DictionarySnapshot[] {
  return parseAuthDictionaries(msgpackDecode(bytes, { useBigInt64: true }));
}

/**
 * Parse the decoded `auth_ok.dictionaries` tail (the LAST array member).
 * Absent (`undefined`/`null`) yields `[]` — a pre-delivery server omits the
 * member. Any present non-array is a refusal.
 */
export function parseAuthDictionaries(raw: unknown): DictionarySnapshot[] {
  if (raw === undefined || raw === null) return [];
  if (!Array.isArray(raw)) {
    refuse('the dictionaries tail must be an array of snapshots');
  }
  return (raw as unknown[]).map((snapshot, index) => parseSnapshot(snapshot, index));
}
