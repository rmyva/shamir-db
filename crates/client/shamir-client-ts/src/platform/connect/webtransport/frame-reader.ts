const PREFIX_LEN = 4;

/** What a chunk ended with: more may come, the close marker, or bytes after it. */
export type FrameReaderState = 'open' | 'closed' | 'trailing';

/**
 * Reassembles `[u32_be length][payload]` records from a byte stream cut
 * anywhere. Each record keeps its length prefix, as `WsFramer` expects. A
 * declared length above `limit` throws; a zero length is the peer's close
 * marker (as over TCP). Every byte is copied once.
 */
export class FrameReader {
  private readonly head = new Uint8Array(PREFIX_LEN);
  private headLength = 0;
  private frame: Uint8Array | undefined;
  private filled = 0;

  constructor(
    private readonly limit: number,
    private readonly onFrame: (frame: Uint8Array) => void,
  ) {}

  /** `true` while a record is incomplete. */
  get partial(): boolean {
    return this.headLength > 0;
  }

  push(chunk: Uint8Array): FrameReaderState {
    let at = 0;
    while (at < chunk.length) {
      if (this.frame === undefined) {
        const take = Math.min(PREFIX_LEN - this.headLength, chunk.length - at);
        this.head.set(chunk.subarray(at, at + take), this.headLength);
        this.headLength += take;
        at += take;
        if (this.headLength < PREFIX_LEN) break;
        const declared = new DataView(this.head.buffer).getUint32(0);
        if (declared === 0) {
          this.headLength = 0;
          return at < chunk.length ? 'trailing' : 'closed';
        }
        if (declared > this.limit) throw new Error(`frame too large: ${declared} bytes`);
        this.frame = new Uint8Array(PREFIX_LEN + declared);
        this.frame.set(this.head);
        this.filled = PREFIX_LEN;
      }
      const take = Math.min(this.frame.length - this.filled, chunk.length - at);
      this.frame.set(chunk.subarray(at, at + take), this.filled);
      this.filled += take;
      at += take;
      if (this.filled === this.frame.length) {
        const complete = this.frame;
        this.frame = undefined;
        this.headLength = 0;
        this.onFrame(complete);
      }
    }
    return 'open';
  }
}
