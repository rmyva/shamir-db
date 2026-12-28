/**
 * Session grant and server session frames.
 *
 * TS mirror of `crates/net/shamir-connect/src/common/model/session/key_login.rs`
 * (grant), the `RepoDictionarySnapshot` custom Serialize in
 * `common/model/repo_dictionary.rs` (numeric-key map 0..5), and
 * `crates/net/shamir-connect/src/frames/session.rs` (response / error / push
 * server frames).
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

import { WireWriter } from '../core/support/wire-dict/primitives/writer.js';
import { StrictReader } from '../core/support/wire-dict/primitives/reader.js';
import { WireStrictError } from '../core/support/wire-dict/primitives/errors.js';
import type { DictionarySnapshot } from '../core/support/dictionary/dictionary-cache.js';
import {
  type SubscriptionPush,
  decodePushReader,
  encodePush,
} from '../core/support/wire-dict/adapters/impl/c4k/subscription/push.js';
import {
  frameFail,
  openFrame,
  finishFrame,
  readTag,
  readU8,
  readU32,
  readU64,
  readStr,
  readOptStr,
  readBin,
  readBinExact,
  readBool,
  readOptionalU32,
  writeRequestId,
  encodeFrameFields,
} from './transcript.js';
import { SessionHandle, PROOF_ROLE_REQUEST } from './proof.js';

export { PROOF_ROLE_REQUEST };

// ── session grant ────────────────────────────────────────────────────────────

/** Fully decoded session grant (all 8 wire fields, Rust order). */
export interface SessionGrant {
  internalIdentity: Uint8Array;
  handle: SessionHandle;
  generation: bigint;
  generationNonce: Uint8Array;
  connectionNonce: Uint8Array;
  expiresAtNs: bigint;
  /** Largest announced query-language major; `0` when the slot is nil. */
  serverQueryVersion: number;
  /**
   * Smallest announced query-language major; `null` for a legacy scalar
   * slot (unannounced) or a fully absent/nil one.
   */
  serverQueryVersionMin: number | null;
  dictionaries: DictionarySnapshot[];
}

/** Decoded query-version slot of a session grant. */
interface QueryVersionSlot {
  min: number | null;
  max: number;
}

/**
 * Read the shared wire slot in the grant's 7th payload position: a 2-element
 * array `[min, max]` (marker 0x92) = announced, a scalar u8 = legacy
 * (unannounced, `max` keeps the scalar, `min` is null), nil = fully absent
 * (`max` 0, `min` null).
 */
function readQueryVersionSlot(reader: StrictReader, context: string): QueryVersionSlot {
  const marker = reader.peekByte();
  if (marker === 0xc0) {
    reader.readNil();
    return { min: null, max: 0 };
  }
  if (marker === 0x92) {
    reader.readArrayHeader();
    const min = readU8(reader, context, 'server_query_version_min');
    const max = readU8(reader, context, 'server_query_version_max');
    return { min, max };
  }
  return { min: null, max: readU8(reader, context, 'server_query_version') };
}

/** Mirror of {@link readQueryVersionSlot} for the test-mock servers. */
function writeQueryVersionSlot(w: WireWriter, grant: SessionGrant): void {
  if (grant.serverQueryVersionMin === null) {
    w.writeUnsigned(grant.serverQueryVersion);
    return;
  }
  w.writeArrayHeader(2);
  w.writeUnsigned(grant.serverQueryVersionMin);
  w.writeUnsigned(grant.serverQueryVersion);
}

/** Max number of dictionary entries per snapshot (Rust SnapshotVisitor). */
const MAX_SNAPSHOT_ENTRIES = 1 << 20;
/** Max UTF-8 length of one dictionary field name. */
const MAX_NAME_BYTES = 256;

function fail(context: string, detail: string): never {
  throw new WireStrictError('decode', `${context}: ${detail}`);
}

/**
 * Encode one `RepoDictionarySnapshot` as the Rust custom Serialize map with
 * numeric keys 0..5: `{0: database, 1: repo, 2: incarnation bin16,
 * 3: watermark, 4: complete, 5: entries}`.
 */
