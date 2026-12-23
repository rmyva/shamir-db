/**
 * The `ByteBuf` adapter (round C4hi item 3): the external `serde_bytes`
 * 0.11.19 `ByteBuf` type (pinned in Cargo.lock), whose wire form is the RAW
 * MessagePack `bin` frame with NO keys, pinned by the exact golden literals
 * of the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * batch_side/small_ops/byte_buf_tests.rs`:
 * - `BIN8_TWO` (line 14: `c4 02 0a 0b`), the empty frame `c4 00` (lines
 *   27-30), the bin8/bin16 boundary grid — 255 bytes stay bin8 (`c4 ff`),
 *   256 bytes become bin16 (`c5 01 00`) — and the hand-written bin16 frame
 *   of 255 bytes that re-encodes to the canonical bin8 form (lines 31-52);
 * - the shared-JSON accept-vector pin `bytebuf-bin8-len2` (lines 56-72);
 * - the reject classes: a map where bin bytes are expected, a scalar, and
 *   trailing bytes after a full bin frame are ALL the `decode` class
 *   (lines 75-89: `deserialize_byte_buf` errors stay unmapped).
 *
 * Wire rule (`bytebuf.rs` 193-199 manual `serialize` via
 * `serializer.serialize_bytes`, and 254-260 manual `deserialize` via
 * `deserialize_byte_buf`; the bin width selection is rmp's `write_bin_len`):
 * - encode: ALWAYS the canonical bin form (bin8 up to 255 payload bytes,
 *   bin16 up to 65535, bin32 beyond);
 * - decode: ONLY a bin value — a str, array, map, scalar or nil marker is
 *   a serde `invalid_type` error, unmapped by `entry.rs`, i.e. `decode`
 *   (oracle lines 83-88). Unlike the `RecordId` fixed-width adapter there
 *   is NO length bound and NO str/array decode fallback.
 *
 * Named-form TS value: the raw bytes as a `Uint8Array` (the Rust
 * `{ bytes: Vec<u8> }` struct shape carries them unkeyed on the wire; the
 * generated `SLICE_ADAPTERS` row pins `members: 1` against the snapshot).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import type { StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

export const BYTE_BUF_ADAPTER: WireDictAdapter = {
  typeName: 'ByteBuf',

  read(reader, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'ByteBuf: nested slice depth budget exceeded');
    }
    // `deserialize_byte_buf` accepts ONLY a bin frame; every other marker
    // is a serde invalid_type error, unmapped → `decode` (oracle lines
    // 83-88). The strict reader's `readBin` raises exactly that class for
    // a non-bin marker and for truncated input.
    return reader.readBin();
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'ByteBuf: nested slice depth budget exceeded');
    }
    if (!(value instanceof Uint8Array)) {
      throw new TypeError('ByteBuf requires a Uint8Array named-form value');
    }
    // The canonical emit is ALWAYS bin; the writer selects the width
    // exactly like rmp's `write_bin_len` (bin8 ≤ 255, bin16 ≤ 65535,
    // bin32 beyond — the oracle boundary grid, byte_buf_tests.rs lines
    // 31-52).
    writer.writeBin(value);
  },
};
