/**
 * Auth-key administration manifest re-exports. Wire builder functions are
 * exported through `admin/index.ts` (not here, to avoid duplicate re-exports);
 * send helpers are internal to `ShamirClient`.
 *
 * PLATFORM-AGNOSTIC.
 */

export type {
  ActiveKeysChoice,
  AddAuthKeyOp,
  AuthKeyAddOptions,
  AuthKeyAdminOp,
  AuthKeyAlgorithm,
  AuthKeyAdded,
  AuthKeyEnrollmentChallenge,
  AuthKeyEnrollmentOptions,
  AuthKeyListOptions,
  AuthKeyRevoked,
  AuthKeyRevokeOptions,
  AuthKeyView,
  AuthKeysListed,
  BeginAuthKeyEnrollmentOp,
  ListAuthKeysOp,
  RevokeAuthKeyOp,
} from './model.js';

export {
  AUTH_KEY_ALGORITHM_ED25519,
  ED25519_PUBLIC_KEY_BYTES,
  ED25519_SIGNATURE_BYTES,
  MAX_AUTH_KEY_KID_BYTES,
  MAX_AUTH_KEY_LABEL_BYTES,
} from './model.js';

export {
  assertAuthKeyChannelAllowed,
  AuthKeyChannelError,
  authKeyChannelKind,
  authKeyChannelRefusal,
  type AuthKeyChannelKind,
} from './channel.js';

export { AuthKeyProtocolError } from './decode.js';

export {
  assertEd25519PublicKey,
  assertEd25519Signature,
  buildAuthKeyEnrollmentTranscript,
} from './wire.js';
