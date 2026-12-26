/**
 * Session transcript builder and domain-separation tags.
 *
 * TS mirror of `crates/net/shamir-connect/src/common/model/session/transcript.rs`
 * and `crates/net/shamir-connect/src/common/domain_tags.rs` (session tags).
 *
 * Fixed-order length-delimited transcript: every transcript starts with a
 * domain tag; byte strings carry a `u32` big-endian length prefix, fixed
 * integers are big-endian, and optional fields carry a one-byte presence tag.
 *
 * PLATFORM-AGNOSTIC (no node: imports).
 */

// ── domain tags (ASCII) ──────────────────────────────────────────────────────

export const AUTH_KEY_FINGERPRINT_V1 = 'SHAMIR-AUTH-KEY-FINGERPRINT-v1';
export const AUTH_KEY_ENROLL_V1 = 'SHAMIR-AUTH-KEY-ENROLL-v1';
export const KEY_LOGIN_HELLO_V1 = 'SHAMIR-KEY-LOGIN-HELLO-v1';
export const KEY_LOGIN_CHALLENGE_V1 = 'SHAMIR-KEY-LOGIN-CHALLENGE-v1';
export const KEY_LOGIN_CREDENTIAL_PROOF_V1 = 'SHAMIR-KEY-LOGIN-CREDENTIAL-PROOF-v1';
export const KEY_LOGIN_SESSION_KEY_V1 = 'SHAMIR-KEY-LOGIN-SESSION-KEY-v1';
export const KEY_LOGIN_RECEIPT_V1 = 'SHAMIR-KEY-LOGIN-RECEIPT-v1';
export const SESSION_ACTIVATION_V1 = 'SHAMIR-SESSION-ACTIVATION-v1';
export const SESSION_ACTIVATION_HOLDER_V1 = 'SHAMIR-SESSION-ACTIVATION-HOLDER-v1';
export const SESSION_HANDLE_DIGEST_V1 = 'SHAMIR-SESSION-HANDLE-DIGEST-v1';
export const SESSION_REQUEST_V1 = 'SHAMIR-SESSION-REQUEST-v1';
export const SESSION_RECONNECT_CHALLENGE_V1 = 'SHAMIR-SESSION-RECONNECT-CHALLENGE-v1';
export const SESSION_RECONNECT_PROOF_V1 = 'SHAMIR-SESSION-RECONNECT-PROOF-v1';
export const SESSION_REST_REQUEST_V1 = 'SHAMIR-SESSION-REST-REQUEST-v1';
export const ROTATE_PROOF_V1 = 'SHAMIR-ROTATE-PROOF-v1';

export const SESSION_AUDIENCE = 'shamir-db';

/** 7 days + 1 hour, in nanoseconds — the maximum key-rotation window. */
export const ROTATION_MAX_TRANSITION_NS = 608_400_000_000_000n;

// ── byte helpers ─────────────────────────────────────────────────────────────

const encoder = new TextEncoder();

/** UTF-8 encode a string. */
export function utf8(s: string): Uint8Array {
  return encoder.encode(s);
}

