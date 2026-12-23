/** A DevTools protocol connection over the WebSocket of Node 22. */

export interface CdpEvent {
  method: string;
  params: Record<string, unknown>;
  sessionId?: string;
}

interface Pending {
  resolve: (result: unknown) => void;
  reject: (error: Error) => void;
}

export class CdpConnection {
  private nextId = 1;
  private readonly pending = new Map<number, Pending>();
  private readonly listeners = new Set<(event: CdpEvent) => void>();

  private constructor(private readonly socket: WebSocket) {
    socket.addEventListener('message', (frame) => this.receive(String(frame.data)));
    socket.addEventListener('close', () => {
      for (const call of this.pending.values()) call.reject(new Error('DevTools connection closed'));
      this.pending.clear();
    });
  }

  static open(url: string): Promise<CdpConnection> {
    return new Promise((resolve, reject) => {
      const socket = new WebSocket(url);
      socket.addEventListener('open', () => resolve(new CdpConnection(socket)), { once: true });
      socket.addEventListener('error', () => reject(new Error(`DevTools connection failed: ${url}`)), {
        once: true,
      });
    });
  }

  /** One command; `sessionId` addresses an attached page. */
  send<T = Record<string, unknown>>(method: string, params: object = {}, sessionId?: string): Promise<T> {
    const id = this.nextId++;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (result: unknown) => void, reject });
      this.socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  }

  /** Listen to every event; returns the unsubscribe. */
  subscribe(listener: (event: CdpEvent) => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  close(): void {
    this.socket.close();
  }

  private receive(text: string): void {
    const frame = JSON.parse(text) as CdpEvent & {
      id?: number;
      result?: unknown;
      error?: { message: string };
    };
    if (frame.id === undefined) {
      for (const listener of this.listeners) listener(frame);
      return;
    }
    const call = this.pending.get(frame.id);
    this.pending.delete(frame.id);
    if (frame.error !== undefined) call?.reject(new Error(frame.error.message));
    else call?.resolve(frame.result);
  }
}
