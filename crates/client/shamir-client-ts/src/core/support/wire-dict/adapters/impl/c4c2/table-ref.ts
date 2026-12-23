/**
 * The `TableRef` adapter (round C4c-2 item 2): the hand-written wire-mode
 * serde of `crates/query/shamir-query-types/src/ops/table_ref.rs`
 * (`WireTableRefVisitor`, lines 126-244).
 *
 * Wire rule (both directions, `table_ref.rs` lines 44-59 and the goldens of
 * `converted/batch_side/table_ref_tests.rs`):
 * - repo `main` encodes as the BARE table string (`NUMERIC_MAIN` line 13:
 *   `a5 "users"`);
 * - any other repo encodes as the 2-element string array `[repo, table]`
 *   (`NUMERIC_OTHER` lines 14-16: `92 a3 "hot" a8 "sessions"`);
 * - the wire-mode decoder accepts exactly those two shapes. Everything else
 *   well-formed — the named map form (`NAMED_MAP` lines 9-12), nil (line
 *   170), bool/integers/floats (lines 177-227), bin/ext/char (lines
 *   233-243), a 1- or 3+-element sequence (lines 147-158) and a non-string
 *   element — is `Error::custom(EXTERNAL_ENUM_INVALID_SHAPE)`, i.e. the
 *   `invalid-shape` class (`wire/codec/entry.rs` lines 90-93). A value that
 *   cannot be parsed at all (truncated string or container) never reaches
 *   the visitor and stays in the `decode` class, exactly as the Rust
 *   byte-level parser reports it (`entry.rs` fall-through).
 *
 * Named-form TS value: `{ repo, table }` (the Rust struct fields); the
 * adapter writes the canonical numeric form (bare string for `main`).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

/** The Rust `DEFAULT_REPO` (`table_ref.rs` line 13). */
const DEFAULT_REPO = 'main';

/** True when the peeked marker heads a MessagePack string (fixstr/str8/16/32). */
function isStrMarker(marker: number): boolean {
  return (marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb;
}

/** True when the peeked marker heads a MessagePack array (fixarray/array16/32). */
function isArrayMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/**
 * Mirror of the Rust visitor contract: a complete but disallowed value is
 * `invalid-shape`; a value the byte-level parser cannot consume is `decode`.
 * `skipValue` fully parses the value first, so truncation surfaces as the
 * Rust `decode` class before the shape rejection applies.
 */
function rejectShape(reader: StrictReader): never {
  reader.skipValue(MAX_SKIP_DEPTH, 'TableRef');
  throw new WireStrictError('invalid-shape', 'TableRef must be a table string or a two-string [repo, table] array');
}

export const TABLE_REF_ADAPTER: WireDictAdapter = {
  typeName: 'TableRef',

  read(reader, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'TableRef: nested slice depth budget exceeded');
    }
    const marker = reader.peekByte();
    if (marker !== undefined && isStrMarker(marker)) {
      // `visit_str` (table_ref.rs lines 135-145): repo main, bare table.
      return { repo: DEFAULT_REPO, table: reader.readStr() };
    }
    if (marker !== undefined && isArrayMarker(marker)) {
      // `visit_seq` (table_ref.rs lines 147-158): exactly two strings, no
      // trailing element; a missing/non-string element is `invalid-shape`
      // and a truncated element stays `decode`.
      const count = reader.readArrayHeader();
      const elements: string[] = [];
      for (let i = 0; i < 2; i += 1) {
        if (i >= count) {
          // A well-formed array that DECLARES fewer than two elements ends
          // the sequence: `next_element` returns `None` and the visitor
          // raises `invalid-shape` (`table_ref.rs` lines 148-153, oracle
          // `91 a1 "a"`); nothing is skipped here.
          throw new WireStrictError('invalid-shape', 'TableRef sequence must carry exactly two elements');
        }
        const elementMarker = reader.peekByte();
        if (elementMarker === undefined) {
          throw new WireStrictError('decode', 'TableRef: MessagePack input ended early');
        }
        if (!isStrMarker(elementMarker)) {
          rejectShape(reader);
        }
        elements.push(reader.readStr());
      }
      if (count > 2) {
        // `seq.next_element::<IgnoredAny>()` (lines 154-156): the trailing
        // element is fully parsed first, so truncation stays `decode`.
        if (reader.peekByte() === undefined) {
          throw new WireStrictError('decode', 'TableRef: MessagePack input ended early');
        }
        reader.skipValue(MAX_SKIP_DEPTH, 'TableRef');
        throw new WireStrictError('invalid-shape', 'TableRef sequence must carry exactly two elements');
      }
      return { repo: elements[0]!, table: elements[1]! };
    }
    if (marker === undefined) {
      throw new WireStrictError('decode', 'TableRef: MessagePack input ended early');
    }
    rejectShape(reader);
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'TableRef: nested slice depth budget exceeded');
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('TableRef requires an object value with "repo" and "table"');
    }
    const record = value as Record<string, unknown>;
    const { repo, table } = record;
    if (typeof repo !== 'string' || typeof table !== 'string') {
      throw new TypeError('TableRef requires the string fields "repo" and "table"');
    }
    // `Serialize` (table_ref.rs lines 44-59): bare string for repo main,
    // the 2-string array otherwise.
    if (repo === DEFAULT_REPO) {
      writer.writeStr(table);
      return;
    }
    writer.writeArrayHeader(2);
    writer.writeStr(repo);
    writer.writeStr(table);
  },
};
