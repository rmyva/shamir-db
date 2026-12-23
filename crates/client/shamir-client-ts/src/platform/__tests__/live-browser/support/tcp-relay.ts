/** A TCP relay between the browser and the server, so that a test can cut the connections. */

import * as net from 'node:net';

export class TcpRelay {
  private target = 0;
  private readonly inbound = new Set<net.Socket>();
  private readonly server: net.Server;

  private constructor() {
    this.server = net.createServer((client) => {
      const upstream = net.connect(this.target, '127.0.0.1');
      this.inbound.add(client);
      client.on('close', () => this.inbound.delete(client));
      for (const [from, to] of [[client, upstream], [upstream, client]] as const) {
        from.on('error', () => to.destroy());
        from.on('close', () => to.destroy());
        from.pipe(to);
      }
    });
  }

  static async start(): Promise<TcpRelay> {
    const relay = new TcpRelay();
    await new Promise<void>((resolve) => relay.server.listen(0, '127.0.0.1', resolve));
    return relay;
  }

  get port(): number {
    return (this.server.address() as net.AddressInfo).port;
  }

  forwardTo(port: number): void {
    this.target = port;
  }

  /** Drop every open connection; returns how many there were. New ones are accepted. */
  cut(): number {
    const open = this.inbound.size;
    for (const socket of this.inbound) socket.destroy();
    this.inbound.clear();
    return open;
  }

  async stop(): Promise<void> {
    this.cut();
    await new Promise<void>((resolve) => this.server.close(() => resolve()));
  }
}
