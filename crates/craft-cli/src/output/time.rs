//! Timestamp formatting: relative for humans, RFC 3339 in `--json`.

use chrono::{DateTime, SecondsFormat, Utc};

/// `ts` relative to `now`: `just now`, `42s ago`, `5m ago`, `3h ago`,
/// `2d ago`, `in 5m`; beyond 30 days the calendar date.
#[must_use]
pub fn relative(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let delta = now.signed_duration_since(ts);
    let secs = delta.num_seconds();
    let (magnitude, future) = if secs < 0 {
        (-secs, true)
    } else {
        (secs, false)
    };
    if magnitude < 5 {
        return "just now".to_owned();
    }
    if magnitude >= 30 * 86_400 {
        return ts.format("%Y-%m-%d").to_string();
    }
    let text = duration_short(magnitude.unsigned_abs());
    if future {
        format!("in {text}")
    } else {
        format!("{text} ago")
    }
}

/// A compact duration: `42s`, `5m`, `3h`, `2d`.
#[must_use]
pub fn duration_short(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3_599 => format!("{}m", secs / 60),
        3_600..=86_399 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// A duration with two units for uptimes: `3h 12m`, `2d 4h`, `42s`.
#[must_use]
pub fn duration_long(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86_400,
        (secs % 86_400) / 3_600,
        (secs % 3_600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

/// RFC 3339 in UTC with second precision, the timestamp format of `--json`.
#[must_use]
pub fn rfc3339(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Renders an RFC 3339 string relative to `now`; other text is returned as is.
#[must_use]
pub fn relative_str(text: &str, now: DateTime<Utc>) -> String {
    match DateTime::parse_from_rfc3339(text) {
        Ok(ts) => relative(ts.with_timezone(&Utc), now),
        Err(_) => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + secs, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn relative_times() {
        let now = at(0);
        assert_eq!(relative(at(-2), now), "just now");
        assert_eq!(relative(at(-42), now), "42s ago");
        assert_eq!(relative(at(-300), now), "5m ago");
        assert_eq!(relative(at(-3 * 3600), now), "3h ago");
        assert_eq!(relative(at(-2 * 86_400), now), "2d ago");
        assert_eq!(relative(at(300), now), "in 5m");
        assert_eq!(relative(at(-40 * 86_400), now).len(), "2027-01-01".len());
    }

    #[test]
    fn durations() {
        assert_eq!(duration_long(42), "42s");
        assert_eq!(duration_long(125), "2m 5s");
        assert_eq!(duration_long(3 * 3600 + 12 * 60), "3h 12m");
        assert_eq!(duration_long(2 * 86_400 + 4 * 3600), "2d 4h");
    }

    #[test]
    fn rfc3339_is_utc_seconds() {
        assert_eq!(rfc3339(at(0)), "2027-01-15T08:00:00Z");
        assert_eq!(relative_str("2027-01-15T07:59:00Z", at(0)), "1m ago");
        assert_eq!(relative_str("not a time", at(0)), "not a time");
    }
}
