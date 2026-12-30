/// Longest text of a filter in `read_log`, `read_audit` and `server_metrics`, in
/// bytes of UTF-8. A longer one is refused with `invalid_request`.
pub const MAX_FILTER_BYTES: usize = 1024;