function writeSnapshot(w: WireWriter, snapshot: DictionarySnapshot, context: string): void {
  if (snapshot.incarnation.length !== 16) {
    throw new RangeError(`${context}: incarnation must be 16 bytes`);
  }
  w.writeMapHeader(6);
  w.writeUnsigned(0);
  w.writeStr(snapshot.database);
  w.writeUnsigned(1);
  w.writeStr(snapshot.repo);
  w.writeUnsigned(2);
  w.writeBin(snapshot.incarnation);
  w.writeUnsigned(3);
  w.writeUnsigned(snapshot.watermark);
  w.writeUnsigned(4);
  w.writeBool(snapshot.complete);
  w.writeUnsigned(5);
  w.writeArrayHeader(snapshot.entries.length);
  for (const [id, name] of snapshot.entries) {
    w.writeArrayHeader(2);
    w.writeUnsigned(id);
    w.writeStr(name);
  }
}

/** Validate one decoded snapshot against the Rust SnapshotVisitor rules. */
function validateSnapshot(
  snapshot: DictionarySnapshot,
  context: string,
  index: number,
): DictionarySnapshot {
  const at = `${context} dictionary[${index}]`;
  if (snapshot.incarnation.length !== 16) {
    fail(at, 'incarnation must be exactly 16 bytes');
  }
  if (!snapshot.complete && snapshot.entries.length !== 0) {
    fail(at, 'incomplete snapshot must have no entries');
  }
  if (snapshot.entries.length > MAX_SNAPSHOT_ENTRIES) {
    fail(at, `too many entries (max ${MAX_SNAPSHOT_ENTRIES})`);
  }
  let prevId = -1n;
  const names = new Set<string>();
  for (let i = 0; i < snapshot.entries.length; i++) {
    const [id, name] = snapshot.entries[i]!;
    if (id === 0n) {
      fail(at, `entry ${i}: field id must be nonzero`);
    }
    if (id <= prevId) {
      fail(at, `entry ${i}: field ids must be strictly ascending`);
    }
    prevId = id;
    const nameBytes = new TextEncoder().encode(name);
    if (name.length === 0 || nameBytes.length === 0) {
      fail(at, `entry ${i}: name must be non-empty`);
    }
    if (nameBytes.length > MAX_NAME_BYTES) {
      fail(at, `entry ${i}: name exceeds ${MAX_NAME_BYTES} UTF-8 bytes`);
    }
    if (names.has(name)) {
      fail(at, `entry ${i}: duplicate field name`);
    }
    names.add(name);
  }
  return snapshot;
}

/**
 * Write a session grant: `bin32 internalIdentity, bin32 handle, u64 generation,
 * bin32 generationNonce, bin32 connectionNonce, u64 expiresAtNs,
 * [min u8, max u8] | u8 serverQueryVersion | nil, [dictionaries]`.
 */
export function writeSessionGrant(w: WireWriter, grant: SessionGrant): void {
  w.writeBin(grant.internalIdentity);
  w.writeBin(grant.handle.bytes());
  w.writeUnsigned(grant.generation);
  w.writeBin(grant.generationNonce);
  w.writeBin(grant.connectionNonce);
  w.writeUnsigned(grant.expiresAtNs);
  writeQueryVersionSlot(w, grant);
  w.writeArrayHeader(grant.dictionaries.length);
  grant.dictionaries.forEach((snapshot, i) => writeSnapshot(w, snapshot, 'session grant'));
}

/** Read and validate a strict session grant (exact binary lengths, u64 fields). */
export function readSessionGrant(reader: StrictReader, context: string): SessionGrant {
  const internalIdentity = readBinExact(reader, 32, context, 'internal_identity');
  const handleBytes = readBinExact(reader, 32, context, 'handle');
  const generation = readU64(reader, context, 'generation');
  const generationNonce = readBinExact(reader, 32, context, 'generation_nonce');
  const connectionNonce = readBinExact(reader, 32, context, 'connection_nonce');
  const expiresAtNs = readU64(reader, context, 'expires_at_ns');
  const slot = readQueryVersionSlot(reader, context);
  const dictionaries = readSnapshotArray(reader, context);
  const handle = SessionHandle.fromBytes(handleBytes);
  return {
    internalIdentity,
    handle,
    generation,
    generationNonce,
    connectionNonce,
    expiresAtNs,
    serverQueryVersion: slot.max,
    serverQueryVersionMin: slot.min,
    dictionaries,
  };
}

