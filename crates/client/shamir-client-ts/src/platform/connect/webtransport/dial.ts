import { webTransportBinding } from '../../../core/protocol/session/binding.js';
import type { SessionLink, WebTransportSessionEndpoint } from '../../../core/protocol/session/endpoint.js';
import { ShamirTimeoutError, WebTransportUnavailableError } from '../../../core/support/errors.js';
import type { WebTransportConstructor, WebTransportLike } from '../../../core/types/connection.js';
import { WebTransportSocket } from './socket.js';

const TIMEOUT_HINT = 'no WebTransport answer; check that UDP reaches the server port (there is no fallback)';

/**
 * Open a WebTransport session and the one bidirectional stream of the
 * connection. No pooling and no fallback to HTTP/2. The session is closed on
 * a refusal or when `connectTimeoutMs` (`<= 0`: none) runs out.
 */
export async function dialWebTransport(
  endpoint: WebTransportSessionEndpoint,
  opts: { connectTimeoutMs: number },
): Promise<SessionLink> {
  const Transport = endpoint.implementation
    ?? (globalThis as { WebTransport?: WebTransportConstructor }).WebTransport;
  if (Transport === undefined) throw new WebTransportUnavailableError();
  const refused = (error: unknown): Error => new Error(
    `WebTransport failed to connect to ${endpoint.url}: ${error instanceof Error ? error.message : String(error)}`,
    { cause: error },
  );

  let transport: WebTransportLike;
  try {
    transport = new Transport(endpoint.url, {
      allowPooling: false,
      requireUnreliable: true,
      ...(endpoint.serverCertificateHashes === undefined
        ? {}
        : { serverCertificateHashes: [...endpoint.serverCertificateHashes] }),
    });
  } catch (error) {
    throw refused(error);
  }
  // Reported through `ready` here and through the socket later.
  transport.closed.catch(() => undefined);

  const attempt = (async (): Promise<SessionLink> => {
    try {
      await transport.ready;
      const stream = await transport.createBidirectionalStream();
      return { socket: new WebTransportSocket(transport, stream), binding: webTransportBinding() };
    } catch (error) {
      throw refused(error);
    }
  })();

  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_resolve, reject) => {
    if (opts.connectTimeoutMs <= 0) return;
    timer = setTimeout(
      () => reject(new ShamirTimeoutError('connect', opts.connectTimeoutMs, false, TIMEOUT_HINT)),
      opts.connectTimeoutMs,
    );
  });
  try {
    return await Promise.race([attempt, deadline]);
  } catch (error) {
    try {
      transport.close();
    } catch {
      // A session that never opened may refuse to be closed.
    }
    throw error;
  } finally {
    clearTimeout(timer);
  }
}
