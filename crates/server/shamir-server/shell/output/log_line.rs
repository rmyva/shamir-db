//! A line of the server log as text for the terminal.

use serde_json::Value as Json;

/// `2026-01-01T00:00:00.123Z WARN  node: message` of a projected line, whose
/// texts are sanitized already. `None` for anything else.
pub(super) fn log_line(line: &Json) -> Option<String> {
    let text = |name: &str| line.get(name).and_then(Json::as_str);
    let time = text("time_ns")
        .and_then(|ns| ns.parse().ok())
        .map_or_else(|| String::from("-"), utc);
    let level = text("level")?.to_uppercase();
    let (target, message) = (text("target")?, text("message")?);
    let cut = match line.get("truncated") {
        Some(Json::Bool(true)) => " [cut]",
        _ => "",
    };
    Some(format!("{time} {level:<5} {target}: {message}{cut}"))
}

/// Nanoseconds since the Unix epoch as a time in UTC, to the millisecond.
fn utc(ns: u64) -> String {
    let (seconds, ms) = (ns / 1_000_000_000, ns / 1_000_000 % 1000);
    let (days, clock) = (seconds / 86_400, seconds % 86_400);
    // The Gregorian calendar repeats every 400 years. Years that begin with
    // March have their leap day at the end.
    let days = days + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = era * 400 + year_of_era + u64::from(month <= 2);
    let (hour, minute, second) = (clock / 3600, clock / 60 % 60, clock % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}
