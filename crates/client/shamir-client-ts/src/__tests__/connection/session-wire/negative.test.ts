/**
 * Negative tests, part 1 — strict codec rejections for every new session
 * frame type and the `decodeServerSessionFrame` role/arity regression.
 */

import { describe, expect, it } from 'vitest';
import { WireWriter } from '../../../core/support/wire-dict/primitives/writer.js';
import {
  decodeServerSessionFrame,
  encodeSessionResponseFrame,
  encodeSessionErrorFrame,
  encodePushSessionFrame,
} from '../../../session-wire/session.js';
import {
  encodeKeyLoginHello,
  encodeKeyLoginChallengeFrame,
  encodeKeyLoginProofsFrame,
  encodeKeyLoginGrantFrame,
  decodeKeyLoginHello,
  decodeKeyLoginChallengeFrame,
  decodeKeyLoginProofsFrame,
  decodeKeyLoginGrantFrame,
} from '../../../session-wire/key_login.js';
import {
  encodeActivationChallengeFrame,
  encodeActivationConfirmFrame,
  encodeActivationGrantFrame,
  decodeActivationChallengeFrame,
  decodeActivationConfirmFrame,
  decodeActivationGrantFrame,
} from '../../../session-wire/activation.js';
import {
  encodeReconnectRequest,
  encodeReconnectChallengeFrame,
  encodeReconnectProofFrame,
  encodeReconnectGrantFrame,
  decodeReconnectRequest,
  decodeReconnectChallengeFrame,
  decodeReconnectProofFrame,
  decodeReconnectGrantFrame,
} from '../../../session-wire/reconnect.js';
import {
  encodeAuthenticatedRequestEnvelope,
  encodeProofRequestFrame,
  decodeProofRequestFrame,
} from '../../../session-wire/proof.js';
import { SessionAuthError } from '../../../core/support/errors.js';
import {
  CHALLENGE_ID,
  CHALLENGE_SIG,
  CLIENT_NONCE,
  CONNECTION_NONCE,
  EXPORTER,
  GENERATION_NONCE,
  HANDLE,
  INTERNAL_IDENTITY,
  oldPub,
  platform,
  PUSH_FRAME,
  sampleGrant,
  serverPub,
  sessionPub,
  SERVER_NONCE,
  sig64,
  expectStrictError,
  withTrailing,
  hex32,
} from './negative-helpers.js';

// ── 1. codec strictness ──────────────────────────────────────────────────────