/** Read and validate the `[dictionaries]` array member (SnapshotVisitor rules). */
function readSnapshotArray(reader: StrictReader, context: string): DictionarySnapshot[] {
  let count: number;
  try {
    count = reader.readArrayHeader();
  } catch (err) {
    if (err instanceof WireStrictError) fail(context, 'dictionaries must be an array');
    throw err;
  }
  const out: DictionarySnapshot[] = [];
  for (let i = 0; i < count; i++) {
    out.push(readSnapshot(reader, context, i));
  }
  return out;
}

/** Read one numeric-key snapshot map (keys 0..5, duplicates/unknown rejected). */
function readSnapshot(reader: StrictReader, context: string, index: number): DictionarySnapshot {
  const at = `${context} dictionary[${index}]`;
  let count: number;
  try {
    count = reader.readMapHeader();
  } catch (err) {
    if (err instanceof WireStrictError) fail(at, 'must be a map');
    throw err;
  }
  const seen = new Set<number>();
  let database: string | undefined;
  let repo: string | undefined;
  let incarnation: Uint8Array | undefined;
  let watermark: bigint | undefined;
  let complete: boolean | undefined;
  let entries: [bigint, string][] | undefined;
  for (let m = 0; m < count; m++) {
    const key = reader.readIdentifier(`${at} key`);
    if (typeof key === 'bigint') fail(at, 'invalid map key');
    if (key > 5 || key < 0) fail(at, `invalid map key ${key}`);
    const k = key as number;
    if (seen.has(k)) fail(at, `duplicate map key ${k}`);
    seen.add(k);
    switch (k) {
      case 0: database = readStr(reader, at, 'database'); break;
      case 1: repo = readStr(reader, at, 'repo'); break;
      case 2: incarnation = readBinExact(reader, 16, at, 'incarnation'); break;
      case 3: watermark = readU64(reader, at, 'watermark'); break;
      case 4: complete = readBool(reader, at, 'complete'); break;
      case 5: entries = readEntries(reader, at); break;
      default: fail(at, `invalid map key ${k}`);
    }
  }
  for (const required of [
    [database, 'database'], [repo, 'repo'], [incarnation, 'incarnation'],
    [watermark, 'watermark'], [complete, 'complete'],
  ] as const) {
    if (required[0] === undefined) fail(at, `missing required member ${required[1]}`);
  }
  return validateSnapshot(
    {
      database: database!,
      repo: repo!,
      incarnation: incarnation!,
      watermark: watermark!,
      complete: complete!,
      entries: entries ?? [],
    },
    context,
    index,
  );
}

/** Read member 5: `[u64 nonzero id, str name]` pairs. */
function readEntries(reader: StrictReader, at: string): [bigint, string][] {
  let count: number;
  try {
    count = reader.readArrayHeader();
  } catch (err) {
    if (err instanceof WireStrictError) fail(at, 'entries must be an array');
    throw err;
  }
  if (count > MAX_SNAPSHOT_ENTRIES) {
    fail(at, `too many entries (max ${MAX_SNAPSHOT_ENTRIES})`);
  }
  const out: [bigint, string][] = [];
  for (let i = 0; i < count; i++) {
    let pair: number;
    try {
      pair = reader.readArrayHeader();
    } catch (err) {
      if (err instanceof WireStrictError) fail(at, `entry ${i} must be a pair`);
      throw err;
    }
    if (pair !== 2) fail(at, `entry ${i} must have 2 members`);
    const id = readU64(reader, at, `entry ${i} id`);
    if (id === 0n) fail(at, `entry ${i}: field id must be nonzero`);
    const name = readStr(reader, at, `entry ${i} name`);
    out.push([id, name]);
  }
  return out;
}

// ── server session frames ────────────────────────────────────────────────────

/** Server response frame role. */
export const SESSION_ROLE_RESPONSE = 1;
/** Server error frame role. */
export const SESSION_ROLE_ERROR = 2;
/** Server subscription push frame role. */
export const SESSION_ROLE_PUSH = 3;
/** Client proof-carrying request role (never valid inbound). */
export const PROOF_ROLE = PROOF_ROLE_REQUEST;

