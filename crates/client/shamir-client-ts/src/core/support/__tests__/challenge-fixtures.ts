import { ARGON2_VERSION_13 } from '../../protocol/scram.js';

export interface ServerChallengeFields {
  salt: Uint8Array;
  memoryKb: number;
  time: number;
  parallelism: number;
  argon2Version?: number;
  serverNonce: Uint8Array;
  serverPubKey?: Uint8Array;
  challengeSig?: Uint8Array;
  challengeRotation?: Uint8Array;
}

/** Server-side challenge fixture tagged with the hello handshake version. */
export function serverChallenge(
  handshakeVersion: 1 | 2,
  fields: ServerChallengeFields,
): unknown[] {
  const challenge: unknown[] = [
    fields.salt,
    fields.memoryKb,
    fields.time,
    fields.parallelism,
    fields.argon2Version ?? ARGON2_VERSION_13,
    fields.serverNonce,
  ];
  if (handshakeVersion === 2) {
    challenge.push(
      fields.serverPubKey ?? new Uint8Array(32),
      fields.challengeSig ?? new Uint8Array(64),
      fields.challengeRotation ?? new Uint8Array(0),
    );
  }
  return challenge;
}