describe('key login codec strictness', () => {
  const hello = {
    username: 'alice',
    kid: 'kid-1',
    algorithm: 1,
    clientNonce: CLIENT_NONCE,
    audience: 'shamir-db',
    sessionSigningKey: sessionPub,
  };

  it('decodes the canonical hello and rejects unknown algorithm / arity / trailing bytes / short nonce', () => {
    const canonical = encodeKeyLoginHello(hello, 'shamir.test:443');
    expect(() => decodeKeyLoginHello(canonical)).not.toThrow();

    const wrongAlgorithm = new WireWriter();
    wrongAlgorithm.writeArrayHeader(8);
    wrongAlgorithm.writeUnsigned(0x10);
    wrongAlgorithm.writeStr('alice');
    wrongAlgorithm.writeStr('kid-1');
    wrongAlgorithm.writeUnsigned(2);
    wrongAlgorithm.writeBin(CLIENT_NONCE);
    wrongAlgorithm.writeStr('shamir-db');
    wrongAlgorithm.writeBin(sessionPub);
    wrongAlgorithm.writeStr('shamir.test:443');
    expect(() => decodeKeyLoginHello(wrongAlgorithm.finish())).toThrow(SessionAuthError);

    const wrongArity = new WireWriter();
    wrongArity.writeArrayHeader(6);
    wrongArity.writeStr('alice');
    wrongArity.writeStr('kid-1');
    wrongArity.writeUnsigned(1);
    wrongArity.writeBin(CLIENT_NONCE);
    wrongArity.writeStr('shamir-db');
    wrongArity.writeBin(sessionPub);
    expectStrictError(() => decodeKeyLoginHello(wrongArity.finish()));

    expectStrictError(() => decodeKeyLoginHello(withTrailing(canonical)));

    const shortNonce = new WireWriter();
    shortNonce.writeArrayHeader(8);
    shortNonce.writeUnsigned(0x10);
    shortNonce.writeStr('alice');
    shortNonce.writeStr('kid-1');
    shortNonce.writeUnsigned(1);
    shortNonce.writeBin(new Uint8Array(31).fill(0x11));
    shortNonce.writeStr('shamir-db');
    shortNonce.writeBin(sessionPub);
    shortNonce.writeStr('shamir.test:443');
    expectStrictError(() => decodeKeyLoginHello(shortNonce.finish()));
  });

  it('rejects wrong tag, arity, rotation shape, sig length and trailing bytes on the challenge frame', () => {
    const canonical = encodeKeyLoginChallengeFrame({
      connectionNonce: CONNECTION_NONCE,
      challenge: {
        serverNonce: SERVER_NONCE,
        challengeId: CHALLENGE_ID,
        expiresAtNs: 1_000_000_000_000n,
        serverIdentityKey: serverPub,
        serverIdentityVersion: 7n,
        challengeSig: CHALLENGE_SIG,
      },
    });
    expect(() => decodeKeyLoginChallengeFrame(canonical)).not.toThrow();

    const wrongTag = new WireWriter();
    wrongTag.writeArrayHeader(9);
    wrongTag.writeUnsigned(0x14);
    wrongTag.writeBin(CONNECTION_NONCE);
    wrongTag.writeBin(SERVER_NONCE);
    wrongTag.writeBin(CHALLENGE_ID);
    wrongTag.writeUnsigned(1_000_000_000_000n);
    wrongTag.writeBin(serverPub);
    wrongTag.writeUnsigned(7n);
    wrongTag.writeNil();
    wrongTag.writeBin(CHALLENGE_SIG);
    expectStrictError(() => decodeKeyLoginChallengeFrame(wrongTag.finish()));

    const wrongArity = new WireWriter();
    wrongArity.writeArrayHeader(8);
    wrongArity.writeUnsigned(0x11);
    wrongArity.writeBin(CONNECTION_NONCE);
    wrongArity.writeBin(SERVER_NONCE);
    wrongArity.writeBin(CHALLENGE_ID);
    wrongArity.writeUnsigned(1_000_000_000_000n);
    wrongArity.writeBin(serverPub);
    wrongArity.writeUnsigned(7n);
    wrongArity.writeNil();
    expectStrictError(() => decodeKeyLoginChallengeFrame(wrongArity.finish()));

    // Rotation inner with the wrong shape (array of 2, not 3).
    const rotInner = new WireWriter();
    rotInner.writeArrayHeader(2);
    rotInner.writeBin(oldPub);
    rotInner.writeUnsigned(9n);
    const badRotation = new WireWriter();
    badRotation.writeArrayHeader(9);
    badRotation.writeUnsigned(0x11);
    badRotation.writeBin(CONNECTION_NONCE);
    badRotation.writeBin(SERVER_NONCE);
    badRotation.writeBin(CHALLENGE_ID);
    badRotation.writeUnsigned(1_000_000_000_000n);
    badRotation.writeBin(serverPub);
    badRotation.writeUnsigned(7n);
    badRotation.writeBin(rotInner.finish());
    badRotation.writeBin(CHALLENGE_SIG);
    expectStrictError(() => decodeKeyLoginChallengeFrame(badRotation.finish()));

    const shortSig = new WireWriter();
    shortSig.writeArrayHeader(9);
    shortSig.writeUnsigned(0x11);
    shortSig.writeBin(CONNECTION_NONCE);
    shortSig.writeBin(SERVER_NONCE);
    shortSig.writeBin(CHALLENGE_ID);
    shortSig.writeUnsigned(1_000_000_000_000n);
    shortSig.writeBin(serverPub);
    shortSig.writeUnsigned(7n);
    shortSig.writeNil();
    shortSig.writeBin(sig64(0x7a).subarray(0, 63));
    expectStrictError(() => decodeKeyLoginChallengeFrame(shortSig.finish()));

    expectStrictError(() => decodeKeyLoginChallengeFrame(withTrailing(canonical)));
  });

  it('rejects wrong tag, bad holder-proof kind/length and trailing bytes on the proofs frame', () => {
    const canonical = encodeKeyLoginProofsFrame({
      challengeId: CHALLENGE_ID,
      proofs: {
        credentialProof: sig64(0xc3),
        sessionKeyProof: { kind: 1, bytes: sig64(0x13) },
        serverIdentityKey: serverPub,
        challengeTranscriptHash: hex32(0x88),
      },
    });
    expect(() => decodeKeyLoginProofsFrame(canonical)).not.toThrow();

    const fields = (w: WireWriter, tag: number, proofBytes: Uint8Array): void => {
      w.writeArrayHeader(6);
      w.writeUnsigned(tag);
      w.writeBin(CHALLENGE_ID);
      w.writeBin(sig64(0xc3));
      w.writeBin(proofBytes);
      w.writeBin(serverPub);
      w.writeBin(hex32(0x88));
    };
    const wrongTag = new WireWriter();
    fields(wrongTag, 0x15, sig64(0x13));
    expectStrictError(() => decodeKeyLoginProofsFrame(wrongTag.finish()));

    for (const kind of [0x00, 0x03]) {
      const badKind = new WireWriter();
      fields(badKind, 0x12, new Uint8Array([kind, ...sig64(0x13)]));
      expect(() => decodeKeyLoginProofsFrame(badKind.finish())).toThrow(SessionAuthError);
    }

    const wrongLength = new WireWriter();
    fields(wrongLength, 0x12, new Uint8Array([0x01, ...sig64(0x13).subarray(0, 63)]));
    expect(() => decodeKeyLoginProofsFrame(wrongLength.finish())).toThrow(SessionAuthError);

    expectStrictError(() => decodeKeyLoginProofsFrame(withTrailing(canonical)));
  });

  it('rejects wrong tag, long receipt sig and trailing bytes on the grant frame', () => {
    const canonical = encodeKeyLoginGrantFrame({
      grant: {
        username: 'alice',
        kid: 'kid-1',
        sessionSigningKey: sessionPub,
        audience: 'shamir-db',
        serverIdentityKey: serverPub,
        serverIdentityVersion: 7n,
        challengeTranscriptHash: hex32(0x88),
      },
      receiptSig: sig64(0x99),
      session: sampleGrant(),
    });
    expect(() => decodeKeyLoginGrantFrame(canonical)).not.toThrow();
    expectStrictError(() => decodeKeyLoginGrantFrame(withTrailing(canonical)));

    // 65-byte receipt signature.
    const w = new WireWriter();
    w.writeArrayHeader(17);
    w.writeUnsigned(0x13);
    w.writeStr('alice');
    w.writeStr('kid-1');
    w.writeBin(sessionPub);
    w.writeStr('shamir-db');
    w.writeBin(serverPub);
    w.writeUnsigned(7n);
    w.writeBin(hex32(0x88));
    w.writeBin(new Uint8Array(65).fill(0x99));
    const grant = sampleGrant();
    w.writeBin(grant.internalIdentity);
    w.writeBin(grant.handle.bytes());
    w.writeUnsigned(grant.generation);
    w.writeBin(grant.generationNonce);
    w.writeBin(grant.connectionNonce);
    w.writeUnsigned(grant.expiresAtNs);
    w.writeUnsigned(grant.serverQueryVersion);
    w.writeArrayHeader(grant.dictionaries.length);
    expectStrictError(() => decodeKeyLoginGrantFrame(w.finish()));
  });
});

