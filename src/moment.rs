//! Moments in time as text for other programs: RFC 3339 in UTC, `2026-05-25T12:00:30Z`.

use jiff::Timestamp;

/// With three digits of a second, always: the studio puts log lines in order by this text.
pub fn to_the_millisecond(at: Timestamp) -> String {
    format!("{at:.3}")
}

/// Without a part of a second.
pub fn to_the_second(at: Timestamp) -> String {
    format!("{at:.0}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(at: &str) -> (String, String) {
        let at = at.parse().unwrap();
        (to_the_millisecond(at), to_the_second(at))
    }

    #[test]
    fn a_whole_second_still_has_three_digits() {
        let (millis, secs) = told("2026-05-25T12:00:30Z");
        assert_eq!(millis, "2026-05-25T12:00:30.000Z");
        assert_eq!(secs, "2026-05-25T12:00:30Z");
    }

    #[test]
    fn what_is_left_out_is_cut_off_never_rounded_into_the_future() {
        let (millis, secs) = told("2026-12-31T23:59:59.999999999Z");
        assert_eq!(millis, "2026-12-31T23:59:59.999Z");
        assert_eq!(secs, "2026-12-31T23:59:59Z");
    }

    #[test]
    fn another_offset_is_told_in_utc() {
        let (millis, _) = told("2026-05-25T14:00:30.5+02:00");
        assert_eq!(millis, "2026-05-25T12:00:30.500Z");
    }
}