/** Concatenate byte arrays in order. */
export function concatBytes(parts: readonly Uint8Array[]): Uint8Array {
  let len = 0;
  for (const p of parts) len += p.length;
  const out = new Uint8Array(len);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** Big-endian `u64` bytes; accepts `number` (safe range) or `bigint`. */
export function u64be(value: bigint | number): Uint8Array {
  const v = typeof value === 'bigint' ? value : BigInt(value);
  if (v < 0n || v > U64_MAX || (typeof value === 'number' && !Number.isInteger(value))) {
    throw new RangeError(`u64be out of range: ${value}`);
  }
  const out = new Uint8Array(8);
  let rest = v;
  for (let i = 7; i >= 0; i--) {
    out[i] = Number(rest & 0xffn);
    rest >>= 8n;
  }
  return out;
}

/** Big-endian `u32` bytes. */
export function u32be(n: number): Uint8Array {
  if (!Number.isInteger(n) || n < 0 || n > 0xffff_ffff) {
    throw new RangeError(`u32be out of range: ${n}`);
  }
  const out = new Uint8Array(4);
  out[0] = (n >>> 24) & 0xff;
  out[1] = (n >>> 16) & 0xff;
  out[2] = (n >>> 8) & 0xff;
  out[3] = n & 0xff;
  return out;
}

/** Big-endian `u16` bytes. */
export function u16be(n: number): Uint8Array {
  if (!Number.isInteger(n) || n < 0 || n > 0xffff) {
    throw new RangeError(`u16be out of range: ${n}`);
  }
  const out = new Uint8Array(2);
  out[0] = (n >>> 8) & 0xff;
  out[1] = n & 0xff;
  return out;
}

// ── transcript ───────────────────────────────────────────────────────────────

/** Append-only fixed-order transcript byte builder. */
export class Transcript {
  private parts: Uint8Array[] = [];

  /** Start a transcript with its domain-separation tag (string or raw bytes). */
  constructor(tag: string | Uint8Array) {
    this.parts.push(typeof tag === 'string' ? utf8(tag) : tag);
  }

  /** Append `u32` big-endian length prefix followed by `value`. */
  bytes(value: Uint8Array): this {
    if (value.length > 0xffff_ffff) {
      throw new RangeError('transcript field exceeds 4 GiB');
    }
    this.parts.push(u32be(value.length), value);
    return this;
  }

  /** Append one byte. */
  u8(value: number): this {
    if (!Number.isInteger(value) || value < 0 || value > 0xff) {
      throw new RangeError(`transcript u8 out of range: ${value}`);
    }
    this.parts.push(new Uint8Array([value]));
    return this;
  }

  /** Append a big-endian `u32`. */
  u32(value: number): this {
    this.parts.push(u32be(value));
    return this;
  }

  /** Append a big-endian `u64`. */
  u64(value: bigint | number): this {
    this.parts.push(u64be(value));
    return this;
  }

  /** Presence byte `0x00`, or `0x01` plus length-delimited bytes. */
  optionalBytes(value: Uint8Array | undefined): this {
    if (value === undefined) return this.u8(0);
    return this.u8(1).bytes(value);
  }

  /** Presence byte `0x00`, or `0x01` plus a big-endian `u32`. */
  optionalU32(value: number | undefined): this {
    if (value === undefined) return this.u8(0);
    return this.u8(1).u32(value);
  }

  /** Finish the transcript and return its bytes. */
  finish(): Uint8Array {
    return concatBytes(this.parts);
  }
}

// ── session binding profile ──────────────────────────────────────────────────

/** Session binding profile embedded into login/activation transcripts. */
export interface SessionBindingProfile {
  listenerProfile: string;
  transportKind: number;
  bindingMode: number;
  /** TLS exporter bytes, or all zeros when unavailable. */
  tlsExporterOrZeros: Uint8Array;
}

/** Append a binding profile in canonical order. */
export function writeBindingProfile(t: Transcript, profile: SessionBindingProfile): void {
  if (profile.tlsExporterOrZeros.length !== 32) {
    throw new RangeError('binding profile exporter must be 32 bytes');
  }
  t.bytes(utf8(profile.listenerProfile))
    .u8(profile.transportKind)
    .u8(profile.bindingMode)
    .bytes(profile.tlsExporterOrZeros);
}

// ── strict frame codec ───────────────────────────────────────────────────────
//
// Strict canonical MessagePack frame helpers over `WireWriter` / `StrictReader`:
// frame-shape helpers (array headers, tags) and typed field reads that reject
// signed / non-canonical integers. Error messages never carry secret bytes.

import { WireWriter } from '../core/support/wire-dict/primitives/writer.js';
import { StrictReader } from '../core/support/wire-dict/primitives/reader.js';
import { WireStrictError } from '../core/support/wire-dict/primitives/errors.js';

const U32_MAX = 0xffff_ffff;

/** Typed frame failure with a context prefix. */
export function frameFail(context: string, detail: string): never {
  throw new WireStrictError('decode', `${context}: ${detail}`);
}

/** Encode a positional frame: array header `count` filled by `fill`. */
export function encodeFrameFields(count: number, fill: (w: WireWriter) => void): Uint8Array {
  const w = new WireWriter();
  w.writeArrayHeader(count);
  fill(w);
  return w.finish();
}

/**
 * Open a strict reader over a frame, consuming the array header and
 * requiring exactly `expectedLen` fields. Read remaining fields, then call
 * `finishFrame`.
 */
export function openFrame(bytes: Uint8Array, expectedLen: number, context: string): StrictReader {
  const reader = new StrictReader(bytes);
  const count = reader.readArrayHeader();
  if (count !== expectedLen) {
    frameFail(context, `expected array of ${expectedLen}, got ${count}`);
  }
  return reader;
}

/** Reject trailing bytes after the frame fields. */
export function finishFrame(reader: StrictReader, context: string): void {
  try {
    reader.finish();
  } catch (err) {
    if (err instanceof WireStrictError) {
      frameFail(context, err.message);
    }
    throw err;
  }
}

/** Read an unsigned wire integer of any marker width (unsigned only). */
function readUnsignedAny(reader: StrictReader, context: string, field: string): bigint {
  let value: number | bigint;
  try {
    value = reader.readIdentifier(`${context}: ${field}`);
  } catch (err) {
    if (err instanceof WireStrictError) {
      frameFail(context, `${field}: expected an unsigned integer`);
    }
    throw err;
  }
  return typeof value === 'bigint' ? value : BigInt(value);
}

function rangeFail(context: string, field: string, max: string): never {
  return frameFail(context, `${field} out of unsigned range (max ${max})`);
}

/** Read one unsigned byte value (rejects >255). */
export function readU8(reader: StrictReader, context: string, field: string): number {
  const v = readUnsignedAny(reader, context, field);
  if (v > 0xffn) rangeFail(context, field, '255');
  return Number(v);
}

/** Read one unsigned 32-bit value (rejects >0xffffffff). */
export function readU32(reader: StrictReader, context: string, field: string): number {
  const v = readUnsignedAny(reader, context, field);
  if (v > BigInt(U32_MAX)) rangeFail(context, field, '0xffffffff');
  return Number(v);
}

/** Read one unsigned 64-bit value as `bigint`. */
export function readU64(reader: StrictReader, context: string, field: string): bigint {
  return readUnsignedAny(reader, context, field);
}

/** Read a UTF-8 string field. */
export function readStr(reader: StrictReader, context: string, field: string): string {
  try {
    return reader.readStr();
  } catch {
    return frameFail(context, `${field} must be str`);
  }
}

/** Read `nil | str`. */
export function readOptStr(reader: StrictReader, context: string, field: string): string | undefined {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return undefined;
  }
  return readStr(reader, context, field);
}