describe('activation codec strictness', () => {
  it('rejects wrong tag, arity, short challenge/mac and trailing bytes', () => {
    const canonicalChallenge = encodeActivationChallengeFrame({
      challenge: { challenge: hex32(0x72), expiresAtNs: 1_000_000_000_000n },
      sessionIdentity: INTERNAL_IDENTITY,
    });
    expect(() => decodeActivationChallengeFrame(canonicalChallenge)).not.toThrow();

    const wrongTag = new WireWriter();
    wrongTag.writeArrayHeader(4);
    wrongTag.writeUnsigned(0x25);
    wrongTag.writeBin(hex32(0x72));
    wrongTag.writeUnsigned(1_000_000_000_000n);
    wrongTag.writeBin(INTERNAL_IDENTITY);
    expectStrictError(() => decodeActivationChallengeFrame(wrongTag.finish()));

    const wrongArity = new WireWriter();
    wrongArity.writeArrayHeader(5);
    wrongArity.writeUnsigned(0x20);
    wrongArity.writeBin(hex32(0x72));
    wrongArity.writeUnsigned(1_000_000_000_000n);
    wrongArity.writeBin(INTERNAL_IDENTITY);
    wrongArity.writeNil();
    expectStrictError(() => decodeActivationChallengeFrame(wrongArity.finish()));

    const shortChallenge = new WireWriter();
    shortChallenge.writeArrayHeader(4);
    shortChallenge.writeUnsigned(0x20);
    shortChallenge.writeBin(new Uint8Array(31).fill(0x72));
    shortChallenge.writeUnsigned(1_000_000_000_000n);
    shortChallenge.writeBin(INTERNAL_IDENTITY);
    expectStrictError(() => decodeActivationChallengeFrame(shortChallenge.finish()));

    expectStrictError(() => decodeActivationChallengeFrame(withTrailing(canonicalChallenge)));

    const canonicalConfirm = encodeActivationConfirmFrame({ challenge: hex32(0x72), mac: hex32(0x77) });
    expect(() => decodeActivationConfirmFrame(canonicalConfirm)).not.toThrow();
    const longMac = new WireWriter();
    longMac.writeArrayHeader(3);
    longMac.writeUnsigned(0x21);
    longMac.writeBin(hex32(0x72));
    longMac.writeBin(new Uint8Array(33).fill(0x77));
    expectStrictError(() => decodeActivationConfirmFrame(longMac.finish()));
    expectStrictError(() => decodeActivationConfirmFrame(withTrailing(canonicalConfirm)));
  });

  it('rejects invalid snapshot maps inside the activation grant', () => {
    expect(() =>
      decodeActivationGrantFrame(encodeActivationGrantFrame({ session: sampleGrant() })),
    ).not.toThrow();
    for (const sessionFill of invalidSnapshotFills()) {
      const w = new WireWriter();
      w.writeArrayHeader(9);
      w.writeUnsigned(0x22);
      sessionFill(w);
      expectStrictError(() => decodeActivationGrantFrame(w.finish()));
    }
  });
});

