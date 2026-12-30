/**
 * What an operator asks the server about itself: its log, its audit log and
 * its metrics. Superuser only, read-only, about this node alone. Mirrors
 * `admin/types/repl/observe`.
 *
 * Identities, positions and times are always `bigint`; other unsigned 64-bit
 * counters are `number` or, above 2^53, `bigint`.
 *
 * A continuation is an opaque text of the server: send it back unchanged,
 * together with the same filters. Only a missing one ends the walk, an empty
 * page may have one. One the server can no longer serve is refused with
 * `cursor_expired`: begin again without it.
 *
 * PLATFORM-AGNOSTIC.
 */

type U64 = number | bigint;

// ── the log ─────────────────────────────────────────────────────────

/** Severity of a log line, from the least to the most severe. */
export type LogLevel = 'trace' | 'debug' | 'info' | 'warn' | 'error';

/** `ring`: the newest lines, kept in memory since the start; `file`: the log file of the settings. */
export type LogSource = 'ring' | 'file';

/**
 * What happened to the file while it was read; the page has no lines then.
 * `rotated`: another file has the name now, begin again without a continuation.
 * `unavailable`: no file has the name at the moment.
 */
export type LogFileChange = 'rotated' | 'unavailable';

/** One page of the log. A filter left out lets every line pass; a text holds at most 1024 bytes. */
export interface ReadLogRequest {
  /** The ring when left out. */
  source?: LogSource;
  /** This level and the more severe ones. */
  min_level?: LogLevel;
  /** How the target of a line begins. */
  target_prefix?: string;
  /** Text that the message contains. */
  substring?: string;
  /** Earliest time, inclusive, in nanoseconds since the Unix epoch. */
  from_time_ns?: U64;
  /** Latest time, inclusive. */
  through_time_ns?: U64;
  /** Most lines in the reply: 100 when left out, 1024 at most. */
  limit?: number;
  /** {@link ReadLogReply.continuation} of an earlier reply from the same source. */
  continuation?: string;
}

export interface ReadLogOp extends ReadLogRequest {
  read_log: true;
}

export interface LogRecord {
  /**
   * Number of a line of the ring, only with {@link ReadLogReply.ring_id}. A line
   * that was still being written may come again on the next page: same `seq`.
   */
  seq?: bigint;
  /** Where a line of the file begins, in bytes. */
  offset?: bigint;
  /** Nanoseconds since the Unix epoch; absent when the line does not tell. */
  time_ns?: bigint;
  level: LogLevel;
  /** The part of the server that wrote the line. */
  target: string;
  /** The message and its fields, as the log prints them. */
  message: string;
  /** The line was too long for the ring and is cut. */
  truncated: boolean;
}

/**
 * Without a continuation in the request the newest lines come, newest first. A
 * continuation of the ring goes on to the lines written since, oldest first;
 * one of the file goes on to the older lines.
 */
export interface ReadLogReply {
  records: LogRecord[];
  /** The ring always gives one, also when no newer line exists yet. */
  continuation?: string;
  /** Identity of the ring, another one after every start; absent for the file. */
  ring_id?: bigint;
  /** Lines after the continuation of the request that the ring no longer has. */
  lost: U64;
  /** The continuation is of an earlier start: the page begins at the oldest line of this one. */
  restarted: boolean;
  /** The file changed while it was read. */
  file_change?: LogFileChange;
  /** Lines of the file that are no log lines. */
  damaged_lines: U64;
  /** Lines of the file that were skipped because of their length. */
  too_long_lines: U64;
  /** Bytes of the file that were read for this reply. */
  bytes_read: U64;
  /**
   * Older matching lines of the ring were left out by the limit or the size of
   * the reply, and no continuation leads to them: ask with a larger limit or
   * narrower filters. `false` for the file and after a continuation.
   */
  truncated: boolean;
}

// ── the audit log ───────────────────────────────────────────────────

