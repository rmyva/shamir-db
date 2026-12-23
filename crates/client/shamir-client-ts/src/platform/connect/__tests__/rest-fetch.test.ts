import { EventEmitter } from 'node:events';
import { afterEach, describe, expect, it, vi } from 'vitest';

class FakeTlsSocket extends EventEmitter {
  destroy = vi.fn();
  write = vi.fn();
  end = vi.fn();
  getPeerCertificate = () => ({ raw: Buffer.from('another certificate') });
}

afterEach(() => {
  vi.resetModules();
  vi.doUnmock('node:tls');
});

describe('pinnedRestFetch', () => {
  it('writes nothing to a listener presenting another certificate', async () => {
    const fake = new FakeTlsSocket();
    const connect = vi.fn(() => {
      queueMicrotask(() => fake.emit('secureConnect'));
      return fake;
    });
    vi.doMock('node:tls', () => ({ connect, default: { connect } }));
    const { pinnedRestFetch } = await import('../rest-fetch.js');
    // Same module registry as rest-fetch.js.
    const { RestNotSentError } = await import('../../../core/support/errors.js');

    const fetch = pinnedRestFetch(new Uint8Array(32));
    await expect(
      fetch('https://localhost:8443/shamir/v1/request', { method: 'POST', body: new Uint8Array([1]) }),
    ).rejects.toBeInstanceOf(RestNotSentError);
    expect(fake.write).not.toHaveBeenCalled();
    expect(fake.destroy).toHaveBeenCalled();
  });
});