/**
 * Session-grant writers (everything after the outer tag) with a broken
 * dictionary snapshot: duplicate numeric map key, unknown key 6,
 * `complete=false` with entries, a 15-byte incarnation, duplicate ids and
 * descending ids.
 */
function invalidSnapshotFills(): Array<(w: WireWriter) => void> {
  const base = (w: WireWriter): void => {
    w.writeBin(INTERNAL_IDENTITY);
    w.writeBin(HANDLE.bytes());
    w.writeUnsigned(9n);
    w.writeBin(GENERATION_NONCE);
    w.writeBin(CONNECTION_NONCE);
    w.writeUnsigned(1_000_000_000_000n);
    w.writeUnsigned(5);
    w.writeArrayHeader(1);
  };
  const member = (w: WireWriter, key: number, incarnation?: Uint8Array): void => {
    w.writeUnsigned(key);
    switch (key) {
      case 0: w.writeStr('default'); break;
      case 1: w.writeStr('main'); break;
      case 2: w.writeBin(incarnation ?? new Uint8Array(16).fill(0xab)); break;
      case 3: w.writeUnsigned(1n); break;
      case 4: w.writeBool(true); break;
      default: break;
    }
  };
  const entries = (w: WireWriter, pairs: Array<[bigint, string]>): void => {
    w.writeArrayHeader(pairs.length);
    for (const [id, name] of pairs) {
      w.writeArrayHeader(2);
      w.writeUnsigned(id);
      w.writeStr(name);
    }
  };
  return [
    // duplicate numeric map key (header says 7 members, key 0 twice)
    (w) => {
      base(w);
      w.writeMapHeader(7);
      for (const k of [0, 1, 2, 3, 4, 5]) member(w, k);
      w.writeUnsigned(0);
      w.writeStr('default');
      entries(w, [[1n, 'id']]);
    },
    // unknown numeric key 6
    (w) => {
      base(w);
      w.writeMapHeader(7);
      for (const k of [0, 1, 2, 3, 4, 5]) member(w, k);
      w.writeUnsigned(6);
      w.writeStr('extra');
      entries(w, [[1n, 'id']]);
    },
    // complete=false with non-empty entries
    (w) => {
      base(w);
      w.writeMapHeader(6);
      member(w, 0);
      member(w, 1);
      member(w, 2);
      member(w, 3);
      w.writeUnsigned(4);
      w.writeBool(false);
      w.writeUnsigned(5);
      entries(w, [[1n, 'id']]);
    },
    // 15-byte incarnation
    (w) => {
      base(w);
      w.writeMapHeader(6);
      member(w, 0);
      member(w, 1);
      member(w, 2, new Uint8Array(15).fill(0xab));
      member(w, 3);
      member(w, 4);
      w.writeUnsigned(5);
      entries(w, [[1n, 'id']]);
    },
    // duplicate entry ids
    (w) => {
      base(w);
      w.writeMapHeader(6);
      for (const k of [0, 1, 2, 3, 4]) member(w, k);
      w.writeUnsigned(5);
      entries(w, [[1n, 'id'], [1n, 'name']]);
    },
    // descending (unsorted) entry ids
    (w) => {
      base(w);
      w.writeMapHeader(6);
      for (const k of [0, 1, 2, 3, 4]) member(w, k);
      w.writeUnsigned(5);
      entries(w, [[2n, 'id'], [1n, 'name']]);
    },
  ];
}

