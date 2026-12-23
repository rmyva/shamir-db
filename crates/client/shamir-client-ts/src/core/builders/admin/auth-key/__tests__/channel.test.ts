import { describe, expect, it } from 'vitest';

import type { ChannelBinding } from '../../../../protocol/session/index.js';
import {
  browserWsBinding,
  ipcBinding,
  tcpPlainBinding,
  tlsExporterBinding,
} from '../../../../protocol/session/index.js';
import {
  BINDING_MODE_NONE,
  BINDING_MODE_TLS_NO_EXPORT,
  TRANSPORT_KIND_TCP,
  TRANSPORT_KIND_WS,
} from '../../../../protocol/scram.js';
import {
  assertAuthKeyChannelAllowed,
  AuthKeyChannelError,
  authKeyChannelKind,
  authKeyChannelRefusal,
} from '../channel.js';

describe('authKeyChannelKind', () => {
  it('leaves an unknown binding undefined (the server enforces)', () => {
    expect(authKeyChannelKind(undefined)).toBeUndefined();
    expect(authKeyChannelRefusal(undefined)).toBeUndefined();
    expect(() => assertAuthKeyChannelAllowed(undefined)).not.toThrow();
  });

  it('classifies the browser WS binding as browser and refuses it', () => {
    const binding = browserWsBinding();
    expect(authKeyChannelKind(binding)).toBe('browser');
    const refusal = authKeyChannelRefusal(binding);
    expect(refusal).toBeInstanceOf(AuthKeyChannelError);
    expect(refusal).toMatchObject({
      code: 'auth_key_channel_forbidden', retryable: false, channel: 'browser',
    });
    expect(() => assertAuthKeyChannelAllowed(binding)).toThrow(refusal!);
  });

  it('classifies the IPC binding as local-ipc and allows it', () => {
    const binding = ipcBinding();
    expect(authKeyChannelKind(binding)).toBe('local-ipc');
    expect(authKeyChannelRefusal(binding)).toBeUndefined();
    expect(() => assertAuthKeyChannelAllowed(binding)).not.toThrow();
  });

  it('classifies plain TCP as native and allows it', () => {
    const binding = tcpPlainBinding();
    expect(authKeyChannelKind(binding)).toBe('native');
    expect(() => assertAuthKeyChannelAllowed(binding)).not.toThrow();
  });

  it.each([TRANSPORT_KIND_TCP, TRANSPORT_KIND_WS] as const)(
    'classifies the TLS-exporter binding (transport %s) as native and allows it',
    (transportKind) => {
      const binding = tlsExporterBinding(transportKind, new Uint8Array(32));
      expect(authKeyChannelKind(binding)).toBe('native');
      expect(() => assertAuthKeyChannelAllowed(binding)).not.toThrow();
    },
  );

  it('leaves an unknown transport kind to the server', () => {
    const binding = { transportKind: 9, bindingMode: 0, exporter: new Uint8Array(32) } as unknown as ChannelBinding;
    expect(authKeyChannelKind(binding)).toBeUndefined();
    expect(() => assertAuthKeyChannelAllowed(binding)).not.toThrow();
  });

  it('treats only TLS_NO_EXPORT over WS as the browser profile', () => {
    const binding = {
      transportKind: TRANSPORT_KIND_WS, bindingMode: BINDING_MODE_NONE, exporter: new Uint8Array(32),
    } as ChannelBinding;
    expect(authKeyChannelKind(binding)).toBe('native');
    expect(() => assertAuthKeyChannelAllowed(binding)).not.toThrow();
  });

  it('exposes BINDING_MODE_TLS_NO_EXPORT as the browser binding mode', () => {
    expect(BINDING_MODE_TLS_NO_EXPORT).toBe(0x02);
    expect(browserWsBinding().bindingMode).toBe(BINDING_MODE_TLS_NO_EXPORT);
  });
});

describe('AuthKeyChannelError', () => {
  it('carries the typed refusal shape for the browser channel', () => {
    const error = new AuthKeyChannelError('browser');
    expect(error).toBeInstanceOf(Error);
    expect(error.code).toBe('auth_key_channel_forbidden');
    expect(error.retryable).toBe(false);
    expect(error.channel).toBe('browser');
    expect(error.message).toContain('browser');
  });

  it('carries the typed refusal shape for the REST channel', () => {
    const error = new AuthKeyChannelError('rest');
    expect(error.code).toBe('auth_key_channel_forbidden');
    expect(error.retryable).toBe(false);
    expect(error.channel).toBe('rest');
    expect(error.message).toContain('rest');
  });
});