/**
 * One page of the audit log. A filter left out lets every record pass, a text
 * has to be equal and holds at most 1024 bytes. The server writes a record
 * about the request itself.
 */
export interface ReadAuditRequest {
  /** Earliest time, inclusive, in nanoseconds since the Unix epoch. */
  from_time_ns?: U64;
  /** Latest time, inclusive. */
  through_time_ns?: U64;
  user?: string;
  event?: string;
  result?: string;
  /** Most records in the reply: 100 when left out, 1000 at most. */
  limit?: number;
  /** {@link ReadAuditReply.continuation} of an earlier reply. */
  continuation?: string;
}

export interface ReadAuditOp extends ReadAuditRequest {
  read_audit: true;
}

/** One record, without its authentication codes; the read does not verify their chain. */
export interface AuditRecord {
  /** Number of the record; it grows by one with every record. */
  seq: bigint;
  /** Nanoseconds since the Unix epoch. */
  time_ns: bigint;
  event: string;
  transport: string;
  /** Empty when the event has no user. */
  user: string;
  /** Network of the client, not its full address. Empty when unknown. */
  ip_subnet: string;
  /** The first eight bytes of the session id, empty for an event outside of a session. */
  session_id_prefix: Uint8Array;
  result: string;
  /**
   * What the event says beyond the members above, usually an object; `null` when
   * nothing. Details that are too large are left out: `{ details_left_out_bytes }`,
   * their number of bytes, is in their place.
   */
  details: unknown;
}

/** A file that is damaged or cannot be read does not end the reading: it is named. */
export interface ReadAuditReply {
  /** Newest first. */
  records: AuditRecord[];
  /** Goes on to older records; absent once the whole history has been read. */
  continuation?: string;
  /** Lines that are no audit records. */
  damaged_lines: U64;
  /** Lines that were skipped because of their length. */
  too_long_lines: U64;
  /** Names of the files that hold the lines counted above. */
  damaged_files: string[];
  /** Names of the files that could not be opened or read. */
  unreadable_files: string[];
  /** Bytes that were read for this reply. */
  bytes_read: U64;
}

// ── metrics ─────────────────────────────────────────────────────────

export interface ServerMetricsRequest {
  /** How the name of a metric begins, at most 1024 bytes; every metric when left out. */
  name_prefix?: string;
  /** Most samples in the reply: 1000 when left out, 10000 at most. There is no continuation. */
  limit?: number;
}

export interface ServerMetricsOp extends ServerMetricsRequest {
  server_metrics: true;
}

export type MetricKind = 'counter' | 'gauge' | 'histogram' | 'summary';

/** A gauge may be infinite or `NaN`. */
export type MetricValue = { counter: U64 } | { gauge: number };

export interface MetricLabel {
  name: string;
  value: string;
}

export interface MetricBucket {
  /** Largest value that belongs to it; absent for the last bucket, which has no bound. */
  upper_bound?: number;
  /** Values up to that bound, those of the smaller buckets included. */
  count: U64;
}

export interface MetricQuantile {
  /** From 0 to 1. */
  quantile: number;
  value: number;
}

/**
 * One metric with one set of labels. A counter and a gauge have a `value`, a
 * histogram has `buckets`, a summary `quantiles`, and both of them `sum` and
 * `count`. An empty list is left out.
 */
export interface MetricSample {
  name: string;
  labels: MetricLabel[];
  kind: MetricKind;
  value?: MetricValue;
  buckets?: MetricBucket[];
  sum?: number;
  count?: U64;
  quantiles?: MetricQuantile[];
}

export interface ServerMetricsReply {
  /** Sorted by name and labels. */
  samples: MetricSample[];
  /** Samples that match, also those beyond the limit. */
  total: U64;
  /** The reply was cut: ask with a longer prefix or a larger limit. */
  truncated: boolean;
}

export type ObserveOp = ReadLogOp | ReadAuditOp | ServerMetricsOp;