describe('reconnect codec strictness', () => {
  it('rejects wrong tag, short handle and trailing bytes on the request', () => {
    const canonical = encodeReconnectRequest({
      handle: HANDLE,
      clientNonce: CLIENT_NONCE,
      audience: 'shamir-db',
      origin: 'https://new.example',
      listenerProfile: 'listener-tcp',
      transportKind: 1,
      bindingMode: 1,
      tlsExporterOrZeros: EXPORTER,
      serverIdentityVersion: 7n,
    });
    expect(() => decodeReconnectRequest(canonical)).not.toThrow();

    const writeRequest = (w: WireWriter, tag: number, handleBytes: Uint8Array): void => {
      w.writeArrayHeader(10);
      w.writeUnsigned(tag);
      w.writeBin(handleBytes);
      w.writeBin(CLIENT_NONCE);
      w.writeStr('shamir-db');
      w.writeStr('https://new.example');
      w.writeStr('listener-tcp');
      w.writeUnsigned(1);
      w.writeUnsigned(1);
      w.writeBin(EXPORTER);
      w.writeUnsigned(7n);
    };
    const wrongTag = new WireWriter();
    writeRequest(wrongTag, 0x36, HANDLE.bytes());
    expectStrictError(() => decodeReconnectRequest(wrongTag.finish()));

    const shortHandle = new WireWriter();
    writeRequest(shortHandle, 0x30, new Uint8Array(31).fill(0x62));
    expectStrictError(() => decodeReconnectRequest(shortHandle.finish()));

    expectStrictError(() => decodeReconnectRequest(withTrailing(canonical)));
  });

  it('rejects wrong tag, 65-byte signature and trailing bytes on the challenge', () => {
    const challenge = {
      handleDigest: HANDLE.digest(platform),
      generation: 2n,
      generationNonce: GENERATION_NONCE,
      clientNonce: CLIENT_NONCE,
      serverNonce: SERVER_NONCE,
      newConnectionNonce: hex32(0x35),
      audience: 'shamir-db',
      origin: 'https://new.example',
      listenerProfile: 'listener-tcp',
      transportKind: 1,
      bindingMode: 1,
      tlsExporterOrZeros: EXPORTER,
      serverIdentityKey: serverPub,
      serverIdentityVersion: 7n,
      expiresAtNs: 1_000_000_000_000n,
      challengeSig: sig64(0xc2),
    };
    const canonical = encodeReconnectChallengeFrame(challenge);
    expect(() => decodeReconnectChallengeFrame(canonical)).not.toThrow();

    const writeChallenge = (w: WireWriter, tag: number, sig: Uint8Array): void => {
      w.writeArrayHeader(17);
      w.writeUnsigned(tag);
      w.writeBin(challenge.handleDigest);
      w.writeUnsigned(2n);
      w.writeBin(GENERATION_NONCE);
      w.writeBin(CLIENT_NONCE);
      w.writeBin(SERVER_NONCE);
      w.writeBin(hex32(0x35));
      w.writeStr('shamir-db');
      w.writeStr('https://new.example');
      w.writeStr('listener-tcp');
      w.writeUnsigned(1);
      w.writeUnsigned(1);
      w.writeBin(EXPORTER);
      w.writeBin(serverPub);
      w.writeUnsigned(7n);
      w.writeUnsigned(1_000_000_000_000n);
      w.writeBin(sig);
    };
    const wrongTag = new WireWriter();
    writeChallenge(wrongTag, 0x37, sig64(0xc2));
    expectStrictError(() => decodeReconnectChallengeFrame(wrongTag.finish()));

    const longSig = new WireWriter();
    writeChallenge(longSig, 0x31, new Uint8Array(65).fill(0xc2));
    expectStrictError(() => decodeReconnectChallengeFrame(longSig.finish()));

    expectStrictError(() => decodeReconnectChallengeFrame(withTrailing(canonical)));
  });

  it('rejects wrong tag, holder-proof kind 0/3 and trailing bytes on the proof frame', () => {
    const canonical = encodeReconnectProofFrame({ proof: { kind: 1, bytes: sig64(0x2a) } });
    expect(() => decodeReconnectProofFrame(canonical)).not.toThrow();
    for (const kind of [0x00, 0x03]) {
      const w = new WireWriter();
      w.writeArrayHeader(2);
      w.writeUnsigned(0x32);
      w.writeBin(new Uint8Array([kind, ...sig64(0x2a)]));
      expect(() => decodeReconnectProofFrame(w.finish())).toThrow(SessionAuthError);
    }
    const wrongTag = new WireWriter();
    wrongTag.writeArrayHeader(2);
    wrongTag.writeUnsigned(0x34);
    wrongTag.writeBin(new Uint8Array([0x01, ...sig64(0x2a)]));
    expectStrictError(() => decodeReconnectProofFrame(wrongTag.finish()));
    expectStrictError(() => decodeReconnectProofFrame(withTrailing(canonical)));
  });

  it('rejects wrong tag and trailing bytes on the grant frame', () => {
    const canonical = encodeReconnectGrantFrame({ session: sampleGrant() });
    expect(() => decodeReconnectGrantFrame(canonical)).not.toThrow();
    const wrongTag = new WireWriter();
    wrongTag.writeArrayHeader(9);
    wrongTag.writeUnsigned(0x38);
    const g = sampleGrant();
    wrongTag.writeBin(g.internalIdentity);
    wrongTag.writeBin(g.handle.bytes());
    wrongTag.writeUnsigned(g.generation);
    wrongTag.writeBin(g.generationNonce);
    wrongTag.writeBin(g.connectionNonce);
    wrongTag.writeUnsigned(g.expiresAtNs);
    wrongTag.writeUnsigned(g.serverQueryVersion);
    wrongTag.writeArrayHeader(g.dictionaries.length);
    expectStrictError(() => decodeReconnectGrantFrame(wrongTag.finish()));
    expectStrictError(() => decodeReconnectGrantFrame(withTrailing(canonical)));
  });
});

