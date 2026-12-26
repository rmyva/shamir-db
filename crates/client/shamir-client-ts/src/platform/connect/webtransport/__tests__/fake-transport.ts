/**
 * A scripted `WebTransport`: what the server side sends is cut as the test
 * says, writes can be held back. Not a test file.
 */

import { ReadableStream, WritableStream, type ReadableStreamDefaultController } from 'node:stream/web';

import type {
  WebTransportInit,
  WebTransportLike,
  WebTransportStreamLike,
} from '../../../../core/types/connection.js';

/** The peer a session is wired to (`FakePeerSocket` fits). */
export interface FakePeer {
  send(data: Uint8Array): void;
  onMessage(handler: (data: Uint8Array) => void): void;
}

export interface FakeConfig {
  /** `ready` rejects with this. */
  refuse?: Error;
  /** `ready` never settles. */
  stallReady?: boolean;
  /** How the bytes of one server write arrive. */
  cut?: (bytes: Uint8Array) => Uint8Array[];
  peer?: FakePeer;
}

export const byteByByte = (bytes: Uint8Array): Uint8Array[] =>
  Array.from(bytes, (byte) => Uint8Array.of(byte));

function controlled<T>(): {
  stream: ReadableStream<T>;
  controller: ReadableStreamDefaultController<T>;
} {
  let controller!: ReadableStreamDefaultController<T>;
  const stream = new ReadableStream<T>({ start: (c) => { controller = c; } });
  return { stream, controller };
}

export class FakeSession implements WebTransportLike {
  readonly ready: Promise<void>;
  readonly closed: Promise<unknown>;
  /** Chunks the client wrote, in order. */
  readonly written: Uint8Array[] = [];
  /** Writes that reached the stream, held back ones included. */
  writeCalls = 0;
  closeCalls = 0;

  private readonly down = controlled<Uint8Array>();
  private readonly bidi = controlled<unknown>();
  private readonly uni = controlled<unknown>();
  private readonly datagramSource = controlled<unknown>();
  private endClosed!: (info: unknown) => void;
  private failClosed!: (error: Error) => void;
  private gate: Promise<void> | undefined;
  private openGate: (() => void) | undefined;

  readonly incomingBidirectionalStreams = this.bidi.stream;
  readonly incomingUnidirectionalStreams = this.uni.stream;
  readonly datagrams = { readable: this.datagramSource.stream };

  constructor(
    readonly url: string,
    readonly init: WebTransportInit | undefined,
    private readonly config: FakeConfig,
  ) {
    this.ready = config.stallReady
      ? new Promise(() => {})
      : config.refuse ? Promise.reject(config.refuse) : Promise.resolve();
    this.ready.catch(() => undefined);
    this.closed = new Promise((resolve, reject) => {
      this.endClosed = resolve;
      this.failClosed = reject;
    });
    this.closed.catch(() => undefined);
    config.peer?.onMessage((bytes) => this.serverSend(bytes));
  }

  createBidirectionalStream(): Promise<WebTransportStreamLike> {
    const writable = new WritableStream<Uint8Array>({
      write: async (chunk) => {
        this.writeCalls += 1;
        if (this.gate !== undefined) await this.gate;
        this.written.push(chunk);
        this.config.peer?.send(chunk);
      },
    });
    return Promise.resolve({ readable: this.down.stream, writable });
  }

  close(): void {
    this.closeCalls += 1;
    this.endClosed({ closeCode: 0 });
  }

  /** Writes from now on wait until `release`. */
  hold(): void {
    this.gate = new Promise((resolve) => { this.openGate = resolve; });
  }

  release(): void {
    this.gate = undefined;
    this.openGate?.();
  }

  serverSend(bytes: Uint8Array): void {
    for (const piece of this.config.cut?.(bytes) ?? [bytes]) this.down.controller.enqueue(piece);
  }

  /** The server finishes its side of the stream. */
  serverFin(): void {
    this.down.controller.close();
  }

  /** The server closes the session in order. */
  serverClose(): void {
    this.endClosed({ closeCode: 7, reason: 'bye' });
    this.down.controller.error(new Error('session closed'));
  }

  /** The connection breaks. */
  serverAbort(error: Error): void {
    this.failClosed(error);
    this.down.controller.error(error);
  }

  serverOpens(kind: 'bidirectional' | 'unidirectional' | 'datagram'): void {
    const target = { bidirectional: this.bidi, unidirectional: this.uni, datagram: this.datagramSource }[kind];
    target.controller.enqueue({});
  }
}

/** A constructor for `webTransport.implementation` and the sessions it made. */
export function fakeTransport(config: FakeConfig = {}): {
  Transport: new (url: string, init?: WebTransportInit) => FakeSession;
  sessions: FakeSession[];
} {
  const sessions: FakeSession[] = [];
  class Transport extends FakeSession {
    constructor(url: string, init?: WebTransportInit) {
      super(url, init, config);
      sessions.push(this);
    }
  }
  return { Transport, sessions };
}