/** Read a binary field. */
export function readBin(reader: StrictReader, context: string, field: string): Uint8Array {
  try {
    return reader.readBin();
  } catch {
    return frameFail(context, `${field} must be bin`);
  }
}

/** Read a binary field with an exact byte length. */
export function readBinExact(
  reader: StrictReader,
  expectedLength: number,
  context: string,
  field: string,
): Uint8Array {
  const value = readBin(reader, context, field);
  if (value.length !== expectedLength) {
    frameFail(context, `${field} must be exactly ${expectedLength} bytes`);
  }
  return value;
}

/** Read `nil | bin`. */
export function readOptBin(reader: StrictReader, context: string, field: string): Uint8Array | undefined {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return undefined;
  }
  return readBin(reader, context, field);
}

/** Read a boolean field. */
export function readBool(reader: StrictReader, context: string, field: string): boolean {
  try {
    return reader.readBool();
  } catch {
    return frameFail(context, `${field} must be bool`);
  }
}

/** Read a wire tag (unsigned identifier) and compare exactly. */
export function readTag(reader: StrictReader, expectedTag: number, context: string): void {
  const tag = readUnsignedAny(reader, context, 'tag');
  if (tag !== BigInt(expectedTag)) {
    frameFail(context, `wrong tag (expected ${expectedTag})`);
  }
}

/** Write `nil` or a validated `u32` request id. */
export function writeRequestId(w: WireWriter, requestId: number | undefined | null): void {
  if (requestId === undefined || requestId === null) {
    w.writeNil();
    return;
  }
  if (!Number.isInteger(requestId) || requestId < 0 || requestId > U32_MAX) {
    throw new RangeError(`request id out of range [0, 0xffffffff]: ${requestId}`);
  }
  w.writeUnsigned(requestId);
}

/** Read `nil | u32`. */
export function readOptionalU32(
  reader: StrictReader,
  context: string,
  field: string,
): number | undefined {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return undefined;
  }
  return readU32(reader, context, field);
}

/** Listener profile name for a transport kind (mirrors Rust frames/session.rs). */
export function listenerProfileName(transportKind: number): string {
  switch (transportKind) {
    case 1: return 'tcp';
    case 2: return 'ws';
    case 3: return 'unix';
    case 4: return 'quic';
    default: throw new RangeError(`unknown transport kind: ${transportKind}`);
  }
}

/** Build the binding profile used in login/activation transcripts. */
export function bindingProfileFor(
  binding: { transportKind: number; bindingMode: number; exporter: Uint8Array },
  listenerProfile?: string,
): SessionBindingProfile {
  if (binding.bindingMode === 1) {
    if (binding.exporter.length !== 32) {
      throw new RangeError('tls_exporter binding mode requires a 32-byte exporter');
    }
    return {
      listenerProfile: listenerProfile ?? listenerProfileName(binding.transportKind),
      transportKind: binding.transportKind,
      bindingMode: binding.bindingMode,
      tlsExporterOrZeros: binding.exporter,
    };
  }
  return {
    listenerProfile: listenerProfile ?? listenerProfileName(binding.transportKind),
    transportKind: binding.transportKind,
    bindingMode: binding.bindingMode,
    tlsExporterOrZeros: new Uint8Array(32),
  };
}