describe('proof request frame / envelope strictness', () => {
  const envelope = {
    handleDigest: HANDLE.digest(platform),
    generation: 2n,
    connectionNonce: CONNECTION_NONCE,
    generationNonce: GENERATION_NONCE,
    sequence: 5n,
    requestId: 9,
    body: Uint8Array.of(0xaa, 0xbb, 0xcc),
  };
  const proof = { kind: 1 as const, bytes: sig64(0x01) };
  const inner = encodeAuthenticatedRequestEnvelope(envelope);
  const canonical = encodeProofRequestFrame(inner, proof);

  it('round-trips the canonical frame', () => {
    const decoded = decodeProofRequestFrame(canonical);
    expect(decoded.envelope.sequence).toBe(5n);
    expect(decoded.envelope.requestId).toBe(9);
    expect(Array.from(encodeProofRequestFrame(decoded.authenticatedBytes, decoded.proof))).toEqual(
      Array.from(canonical),
    );
  });

  it('rejects a trailing byte INSIDE the envelope bin (non-canonical re-encode)', () => {
    expectStrictError(() => decodeProofRequestFrame(encodeProofRequestFrame(withTrailing(inner), proof)));
  });

  it('rejects an 8-field envelope', () => {
    const w = new WireWriter();
    w.writeArrayHeader(8);
    w.writeBin(envelope.handleDigest);
    w.writeUnsigned(envelope.generation);
    w.writeBin(envelope.connectionNonce);
    w.writeBin(envelope.generationNonce);
    w.writeUnsigned(envelope.sequence);
    w.writeUnsigned(9);
    w.writeBin(envelope.body);
    w.writeNil();
    expectStrictError(() => decodeProofRequestFrame(encodeProofRequestFrame(w.finish(), proof)));
  });

  it('rejects wrong proof kind/length pairings at the frame decoder', () => {
    // Kind 2 (MAC) with a 64-byte body → decodeHolderProof length mismatch.
    const kind2 = new WireWriter();
    kind2.writeArrayHeader(3);
    kind2.writeUnsigned(4);
    kind2.writeBin(inner);
    kind2.writeBin(new Uint8Array([0x02, ...sig64(0x01)]));
    expectStrictError(() => decodeProofRequestFrame(kind2.finish()));
    // Kind 1 with 63 bytes.
    const kind1short = new WireWriter();
    kind1short.writeArrayHeader(3);
    kind1short.writeUnsigned(4);
    kind1short.writeBin(inner);
    kind1short.writeBin(new Uint8Array([0x01, ...sig64(0x01).subarray(0, 63)]));
    expectStrictError(() => decodeProofRequestFrame(kind1short.finish()));
    // The ENCODER also refuses mismatched proofs up front.
    expect(() => encodeProofRequestFrame(inner, { kind: 2, bytes: sig64(0x01) })).toThrow(RangeError);
    expect(() => encodeProofRequestFrame(inner, { kind: 1, bytes: sig64(0x01).subarray(0, 63) })).toThrow(RangeError);
  });

  it('rejects a wrong outer role and trailing bytes', () => {
    const w = new WireWriter();
    w.writeArrayHeader(3);
    w.writeUnsigned(3);
    w.writeBin(inner);
    w.writeBin(new Uint8Array([0x01, ...proof.bytes]));
    expectStrictError(() => decodeProofRequestFrame(w.finish()));
    expectStrictError(() => decodeProofRequestFrame(withTrailing(canonical)));
  });
});

