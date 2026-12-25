import { MAX_FRAME_SIZE_DEFAULT } from '../../../core/protocol/framing.js';
import { ShamirDbError } from '../../../core/support/errors.js';
import type { Socket } from '../../../core/support/platform.js';
import type {
  ReadableStreamLike,
  WebTransportLike,
  WebTransportStreamLike,
} from '../../../core/types/connection.js';
import { FrameReader, type FrameReaderState } from './frame-reader.js';

/** How long `close` waits for the last writes before it drops the session. */
const CLOSE_GRACE_MS = 2000;
/** How long a failed stream waits to learn that the session was closed in order. */
const CLOSE_SETTLE_MS = 250;

type SessionEnd = { clean: true } | { clean: false; error: unknown };

function asError(error: unknown): Error {
  return error instanceof Error ? error : new Error(String(error));
}

function within<T>(promise: Promise<T>, ms: number): Promise<T | undefined> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const elapsed = new Promise<undefined>((resolve) => {
    timer = setTimeout(() => resolve(undefined), ms);
    (timer as { unref?: () => void }).unref?.();
  });
  return Promise.race([promise, elapsed]).finally(() => clearTimeout(timer));
}

/**
 * The one bidirectional stream of a WebTransport session as a {@link Socket}.
 * A second stream, a unidirectional stream or a datagram from the server is a
 * protocol violation and ends the session.
 */
export class WebTransportSocket implements Socket {
  private readonly reader: ReturnType<WebTransportStreamLike['readable']['getReader']>;
  private readonly writer: ReturnType<WebTransportStreamLike['writable']['getWriter']>;
  private readonly sessionEnd: Promise<SessionEnd>;
  private readonly messageHandlers: Array<(data: Uint8Array) => void> = [];
  private readonly closeHandlers: Array<(err?: Error) => void> = [];
  private writes: Promise<void> = Promise.resolve();
  private releaseWrite: (() => void) | undefined;
  private closing: Promise<void> | undefined;
  private reading = false;
  private ended = false;
  private endError: Error | undefined;

  constructor(
    private readonly transport: WebTransportLike,
    stream: WebTransportStreamLike,
  ) {
    this.reader = stream.readable.getReader();
    this.writer = stream.writable.getWriter();
    this.sessionEnd = transport.closed.then(
      (): SessionEnd => ({ clean: true }),
      (error: unknown): SessionEnd => ({ clean: false, error }),
    );
    // The stream normally ends with the session; this covers one that does not.
    void this.sessionEnd.then(async (end) => {
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, CLOSE_SETTLE_MS);
        (timer as { unref?: () => void }).unref?.();
      });
      this.finish(end.clean ? undefined : asError(end.error));
    });
    this.refuse(transport.incomingBidirectionalStreams, 'opened a second stream');
    this.refuse(transport.incomingUnidirectionalStreams, 'opened a unidirectional stream');
    this.refuse(transport.datagrams?.readable, 'sent a datagram');
  }

  send(data: Uint8Array): void {
    if (this.ended || this.closing !== undefined) throw this.endError ?? new Error('connection closed');
    this.writes = this.writes.then(() => this.write(data));
  }

  drained(): Promise<void> | undefined {
    return this.ended ? undefined : this.writes;
  }

  onMessage(handler: (data: Uint8Array) => void): void {
    this.messageHandlers.push(handler);
    if (this.reading) return;
    this.reading = true;
    void this.read();
  }

  onClose(handler: (err?: Error) => void): void {
    if (this.ended) handler(this.endError);
    else this.closeHandlers.push(handler);
  }

  close(): Promise<void> {
    this.closing ??= this.shutdown();
    return this.closing;
  }

  private async shutdown(): Promise<void> {
    if (this.ended) return;
    const flushed = this.writes.then(() => this.writer.close()).catch(() => undefined);
    await within(flushed, CLOSE_GRACE_MS);
    this.finish(undefined);
  }

  /** `ready` of the writer, or the end of the socket, whichever comes first. */
  private writable(): Promise<unknown> {
    return new Promise((resolve, reject) => {
      this.releaseWrite = () => resolve(undefined);
      this.writer.ready.then(resolve, reject);
    });
  }

  private async write(data: Uint8Array): Promise<void> {
    if (this.ended) return;
    try {
      await this.writable();
      if (this.ended) return;
      this.writer.write(data).catch((error: unknown) => void this.broken(error, false));
      await this.writable();
    } catch (error) {
      void this.broken(error, false);
    }
  }

  private async read(): Promise<void> {
    const frames = new FrameReader(MAX_FRAME_SIZE_DEFAULT, (frame) => {
      for (const handler of this.messageHandlers) handler(frame);
    });
    const truncated = (): Error | undefined =>
      frames.partial ? new Error('truncated frame at close') : undefined;
    try {
      while (!this.ended) {
        const { done, value } = await this.reader.read();
        if (this.ended) return;
        if (done || value === undefined) {
          this.finish(truncated());
          return;
        }
        let state: FrameReaderState;
        try {
          state = frames.push(value);
        } catch (error) {
          // Not a truncated record: the reader refused what it was given.
          this.finish(asError(error));
          return;
        }
        if (state !== 'open') {
          this.finish(state === 'trailing' ? new Error('bytes after close marker') : undefined);
        }
      }
    } catch (error) {
      await this.broken(error, frames.partial);
    }
  }

  /** A stream failure; a session closed in order is not an error. */
  private async broken(error: unknown, partial: boolean): Promise<void> {
    const end = await within(this.sessionEnd, CLOSE_SETTLE_MS);
    if (partial) this.finish(new Error('truncated frame at close', { cause: error }));
    else this.finish(end?.clean ? undefined : asError(end === undefined ? error : end.error));
  }

  private refuse(source: ReadableStreamLike<unknown> | undefined, what: string): void {
    source?.getReader().read().then(
      ({ done }) => {
        if (!done) this.finish(new ShamirDbError('protocol_violation', `the server ${what}`));
      },
      () => undefined,
    );
  }

  /** The first end wins; it is reported once and drops the session. */
  private finish(error: Error | undefined): void {
    if (this.ended) return;
    this.ended = true;
    this.endError = error;
    this.releaseWrite?.();
    for (const handler of this.closeHandlers) handler(error);
    void this.reader.cancel().catch(() => undefined);
    try {
      this.transport.close({ closeCode: 0, reason: '' });
    } catch {
      // Already closed or failed.
    }
  }
}
