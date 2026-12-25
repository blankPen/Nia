//! Present instants in the person's local timezone.
//!
//! Storage and wire formats stay UTC (`DateTime<Utc>`). Text shown to a
//! person or handed to an agent goes through here, with a numeric offset so
//! it stays unambiguous in every timezone.

use chrono::{DateTime, Local, SecondsFormat, Utc};

/// RFC3339 in local time with the offset, e.g. `2026-12-25T13:55:59+08:00`.
pub fn local_rfc3339(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local)
        .to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// Local wall-clock date, e.g. `2026-12-25`.
pub fn local_date(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%Y-%m-%d").to_string()
}

/// Local wall-clock time with offset, e.g. `2026-12-25 13:55 +08:00`.
pub fn local_display(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M %:z")
        .to_string()
}

/// Now on the local wall clock, in [`local_display`] form.
pub fn local_now_display() -> String {
    local_display(Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn local_rfc3339_keeps_the_instant_and_names_its_offset() {
        let at = Utc.with_ymd_and_hms(2026, 12, 25, 5, 55, 59).unwrap();
        let text = local_rfc3339(at);
        assert!(!text.ends_with('Z'));
        let parsed = DateTime::parse_from_rfc3339(&text).unwrap();
        assert_eq!(parsed.with_timezone(&Utc), at);
    }

    #[test]
    fn local_date_is_a_calendar_day() {
        let at = Utc.with_ymd_and_hms(2026, 12, 25, 5, 55, 59).unwrap();
        let date = local_date(at);
        assert_eq!(date.len(), 10);
        assert_eq!(date.as_bytes()[4], b'-');
    }
}
