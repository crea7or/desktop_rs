//! Desktop's Formatting preferences (`app/src/models/formatting-preferences.ts`): the date,
//! time and number formats chosen in Appearance.

use serde::{Deserialize, Serialize};

/// Desktop's date patterns, in its order, as date-fns writes them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateFormat {
    #[default]
    MonthDayYear,
    LongMonthDayYear,
    SlashMonthDayYear,
    SlashDayMonthYear,
    DashDayMonthYear,
    DotDayMonthYear,
    SlashYearMonthDay,
    DashYearMonthDay,
    DotYearMonthDay,
    SlashMonthDayShortYear,
    SlashDayMonthShortYear,
    DashDayMonthShortYear,
    DotDayMonthShortYear,
    SlashShortYearMonthDay,
    DashShortYearMonthDay,
    DotShortYearMonthDay,
}

impl DateFormat {
    pub const ALL: [Self; 16] = [
        Self::MonthDayYear,
        Self::LongMonthDayYear,
        Self::SlashMonthDayYear,
        Self::SlashDayMonthYear,
        Self::DashDayMonthYear,
        Self::DotDayMonthYear,
        Self::SlashYearMonthDay,
        Self::DashYearMonthDay,
        Self::DotYearMonthDay,
        Self::SlashMonthDayShortYear,
        Self::SlashDayMonthShortYear,
        Self::DashDayMonthShortYear,
        Self::DotDayMonthShortYear,
        Self::SlashShortYearMonthDay,
        Self::DashShortYearMonthDay,
        Self::DotShortYearMonthDay,
    ];

    pub fn pattern(self) -> &'static str {
        match self {
            Self::MonthDayYear => "MMM d, yyyy",
            Self::LongMonthDayYear => "MMMM do, yyyy",
            Self::SlashMonthDayYear => "MM/dd/yyyy",
            Self::SlashDayMonthYear => "dd/MM/yyyy",
            Self::DashDayMonthYear => "dd-MM-yyyy",
            Self::DotDayMonthYear => "dd.MM.yyyy",
            Self::SlashYearMonthDay => "yyyy/MM/dd",
            Self::DashYearMonthDay => "yyyy-MM-dd",
            Self::DotYearMonthDay => "yyyy.MM.dd",
            Self::SlashMonthDayShortYear => "MM/dd/yy",
            Self::SlashDayMonthShortYear => "dd/MM/yy",
            Self::DashDayMonthShortYear => "dd-MM-yy",
            Self::DotDayMonthShortYear => "dd.MM.yy",
            Self::SlashShortYearMonthDay => "yy/MM/dd",
            Self::DashShortYearMonthDay => "yy-MM-dd",
            Self::DotShortYearMonthDay => "yy.MM.dd",
        }
    }
}

/// Desktop's time patterns, in its order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeFormat {
    ColonSeconds,
    DotSeconds,
    /// Desktop picks a 12- or 24-hour default from the locale; the port keeps 24 hours.
    #[default]
    Colon,
    Dot,
    TwelveColonSeconds,
    TwelveDotSeconds,
    TwelveColon,
    TwelveDot,
}

impl TimeFormat {
    pub const ALL: [Self; 8] = [
        Self::ColonSeconds,
        Self::DotSeconds,
        Self::Colon,
        Self::Dot,
        Self::TwelveColonSeconds,
        Self::TwelveDotSeconds,
        Self::TwelveColon,
        Self::TwelveDot,
    ];

    pub fn pattern(self) -> &'static str {
        match self {
            Self::ColonSeconds => "HH:mm:ss",
            Self::DotSeconds => "HH.mm.ss",
            Self::Colon => "HH:mm",
            Self::Dot => "HH.mm",
            Self::TwelveColonSeconds => "h:mm:ss aaa",
            Self::TwelveDotSeconds => "h.mm.ss aaa",
            Self::TwelveColon => "h:mm aaa",
            Self::TwelveDot => "h.mm aaa",
        }
    }
}

/// Desktop's number formats: a thousands separator (or none) and a decimal separator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberFormat {
    #[default]
    Point,
    Comma,
    CommaGroupsPoint,
    PointGroupsComma,
    SpaceGroupsPoint,
    SpaceGroupsComma,
}

impl NumberFormat {
    pub const ALL: [Self; 6] = [
        Self::Point,
        Self::Comma,
        Self::CommaGroupsPoint,
        Self::PointGroupsComma,
        Self::SpaceGroupsPoint,
        Self::SpaceGroupsComma,
    ];

    fn separators(self) -> (&'static str, char) {
        match self {
            Self::Point => ("", '.'),
            Self::Comma => ("", ','),
            Self::CommaGroupsPoint => (",", '.'),
            Self::PointGroupsComma => (".", ','),
            Self::SpaceGroupsPoint => (" ", '.'),
            Self::SpaceGroupsComma => (" ", ','),
        }
    }

    /// Desktop's `formatNumber` for a count.
    pub fn count(self, value: u64) -> String {
        let (thousands, _) = self.separators();
        let digits = value.to_string();
        let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                grouped.push_str(thousands);
            }
            grouped.push(digit);
        }
        grouped
    }

    /// The example Desktop lists each format by: 1234567.89 written in it.
    pub fn example(self) -> String {
        let (_, decimal) = self.separators();
        format!("{}{decimal}89", self.count(1_234_567))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_desktops_separators() {
        assert_eq!(NumberFormat::Point.count(1_234_567), "1234567");
        assert_eq!(NumberFormat::CommaGroupsPoint.count(1_234_567), "1,234,567");
        assert_eq!(NumberFormat::SpaceGroupsComma.count(999), "999");
        assert_eq!(NumberFormat::PointGroupsComma.count(1000), "1.000");
        assert_eq!(NumberFormat::PointGroupsComma.example(), "1.234.567,89");
        assert_eq!(NumberFormat::Point.example(), "1234567.89");
    }
}
