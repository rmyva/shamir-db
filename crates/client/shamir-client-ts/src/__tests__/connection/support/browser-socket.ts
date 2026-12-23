import WebSocket from 'ws';

export interface BrowserSocketObservation {
  pathname: string;
  protocol: string;
  unexpectedStatus?: number;
  close?: { code: number; reason: string };
  waitForClose(timeoutMs: number): Promise<{ code: number; reason: string }>;
}

export interface BrowserSocketObserver {
  sockets: BrowserSocketObservation[];
  restore(): void;
}

export function installBrowserSocket(origin: string, ca?: string): BrowserSocketObserver {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'WebSocket');
  const sockets: BrowserSocketObservation[] = [];
  class InstrumentedSocket extends WebSocket {
    constructor(address: string | URL, protocols?: string | string[]) {
      const observation: BrowserSocketObservation = {
        pathname: '',
        protocol: '',
        waitForClose(timeoutMs) {
          if (observation.close) return Promise.resolve(observation.close);
          return new Promise((resolve, reject) => {
            const onClose = (code: number, reason: Buffer): void => {
              clearTimeout(timer);
              thisSocket.removeListener('close', onClose);
              observation.close = { code, reason: reason.toString() };
              resolve(observation.close);
            };
            const timer = setTimeout(() => {
              thisSocket.removeListener('close', onClose);
              reject(new Error('browser WebSocket close deadline exceeded'));
            }, timeoutMs);
            thisSocket.once('close', onClose);
          });
        },
      };
      let thisSocket: InstrumentedSocket;
      super(address, protocols, {
        origin,
        headers: { Host: 'localhost' },
        perMessageDeflate: false,
        maxPayload: 16 * 1024 * 1024,
        ...(ca ? { ca } : {}),
      });
      thisSocket = this;
      observation.pathname = new URL(this.url).pathname;
      this.on('error', () => undefined);
      this.on('open', () => { observation.protocol = this.protocol; });
      this.on('unexpected-response', (_request, response) => {
        observation.unexpectedStatus = response.statusCode;
        response.resume();
        this.terminate();
      });
      this.on('close', (code, reason) => { observation.close = { code, reason: reason.toString() }; });
      sockets.push(observation);
    }
  }
  Object.defineProperty(globalThis, 'WebSocket', { configurable: true, writable: true, value: InstrumentedSocket });
  return {
    sockets,
    restore() {
      if (previous) Object.defineProperty(globalThis, 'WebSocket', previous);
      else Reflect.deleteProperty(globalThis, 'WebSocket');
    },
  };
}
