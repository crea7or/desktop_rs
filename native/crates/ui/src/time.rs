//! Commit dates as Desktop shows them: relative ("3 days ago", from `format-relative.ts`)
//! or absolute in the Formatting preferences' patterns ("Dec 3, 2025 14:03"), parsed from
//! Git's strict ISO 8601 (`%aI`) output.

use desktop_core::{DateFormat, TimeFormat};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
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
    second: u32,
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

/// The month and year of a Unix time, in UTC: "June 2019".
pub fn month(unix: i64) -> String {
    // The inverse of `days_from_civil`.
    let days = unix.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    // The computed year starts in March.
    let (month, next) = if month < 10 {
        (month + 2, 0)
    } else {
        (month - 10, 1)
    };
    format!(
        "{} {}",
        MONTHS[month as usize],
        year_of_era + era * 400 + next
    )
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
        second,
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

/// The date and time patterns absolute dates are written in.
pub type DateStyle = (DateFormat, TimeFormat);

/// Desktop's `formatDate`: the date pattern, a space, and the time pattern, written with
/// date-fns' tokens.
pub fn absolute(time: &Timestamp, (date, clock): DateStyle) -> String {
    format!(
        "{} {}",
        write_pattern(time, date.pattern()),
        write_pattern(time, clock.pattern())
    )
}

fn write_pattern(time: &Timestamp, pattern: &str) -> String {
    let month = MONTHS[time.month as usize - 1];
    let hour12 = match time.hour % 12 {
        0 => 12,
        hour => hour,
    };
    let ordinal = |day: u32| {
        let suffix = match (day % 10, day % 100) {
            (_, 11..=13) => "th",
            (1, _) => "st",
            (2, _) => "nd",
            (3, _) => "rd",
            _ => "th",
        };
        format!("{day}{suffix}")
    };
    let mut out = String::new();
    let mut rest = pattern;
    while !rest.is_empty() {
        let tokens: [(&str, String); 13] = [
            ("MMMM", month.to_owned()),
            ("MMM", month[..3].to_owned()),
            ("MM", format!("{:02}", time.month)),
            ("yyyy", format!("{:04}", time.year)),
            ("yy", format!("{:02}", time.year.rem_euclid(100))),
            ("do", ordinal(time.day)),
            ("dd", format!("{:02}", time.day)),
            ("d", time.day.to_string()),
            ("HH", format!("{:02}", time.hour)),
            ("h", hour12.to_string()),
            ("mm", format!("{:02}", time.minute)),
            ("ss", format!("{:02}", time.second)),
            ("aaa", if time.hour < 12 { "am" } else { "pm" }.to_owned()),
        ];
        match tokens.iter().find(|(token, _)| rest.starts_with(token)) {
            Some((token, value)) => {
                out.push_str(value);
                rest = &rest[token.len()..];
            }
            None => {
                let next = rest.chars().next().unwrap_or_default();
                out.push(next);
                rest = &rest[next.len_utf8()..];
            }
        }
    }
    out
}

/// Desktop's preview of a date format: Oct 19, 2017 written in it, with the pattern.
pub fn example_date(format: DateFormat) -> String {
    format!(
        "{} ({})",
        write_pattern(&PREVIEW, format.pattern()),
        format.pattern()
    )
}

/// Desktop's preview of a time format: 14:30:45 written in it, with the pattern.
pub fn example_time(format: TimeFormat) -> String {
    format!(
        "{} ({})",
        write_pattern(&PREVIEW, format.pattern()),
        format.pattern()
    )
}

/// The moment Desktop's format previews show.
const PREVIEW: Timestamp = Timestamp {
    unix: 0,
    year: 2017,
    month: 10,
    day: 19,
    hour: 14,
    minute: 30,
    second: 45,
};

/// A commit date for display: absolute in the given style, or relative, falling back to
/// the raw text when Git's output is unexpected.
pub fn display(text: &str, absolute_style: Option<DateStyle>) -> String {
    match parse(text) {
        Some(time) => match absolute_style {
            Some(style) => absolute(&time, style),
            None => relative(time.unix, now()),
        },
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
        assert_eq!(
            absolute(&time, (DateFormat::default(), TimeFormat::default())),
            "Feb 29, 2024 23:30"
        );
        assert_eq!(
            absolute(
                &time,
                (DateFormat::LongMonthDayYear, TimeFormat::TwelveDotSeconds)
            ),
            "February 29th, 2024 11.30.05 pm"
        );
        assert_eq!(
            absolute(
                &time,
                (DateFormat::DotShortYearMonthDay, TimeFormat::ColonSeconds)
            ),
            "24.02.29 23:30:05"
        );
    }

    #[test]
    fn months_come_from_unix_times() {
        for (date, text) in [
            ("1970-01-01T00:00:00Z", "January 1970"),
            ("2019-06-30T23:59:59Z", "June 2019"),
            ("2024-02-29T12:00:00Z", "February 2024"),
            ("2024-03-01T00:00:00Z", "March 2024"),
            ("1969-12-31T23:59:59Z", "December 1969"),
        ] {
            assert_eq!(month(parse(date).unwrap().unix), text);
        }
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
