/**
 * Node `fetch` for the REST listener, pinned to the certificate the
 * authenticated connection named (the listener's certificate is usually
 * self-signed). Nothing is written before the certificate matches.
 */

import { createHash } from 'node:crypto';
import { request as httpRequest } from 'node:http';
import { isIP } from 'node:net';
import { connect as tlsConnect, type TLSSocket } from 'node:tls';

import type { RestFetch, RestFetchResponse } from '../../core/protocol/rest/client.js';
import { RestNotSentError } from '../../core/support/errors.js';

/** Largest reply body read. */
const MAX_BODY_BYTES = 64 * 1024 * 1024;

/** TLS 1.3 to `url`, closed unless the server presents the pinned certificate. */
function pinnedSocket(url: URL, pin: Uint8Array, signal: AbortSignal | undefined): Promise<TLSSocket> {
  const host = url.hostname.replace(/^\[|\]$/g, '');
  return new Promise((resolve, reject) => {
    const socket = tlsConnect({
      host,
      port: url.port === '' ? 443 : Number(url.port),
      ...(isIP(host) === 0 ? { servername: host } : {}),
      // Trust is the pin checked below, not a CA chain.
      rejectUnauthorized: false,
      minVersion: 'TLSv1.3',
      ALPNProtocols: ['http/1.1'],
    });
    const fail = (reason: string): void => {
      socket.destroy();
      reject(new RestNotSentError(reason));
    };
    const onError = (err: Error): void => fail(err.message);
    const onAbort = (): void => fail('timed out');
    socket.once('error', onError);
    signal?.addEventListener('abort', onAbort, { once: true });
    socket.once('secureConnect', () => {
      signal?.removeEventListener('abort', onAbort);
      socket.off('error', onError);
      const certificate = socket.getPeerCertificate(true).raw;
      if (certificate === undefined || !createHash('sha256').update(certificate).digest().equals(pin)) {
        fail('the listener presented another certificate');
        return;
      }
      resolve(socket);
    });
  });
}

/** A {@link RestFetch} that trusts exactly the certificate with `certificateSha256`. */
export function pinnedRestFetch(certificateSha256: Uint8Array): RestFetch {
  const pin = Uint8Array.from(certificateSha256);
  return async (target, init) => {
    const url = new URL(target);
    const socket = await pinnedSocket(url, pin, init.signal);
    return new Promise<RestFetchResponse>((resolve, reject) => {
      const headers: Record<string, string> = { ...init.headers, Host: url.host, Connection: 'close' };
      if (init.body !== undefined) headers['Content-Length'] = String(init.body.length);
      const request = httpRequest({ method: init.method, path: url.pathname, headers, createConnection: () => socket });
      const fail = (err: Error): void => {
        socket.destroy();
        reject(err);
      };
      init.signal?.addEventListener('abort', () => fail(new Error('timed out')), { once: true });
      request.once('error', fail);
      request.once('response', (response) => {
        const chunks: Buffer[] = [];
        let size = 0;
        response.on('data', (chunk: Buffer) => {
          size += chunk.length;
          if (size > MAX_BODY_BYTES) fail(new Error('reply too large'));
          else chunks.push(chunk);
        });
        response.once('error', fail);
        response.once('aborted', () => fail(new Error('reply cut short')));
        response.once('end', () => {
          const body = Uint8Array.from(Buffer.concat(chunks));
          socket.destroy();
          resolve({ status: response.statusCode ?? 0, arrayBuffer: async () => body.buffer });
        });
      });
      request.end(init.body === undefined ? undefined : Buffer.from(init.body));
    });
  };
}
