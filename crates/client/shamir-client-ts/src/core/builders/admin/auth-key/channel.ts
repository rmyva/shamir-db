/**
 * Channel gating for auth-key administration: forbidden over the browser-profile
 * channel (and by server policy over REST, which has no client binding today;
 * the browser cannot hold the auth-key admin capability safely).
 * Mirrors the server-side channel check for DbRequest ids 28-31.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { ChannelBinding } from '../../../protocol/session/index.js';
import {
  BINDING_MODE_TLS_NO_EXPORT,
  TRANSPORT_KIND_QUIC,
  TRANSPORT_KIND_TCP,
  TRANSPORT_KIND_UNIX,
  TRANSPORT_KIND_WS,
} from '../../../protocol/scram.js';

export type AuthKeyChannelKind = 'browser' | 'rest' | 'native' | 'local-ipc';

/** Thrown when auth-key administration is attempted over a forbidden channel. */
export class AuthKeyChannelError extends Error {
  readonly code = 'auth_key_channel_forbidden';
  readonly retryable = false;
  readonly channel: 'browser' | 'rest';

  constructor(channel: 'browser' | 'rest') {
    super(`authentication-key administration is not allowed over the ${channel} channel`);
    this.name = 'AuthKeyChannelError';
    this.channel = channel;
    Object.setPrototypeOf(this, AuthKeyChannelError.prototype);
  }
}

/**
 * Classify the transport of a channel binding. A future REST channel kind
 * must be classified here (the current client has no REST channel).
 */
export function authKeyChannelKind(binding: ChannelBinding | undefined): AuthKeyChannelKind | undefined {
  if (binding === undefined) return undefined; // unknown; server enforces
  switch (binding.transportKind) {
    case TRANSPORT_KIND_UNIX:
      return 'local-ipc';
    case TRANSPORT_KIND_WS:
    case TRANSPORT_KIND_QUIC:
      return binding.bindingMode === BINDING_MODE_TLS_NO_EXPORT ? 'browser' : 'native';
    case TRANSPORT_KIND_TCP:
      return 'native';
    default:
      return undefined;
  }
}

/** The refusal for browser/REST channels; `undefined` when the channel is allowed. */
export function authKeyChannelRefusal(binding: ChannelBinding | undefined): AuthKeyChannelError | undefined {
  const kind = authKeyChannelKind(binding);
  if (kind === 'browser' || kind === 'rest') return new AuthKeyChannelError(kind);
  return undefined;
}

/** Throws when auth-key administration is not allowed on this channel. */
export function assertAuthKeyChannelAllowed(binding: ChannelBinding | undefined): void {
  const refusal = authKeyChannelRefusal(binding);
  if (refusal !== undefined) throw refusal;
}
