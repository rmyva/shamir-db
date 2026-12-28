/**
 * The closed adapter interface of the wire dictionary (round C4c-2, item 1:
 * infrastructure only — no adapter implements it yet).
 *
 * One adapter owns ONE hand-written type of the generated `SLICE_ADAPTERS`
 * family: its exact numeric bytes are pinned by a converted Rust oracle
 * (`converted/`), but its byte rule is bespoke and the generic table engine
 * is never bent to fit it. `read` decodes one value from the strict reader
 * with the REMAINING depth budget handed to it by the caller; `write`
 * encodes one value to the writer under the same budget. Both throw
 * `WireStrictError` with the Rust decoder's error class on every rejection.
 */

import type { StrictReader } from '../primitives/reader.js';
import type { WireWriter } from '../primitives/writer.js';

export interface WireDictAdapter {
  /** The Rust type name this adapter owns (a `SLICE_ADAPTERS` key). */
  readonly typeName: string;

  /**
   * Decode one value of the owned type from `reader`. `budget` is the
   * remaining depth budget of the enclosing frame (a recursion guard the
   * adapter must pass on, never a constant). `tolerant` is the REPLY
   * context of lane #2618: a `deny_unknown_fields` frame SKIPS an unknown
   * member id (its whole value, nesting budget charged) instead of
   * refusing it; it DEFAULTS to the reader's reply scope
   * (`StrictReader.tolerant`), so a reply inherits it without passing it.
   */
  read(reader: StrictReader, budget: number, tolerant?: boolean): unknown;

  /**
   * Encode one value of the owned type to `writer`. `budget` mirrors
   * `read`; both directions of one adapter share the depth policy.
   */
  write(writer: WireWriter, value: unknown, budget: number): void;
}