/** Server response frame: optional request id plus opaque response body. */
export interface SessionResponseFrame {
  readonly requestId?: number;
  readonly res: Uint8Array;
}

/** Server error frame: optional request id plus an error string. */
export interface SessionErrorFrame {
  readonly requestId?: number;
  readonly error: string;
}

/** One decoded inbound server session frame. */
export type ServerSessionFrame =
  | { readonly kind: 'response'; readonly frame: SessionResponseFrame }
  | { readonly kind: 'error'; readonly frame: SessionErrorFrame }
  | { readonly kind: 'push'; readonly push: SubscriptionPush };

/** Encode `[1, nil|u32 rid, bin res]`. */
export function encodeSessionResponseFrame(frame: SessionResponseFrame): Uint8Array {
  return encodeFrameFields(3, (w) => {
    w.writeUnsigned(SESSION_ROLE_RESPONSE);
    writeRequestId(w, frame.requestId);
    w.writeBin(frame.res);
  });
}

/** Strict decode of a session response frame. */
export function decodeSessionResponseFrame(bytes: Uint8Array): SessionResponseFrame {
  const context = 'session response frame';
  const reader = openFrame(bytes, 3, context);
  readTag(reader, SESSION_ROLE_RESPONSE, context);
  const requestId = readOptionalU32(reader, context, 'request_id');
  const res = readBin(reader, context, 'res');
  finishFrame(reader, context);
  return { requestId, res };
}

/** Encode `[2, nil|u32 rid, str error]`. */
export function encodeSessionErrorFrame(frame: SessionErrorFrame): Uint8Array {
  return encodeFrameFields(3, (w) => {
    w.writeUnsigned(SESSION_ROLE_ERROR);
    writeRequestId(w, frame.requestId);
    w.writeStr(frame.error);
  });
}

/** Strict decode of a session error frame. */
export function decodeSessionErrorFrame(bytes: Uint8Array): SessionErrorFrame {
  const context = 'session error frame';
  const reader = openFrame(bytes, 3, context);
  readTag(reader, SESSION_ROLE_ERROR, context);
  const requestId = readOptionalU32(reader, context, 'request_id');
  const error = readStr(reader, context, 'error');
  finishFrame(reader, context);
  return { requestId, error };
}

/** Encode a push frame: raw `[0x92, 3]` prefix followed by the encoded push. */
export function encodePushSessionFrame(push: SubscriptionPush): Uint8Array {
  const body = encodePush(push);
  const out = new Uint8Array(2 + body.length);
  out[0] = 0x92;
  out[1] = SESSION_ROLE_PUSH;
  out.set(body, 2);
  return out;
}

/**
 * Strict decode of one inbound server session frame. Old request role 0 and
 * client proof role 4 are never valid inbound.
 */
export function decodeServerSessionFrame(bytes: Uint8Array): ServerSessionFrame {
  const context = 'session frame';
  const reader = new StrictReader(bytes);
  const count = reader.readArrayHeader();
  const role = reader.readIdentifier(`${context} role`);
  if (Number(role) === SESSION_ROLE_RESPONSE) {
    if (count !== 3) frameFail(context, `expected array of 3, got ${count}`);
    const requestId = readOptionalU32(reader, context, 'request_id');
    const res = readBin(reader, context, 'res');
    finishFrame(reader, context);
    return { kind: 'response', frame: { requestId, res } };
  }
  if (Number(role) === SESSION_ROLE_ERROR) {
    if (count !== 3) frameFail(context, `expected array of 3, got ${count}`);
    const requestId = readOptionalU32(reader, context, 'request_id');
    const error = readStr(reader, context, 'error');
    finishFrame(reader, context);
    return { kind: 'error', frame: { requestId, error } };
  }
  if (Number(role) === SESSION_ROLE_PUSH) {
    if (count !== 2) frameFail(context, `expected array of 2, got ${count}`);
    const push = decodePushReader(reader);
    finishFrame(reader, context);
    return { kind: 'push', push };
  }
  throw new WireStrictError('decode', 'session frame: unsupported role');
}