// ── 2. decodeServerSessionFrame regression ──────────────────────────────────

describe('decodeServerSessionFrame role regression', () => {
  it('round-trips roles 1/2/3 byte-exactly', () => {
    const response = encodeSessionResponseFrame({ requestId: 7, res: Uint8Array.of(0xde, 0xee) });
    const decodedResponse = decodeServerSessionFrame(response);
    expect(decodedResponse.kind).toBe('response');
    if (decodedResponse.kind !== 'response') throw new Error('expected response');
    expect(Array.from(encodeSessionResponseFrame(decodedResponse.frame))).toEqual(Array.from(response));

    const error = encodeSessionErrorFrame({ requestId: undefined, error: 'invalid_request' });
    const decodedError = decodeServerSessionFrame(error);
    expect(decodedError.kind).toBe('error');
    if (decodedError.kind !== 'error') throw new Error('expected error');
    expect(Array.from(encodeSessionErrorFrame(decodedError.frame))).toEqual(Array.from(error));

    const decodedPush = decodeServerSessionFrame(PUSH_FRAME);
    expect(decodedPush.kind).toBe('push');
    if (decodedPush.kind !== 'push') throw new Error('expected push');
    expect(Array.from(encodePushSessionFrame(decodedPush.push))).toEqual(Array.from(PUSH_FRAME));
  });

  it('rejects inbound role 0 and role 4', () => {
    const w0 = new WireWriter();
    w0.writeArrayHeader(3);
    w0.writeUnsigned(0);
    w0.writeBin(Uint8Array.of(0xaa));
    expectStrictError(() => decodeServerSessionFrame(w0.finish()));

    const w4 = new WireWriter();
    w4.writeArrayHeader(3);
    w4.writeUnsigned(4);
    w4.writeBin(Uint8Array.of(0xaa, 0xbb, 0xcc));
    w4.writeBin(new Uint8Array([0x01, ...sig64(0x02)]));
    expectStrictError(() => decodeServerSessionFrame(w4.finish()));
  });

  it('rejects wrong arity, trailing bytes and non-array top level', () => {
    const responseCount2 = new WireWriter();
    responseCount2.writeArrayHeader(2);
    responseCount2.writeUnsigned(1);
    responseCount2.writeNil();
    expectStrictError(() => decodeServerSessionFrame(responseCount2.finish()));

    const responseCount4 = new WireWriter();
    responseCount4.writeArrayHeader(4);
    responseCount4.writeUnsigned(1);
    responseCount4.writeNil();
    responseCount4.writeBin(Uint8Array.of(1));
    responseCount4.writeNil();
    expectStrictError(() => decodeServerSessionFrame(responseCount4.finish()));

    const pushCount3 = new WireWriter();
    pushCount3.writeArrayHeader(3);
    pushCount3.writeUnsigned(3);
    pushCount3.writeNil();
    pushCount3.writeNil();
    expectStrictError(() => decodeServerSessionFrame(pushCount3.finish()));

    expectStrictError(() =>
      decodeServerSessionFrame(withTrailing(encodeSessionResponseFrame({ requestId: 1, res: Uint8Array.of(1) }))),
    );

    expectStrictError(() => decodeServerSessionFrame(Uint8Array.of(0xc0))); // nil
    expectStrictError(() => decodeServerSessionFrame(Uint8Array.of(0xa0))); // empty str
  });
});
