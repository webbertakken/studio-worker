//! How the UI writes durations, ages, days and times.

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};

/// `118 ms`, `12s`, `3m 04s`, `1h 12m`.
pub fn format_duration(d: chrono::Duration) -> String {
    let millis = d.num_milliseconds().max(0);
    if millis < 1000 {
        return format!("{millis} ms");
    }
    let secs = d.num_seconds().max(0);
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        let rem = secs % 60;
        return format!("{mins}m {rem:02}s");
    }
    let hours = mins / 60;
    let rem_min = mins % 60;
    format!("{hours}h {rem_min:02}m")
}

/// `5s ago`, `5m 12s ago`, `2h 05m ago`; a time ahead of `now` is `just now`.
pub fn format_age(now: DateTime<Utc>, when: DateTime<Utc>) -> String {
    let secs = now.signed_duration_since(when).num_seconds();
    if secs < 0 {
        return "just now".into();
    }
    if secs < 60 {
        return format!("{secs}s ago");
    }
    let mins = secs / 60;
    if mins < 60 {
        let rem = secs % 60;
        return format!("{mins}m {rem:02}s ago");
    }
    let hours = mins / 60;
    let rem_min = mins % 60;
    format!("{hours}h {rem_min:02}m ago")
}

/// A count with thousands separated: `7`, `1,284`, `12,000,001`.
pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Bytes in the largest unit that fits, with one decimal for less than 10 GB: `512M`, `6.2G`, `41G`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let (mut n, mut unit) = (bytes as f64, 0);
    while n >= 1024.0 && unit < UNITS.len() - 1 {
        n /= 1024.0;
        unit += 1;
    }
    let decimals = usize::from(unit >= 3 && n < 9.95);
    format!("{n:.decimals$}{}", UNITS[unit])
}

/// Used and whole, with the unit once when both share it: `41/64G`, `512M/24G`.
pub fn format_bytes_pair(used: u64, total: u64) -> String {
    let (used, total) = (format_bytes(used), format_bytes(total));
    match total
        .chars()
        .last()
        .and_then(|unit| used.strip_suffix(unit))
    {
        Some(used) => format!("{used}/{total}"),
        None => format!("{used}/{total}"),
    }
}

/// The heading of a day of jobs: `Today`, `Yesterday`, `Mon 21 Sep`, or
/// `21 Sep 2025` for another year.
pub fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    if day == today {
        "Today".into()
    } else if Some(day) == today.pred_opt() {
        "Yesterday".into()
    } else if day.year() == today.year() {
        day.format("%a %-d %b").to_string()
    } else {
        day.format("%-d %b %Y").to_string()
    }
}

/// `when` as `HH:MM:SS` in `tz`.
pub fn clock<Tz: TimeZone>(when: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    when.with_timezone(tz).format("%H:%M:%S").to_string()
}

/// `when` as `HH:MM:SS` when it is on `now`'s day in `tz`, else as
/// `2026-01-02 03:04`.
pub fn moment<Tz: TimeZone>(when: DateTime<Utc>, now: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if when.with_timezone(tz).date_naive() == now.with_timezone(tz).date_naive() {
        clock(when, tz)
    } else {
        when.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_separate_their_thousands() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(1_284), "1,284");
        assert_eq!(format_count(123_456), "123,456");
        assert_eq!(format_count(12_000_001), "12,000,001");
    }

    #[test]
    fn durations_cover_every_range() {
        let s = chrono::Duration::seconds;
        assert_eq!(
            format_duration(chrono::Duration::milliseconds(118)),
            "118 ms"
        );
        assert_eq!(format_duration(s(12)), "12s");
        assert_eq!(format_duration(s(184)), "3m 04s");
        assert_eq!(format_duration(s(3600 + 12 * 60)), "1h 12m");
        assert_eq!(format_duration(s(-5)), "0 ms");
    }

    #[test]
    fn ages_cover_every_range() {
        let at = |h, m, s| Utc.with_ymd_and_hms(2026, 5, 25, h, m, s).unwrap();
        assert_eq!(format_age(at(12, 0, 30), at(12, 0, 18)), "12s ago");
        assert_eq!(format_age(at(12, 5, 30), at(12, 0, 18)), "5m 12s ago");
        assert_eq!(format_age(at(14, 5, 0), at(12, 0, 0)), "2h 05m ago");
        assert_eq!(format_age(at(12, 0, 0), at(12, 0, 5)), "just now");
    }

    #[test]
    fn days_read_relative_to_today() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        let today = d(2026, 9, 26);
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(d(2026, 9, 25), today), "Yesterday");
        assert_eq!(day_label(d(2026, 9, 21), today), "Mon 21 Sep");
        assert_eq!(day_label(d(2025, 12, 31), today), "31 Dec 2025");
    }

    #[test]
    fn a_moment_is_a_clock_today_and_a_date_before() {
        let now = Utc.with_ymd_and_hms(2026, 1, 2, 12, 0, 0).unwrap();
        let today = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let before = Utc.with_ymd_and_hms(2026, 1, 1, 23, 4, 5).unwrap();
        assert_eq!(moment(today, now, &Utc), "03:04:05");
        assert_eq!(moment(before, now, &Utc), "2026-01-01 23:04");
    }

    #[test]
    fn times_read_in_the_given_zone() {
        let when = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        assert_eq!(clock(when, &Utc), "03:04:05");
        let plus_two = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(clock(when, &plus_two), "05:04:05");
    }

    #[test]
    fn bytes_read_in_the_largest_unit_that_fits() {
        const M: u64 = 1024 * 1024;
        let told = [0, 900, 512 * M, 6_349 * M, 41_984 * M, 1_572_864 * M].map(format_bytes);
        assert_eq!(told, ["0B", "900B", "512M", "6.2G", "41G", "1.5T"]);
        assert_eq!(format_bytes_pair(41_984 * M, 65_536 * M), "41/64G");
        assert_eq!(format_bytes_pair(512 * M, 24_576 * M), "512M/24G");
    }
}
