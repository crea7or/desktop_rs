//! Commit dates as Desktop shows them: relative ("3 days ago", from `format-relative.ts`)
//! or absolute ("Dec 3, 2025 14:03"), parsed from Git's strict ISO 8601 (`%aI`) output.

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A Git timestamp: seconds since the Unix epoch, plus the local wall-clock fields it was
/// written with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timestamp {
    pub unix: i64,
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
}

/// Days from 1970-01-01 to the given civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Parses `YYYY-MM-DDTHH:MM:SS` followed by `Z` or `±HH:MM`.
pub fn parse(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<u32>().ok();
    if text.len() < 20 || text.as_bytes()[4] != b'-' || text.as_bytes()[10] != b'T' {
        return None;
    }
    let year = i64::from(number(0..4)?);
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let offset = match &text[19..] {
        "Z" => 0,
        zone if zone.len() == 6 && matches!(&zone[..1], "+" | "-") => {
            let hours = i64::from(zone[1..3].parse::<u32>().ok()?);
            let minutes = i64::from(zone[4..6].parse::<u32>().ok()?);
            let seconds = hours * 3600 + minutes * 60;
            if zone.starts_with('-') {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    let local = days_from_civil(year, month, day) * 86_400
        + i64::from(hour) * 3600
        + i64::from(minute) * 60
        + i64::from(second);
    Some(Timestamp {
        unix: local - offset,
        year,
        month,
        day,
        hour,
        minute,
    })
}

/// The current time in seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Desktop's `formatRelative` in English with `numeric: 'auto'`.
pub fn relative(then: i64, now: i64) -> String {
    let diff = then - now;
    let past = diff <= 0;
    let round = |value: f64| value.round() as i64;
    let seconds = round(diff.unsigned_abs() as f64);
    let minutes = round(seconds as f64 / 60.);
    let hours = round(minutes as f64 / 60.);
    let days = round(hours as f64 / 24.);
    let months = round(days as f64 / 30.);
    let years = round(months as f64 / 12.);
    let phrase = |count: i64, unit: &str, last: &str, next: &str| match count {
        1 if past => last.to_owned(),
        1 => next.to_owned(),
        _ if past => format!("{count} {unit}s ago"),
        _ => format!("in {count} {unit}s"),
    };
    if seconds < 45 {
        "just now".to_owned()
    } else if minutes < 45 {
        phrase(minutes, "minute", "1 minute ago", "in 1 minute")
    } else if hours < 24 {
        phrase(hours, "hour", "1 hour ago", "in 1 hour")
    } else if days < 30 {
        phrase(days, "day", "yesterday", "tomorrow")
    } else if months < 18 {
        phrase(months, "month", "last month", "next month")
    } else {
        phrase(years, "year", "last year", "next year")
    }
}

/// The absolute date shown when the "Show absolute dates" preference is on.
pub fn absolute(time: &Timestamp) -> String {
    format!(
        "{} {}, {} {:02}:{:02}",
        MONTHS[time.month as usize - 1],
        time.day,
        time.year,
        time.hour,
        time.minute
    )
}

/// A commit date for display, falling back to the raw text when Git's output is unexpected.
pub fn display(text: &str, absolute_dates: bool) -> String {
    match parse(text) {
        Some(time) if absolute_dates => absolute(&time),
        Some(time) => relative(time.unix, now()),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_strict_iso_dates() {
        let time = parse("2024-02-29T23:30:05+02:00").unwrap();
        assert_eq!(time.unix, 1_709_242_205);
        assert_eq!(parse("1970-01-01T00:00:00Z").unwrap().unix, 0);
        assert_eq!(parse("1969-12-31T19:00:00-05:00").unwrap().unix, 0);
        assert!(parse("not a date").is_none());
        assert!(parse("2024-13-01T00:00:00Z").is_none());
        assert_eq!(absolute(&time), "Feb 29, 2024 23:30");
    }

    #[test]
    fn relative_matches_desktop_wording() {
        let now = 1_000_000_000;
        assert_eq!(relative(now - 10, now), "just now");
        assert_eq!(relative(now - 60, now), "1 minute ago");
        assert_eq!(relative(now - 30 * 60, now), "30 minutes ago");
        assert_eq!(relative(now - 50 * 60, now), "1 hour ago");
        assert_eq!(relative(now - 5 * 3600, now), "5 hours ago");
        assert_eq!(relative(now - 30 * 3600, now), "yesterday");
        assert_eq!(relative(now - 3 * 86_400, now), "3 days ago");
        assert_eq!(relative(now - 40 * 86_400, now), "last month");
        assert_eq!(relative(now - 200 * 86_400, now), "7 months ago");
        assert_eq!(relative(now - 800 * 86_400, now), "2 years ago");
        assert_eq!(relative(now + 3 * 86_400, now), "in 3 days");
    }
}
