use js_sys::Date;
use std::{fmt, str::FromStr};

/// A date without time information (Year, Month, Day).
/// Months are 0-based (0 = January, 11 = December).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlainDate {
    year: i32,
    month: u32,
    day: u32,
}

impl PlainDate {
    /// Create a new PlainDate.
    pub fn new(year: i32, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    /// Create from a timestamp (milliseconds).
    /// Uses local time extraction.
    pub fn from_timestamp(ts: f64) -> Self {
        let d = Date::new(&ts.into());
        Self {
            year: d.get_full_year() as i32,
            month: d.get_month(),
            day: d.get_date(),
        }
    }

    /// Return a new [`js_sys::Date`] with a time value of 00:00:00.
    pub fn to_date(&self) -> Date {
        Date::new_with_year_month_day(self.year as u32, self.month as i32, self.day as i32)
    }

    /// Convert to a timestamp (milliseconds).
    /// Returns the timestamp for 12:00:00 (Noon) local time on this date.
    pub fn to_timestamp(&self) -> f64 {
        let d = self.to_date();
        d.set_hours(12);
        d.get_time()
    }

    /// Convert to a timestamp (milliseconds).
    /// Returns the timestamp for 00:00:00 local time on this date.
    pub fn to_timestamp_start(&self) -> f64 {
        self.to_date().get_time()
    }

    /// Convert to a timestamp (milliseconds).
    /// Returns the timestamp for 23:59:59 local time on this date.
    pub fn to_timestamp_end(&self) -> f64 {
        let d = self.to_date();
        d.set_hours(23);
        d.set_minutes(59);
        d.set_seconds(59);
        d.get_time()
    }

    /// Get today's date.
    pub fn today() -> Self {
        let now_ts = Date::now();
        Self::from_timestamp(now_ts)
    }

    /// Add a number of days to this date.
    pub fn add_days(&self, days: i32) -> Self {
        // Use noon timestamp for safe arithmetic
        let ts = self.to_timestamp();
        let one_day_ms = 24.0 * 60.0 * 60.0 * 1000.0;
        let new_ts = ts + (days as f64 * one_day_ms);
        Self::from_timestamp(new_ts)
    }

    /// Get the year.
    pub fn year(&self) -> i32 {
        self.year
    }

    /// Get the month (0-11).
    pub fn month(&self) -> u32 {
        self.month
    }

    /// Get the day of the month (1-31).
    pub fn day(&self) -> u32 {
        self.day
    }

    /// Number of days in the given month (0 = January) of the given year, leap years included.
    fn days_in_month(year: i32, month: u32) -> u32 {
        match month {
            0 | 2 | 4 | 6 | 7 | 9 | 11 => 31,
            3 | 5 | 8 | 10 => 30,
            1 => {
                if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        }
    }

    /// Get the day of the week (0 = Sunday, 6 = Saturday).
    pub fn week_day(&self) -> u32 {
        let d = Date::new(&self.to_timestamp().into());
        d.get_day()
    }

    /// Get the ISO 8601 week number (1-53): the week belongs to the year that holds its Thursday.
    pub fn iso_week(&self) -> u32 {
        // Whole days from a fixed origin, so neither a time of day nor a daylight saving change
        // can put a fraction into the count and round it into the next week.
        let days = days_from_civil(self.year, self.month + 1, self.day);
        // 1970-01-01 was a Thursday; counted from Monday as 0.
        let weekday = (days + 3).rem_euclid(7);
        let thursday = days - weekday + 3;
        let mut year = self.year;
        if thursday < days_from_civil(year, 1, 1) {
            year -= 1;
        } else if thursday >= days_from_civil(year + 1, 1, 1) {
            year += 1;
        }
        ((thursday - days_from_civil(year, 1, 1)) / 7 + 1) as u32
    }

    /// Format the date using the given format string.
    /// Supported tokens (submenu of PHP DateTime::format):
    /// - Y: 4-digit year (e.g. 2023)
    /// - y: 2-digit year (e.g. 23)
    /// - m: Month with leading zeros (01-12)
    /// - n: Month without leading zeros (1-12)
    /// - d: Day with leading zeros (01-31)
    /// - j: Day without leading zeros (1-31)
    /// Reference: https://www.php.net/manual/en/datetime.format.php
    pub fn format(&self, fmt: &str) -> String {
        let mut res = fmt.to_string();
        // Order matters to prevent partial replacements of longer tokens
        // Year
        res = res.replace("Y", &format!("{:04}", self.year)); // PHP: 4 digit
        res = res.replace("y", &format!("{:02}", self.year % 100)); // PHP: 2 digit

        // Month
        res = res.replace("m", &format!("{:02}", self.month + 1)); // PHP: 01-12
        res = res.replace("n", &format!("{}", self.month + 1)); // PHP: 1-12

        // Day
        res = res.replace("d", &format!("{:02}", self.day)); // PHP: 01-31
        res = res.replace("j", &format!("{}", self.day)); // PHP: 1-31

        res
    }

    fn get_current_year() -> i32 {
        #[cfg(target_arch = "wasm32")]
        {
            let d = Date::new(&Date::now().into());
            d.get_full_year() as i32
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            2025
        }
    }

    /// Parse a date string using the given format string.
    /// Supported tokens (submenu of PHP DateTime::format):
    /// - Y: 4-digit year
    /// - y: 2-digit year (pivots at 2000)
    /// - m: Month with leading zeros
    /// - n: Month without leading zeros
    /// - d: Day with leading zeros
    /// - j: Day without leading zeros
    /// Reference: https://www.php.net/manual/en/datetime.format.php
    pub fn from_format(mut input: &str, fmt: &str) -> Result<Self, String> {
        // Implementation:
        let mut year: Option<i32> = None;
        let mut month: Option<u32> = None;
        let mut day: Option<u32> = None;

        /// Parses the first `len` bytes of the input, which are no number when they end inside a
        /// multi-byte character.
        fn parse_num<NUM: FromStr>(input: &str, len: usize, err: &str) -> Result<NUM, String> {
            input
                .get(..len)
                .and_then(|num| num.parse().ok())
                .ok_or_else(|| err.to_string())
        }

        fn find_num_length(input: &str) -> usize {
            let mut chars = input.chars();
            if let Some(c1) = chars.next() {
                if c1.is_ascii_digit() {
                    if ('1'..='3').contains(&c1) {
                        if let Some(c2) = chars.next() {
                            if c2.is_ascii_digit() {
                                return 2;
                            }
                        }
                    }
                    return 1;
                }
            }
            0
        }

        for f_char in fmt.chars() {
            let took = match f_char {
                'Y' => {
                    // PHP Y: 4 digit year
                    if input.len() < 4 {
                        return Err("Input ends before Year".into());
                    }
                    year = Some(parse_num(input, 4, "Invalid year")?);
                    4
                }
                'y' => {
                    // PHP y: 2 digit year
                    if input.len() < 2 {
                        return Err("Input ends before Year".into());
                    }
                    let y: i32 = parse_num(input, 2, "Invalid year")?;
                    year = Some(y + 2000);
                    2
                }
                'm' => {
                    // PHP m: Month with leading zeros (01-12)
                    if input.len() < 2 {
                        return Err("Input ends before Month".into());
                    }
                    month = Some(parse_num(input, 2, "Invalid month")?);
                    2
                }
                'd' => {
                    // PHP d: Day with leading zeros (01-31)
                    if input.len() < 2 {
                        return Err("Input ends before Day".into());
                    }
                    day = Some(parse_num(input, 2, "Invalid day")?);
                    2
                }
                'n' => {
                    // PHP n: Month without leading zeros (1-12)
                    let took = find_num_length(input);
                    if took == 0 {
                        return Err("Expected digit for Month".into());
                    }
                    month = Some(parse_num(input, took, "Invalid month")?);
                    took
                }
                'j' => {
                    // PHP j: Day without leading zeros (1-31)
                    let took = find_num_length(input);
                    if took == 0 {
                        return Err("Expected digit for Day".into());
                    }
                    day = Some(parse_num(input, took, "Invalid day")?);
                    took
                }
                _ => {
                    // Literal match
                    if let Some(c) = input.chars().next() {
                        if f_char != c {
                            return Err(format!("Expected '{}', found '{}'", f_char, c));
                        }
                    } else {
                        return Err("Input ends too soon.".to_string());
                    }
                    f_char.len_utf8()
                }
            };
            input = &input[took..];
        }

        if !input.is_empty() {
            return Err("Input longer than format".into());
        }

        if year.is_none() {
            year = Some(Self::get_current_year());
        }

        match (year, month, day) {
            (Some(y), Some(m), Some(d)) => {
                if m < 1 || m > 12 || d < 1 || d > Self::days_in_month(y, m - 1) {
                    Err("Invalid date values".into())
                } else {
                    Ok(PlainDate::new(y, m - 1, d))
                }
            }
            _ => Err("Missing year, month, or day".into()),
        }
    }
}

impl fmt::Display for PlainDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Format as Y-m-d (ISO 8601)
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month + 1, self.day)
    }
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar, `month` counted from 1.
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plain_date_new_and_getters() {
        let d = PlainDate::new(2023, 0, 15);
        assert_eq!(d.year(), 2023);
        assert_eq!(d.month(), 0);
        assert_eq!(d.day(), 15);
    }

    #[test]
    fn iso_week_counts_whole_days() {
        // (year, month from 0, day, week)
        for (year, month, day, week) in [
            (2026, 9, 4, 40),
            (2026, 11, 31, 53),
            (2027, 0, 3, 53),
            (2027, 0, 4, 1),
            (2027, 0, 7, 1),
            (2027, 0, 10, 1),
            (2027, 0, 11, 2),
            (2024, 11, 30, 1),
            (2023, 0, 1, 52),
            (2021, 0, 3, 53),
            (2020, 1, 29, 9),
            (1970, 0, 1, 1),
        ] {
            assert_eq!(
                PlainDate::new(year, month, day).iso_week(),
                week,
                "{year}-{}-{day}",
                month + 1
            );
        }
    }

    #[test]
    fn test_format_iso() {
        let d = PlainDate::new(2023, 11, 31); // Dec 31
        assert_eq!(d.format("Y-m-d"), "2023-12-31");
    }

    #[test]
    fn test_format_custom() {
        let d = PlainDate::new(2023, 0, 5); // Jan 5
        assert_eq!(d.format("d.m.Y"), "05.01.2023");
        assert_eq!(d.format("n/j/Y"), "1/5/2023");
    }

    #[test]
    fn test_from_format_iso() {
        let d = PlainDate::from_format("2023-12-31", "Y-m-d").unwrap();
        assert_eq!(d.year(), 2023);
        assert_eq!(d.month(), 11);
        assert_eq!(d.day(), 31);
    }

    #[test]
    fn test_from_format_custom() {
        let d = PlainDate::from_format("05.01.2023", "d.m.Y").unwrap();
        assert_eq!(d.year(), 2023);
        assert_eq!(d.month(), 0);
        assert_eq!(d.day(), 5);

        let d2 = PlainDate::from_format("1/5/2023", "n/j/Y").unwrap();
        assert_eq!(d2.year(), 2023);
        assert_eq!(d2.month(), 0);
        assert_eq!(d2.day(), 5);
    }

    #[test]
    fn test_from_format_with_variable_length() {
        // Test n/j logic with single/double digits
        let d = PlainDate::from_format("12/12/2023", "n/j/Y").unwrap();
        assert_eq!(d.month(), 11);
        assert_eq!(d.day(), 12);

        // Single digits
        let d2 = PlainDate::from_format("1/2/2023", "n/j/Y").unwrap();
        assert_eq!(d2.month(), 0);
        assert_eq!(d2.day(), 2);
    }

    #[test]
    fn test_invalid_dates() {
        assert!(PlainDate::from_format("2023-13-01", "Y-m-d").is_err());
        assert!(PlainDate::from_format("2023-00-01", "Y-m-d").is_err());
        assert!(PlainDate::from_format("2023-01-32", "Y-m-d").is_err());
        assert!(PlainDate::from_format("garbage", "Y-m-d").is_err());
    }

    #[test]
    fn test_from_format_multi_byte_characters() {
        // a multi-byte character at every place a number is read from
        for input in [
            "ß",
            "€",
            "1ß",
            "202ß-01-01",
            "2023-1ß-01",
            "2023-01-1ß",
            "2023-01-01ß",
        ] {
            for fmt in ["Y-m-d", "d.m.Y", "y-n-j", "n/j/Y", "m-d", "j.n."] {
                assert!(
                    PlainDate::from_format(input, fmt).is_err(),
                    "{input} as {fmt}"
                );
            }
        }

        let d = PlainDate::from_format("2023年12月31日", "Y年m月d日").unwrap();
        assert_eq!((d.year(), d.month(), d.day()), (2023, 11, 31));
        assert!(PlainDate::from_format("2023年12月31", "Y年m月d日").is_err());
        assert!(PlainDate::from_format("2023月12月31日", "Y年m月d日").is_err());
    }

    #[test]
    fn test_days_beyond_month_end() {
        assert!(PlainDate::from_format("2023-02-31", "Y-m-d").is_err());
        assert!(PlainDate::from_format("2023-02-29", "Y-m-d").is_err());
        assert!(PlainDate::from_format("2023-04-31", "Y-m-d").is_err());
        assert!(PlainDate::from_format("2023-11-31", "Y-m-d").is_err());

        // leap year rules: divisible by four, except centuries off the 400 grid
        assert!(PlainDate::from_format("2024-02-29", "Y-m-d").is_ok());
        assert!(PlainDate::from_format("2000-02-29", "Y-m-d").is_ok());
        assert!(PlainDate::from_format("1900-02-29", "Y-m-d").is_err());

        assert!(PlainDate::from_format("2023-01-31", "Y-m-d").is_ok());
        assert!(PlainDate::from_format("2023-04-30", "Y-m-d").is_ok());
    }
    #[test]
    fn test_php_shortcuts() {
        // n = month 1-12 (no leading zero required), j = day 1-31 (no leading zero)
        let d = PlainDate::from_format("1/2/2023", "n/j/Y").unwrap();
        assert_eq!(d.month(), 0);
        assert_eq!(d.day(), 2);

        let d2 = PlainDate::from_format("10/12/2023", "n/j/Y").unwrap();
        assert_eq!(d2.month(), 9);
        assert_eq!(d2.day(), 12);

        // y = 2 digit year
        let d3 = PlainDate::from_format("1/2/23", "n/j/y").unwrap();
        assert_eq!(d3.year(), 2023);

        // m = month 01-12 (leading zero), d = day 01-31 (leading zero)
        // strict m/d usage when available
        let d4 = PlainDate::from_format("01/02/2023", "m/d/Y").unwrap();
        assert_eq!(d4.month(), 0);
        assert_eq!(d4.day(), 2);

        assert!(PlainDate::from_format("01/02/zzzz", "m/d/Y").is_err());
        assert!(PlainDate::from_format("01/yy/2023", "m/d/Y").is_err());
        assert!(PlainDate::from_format("xx/02/zzzz", "m/d/Y").is_err());
        assert!(PlainDate::from_format("01/yy/zzzz", "m/d/Y").is_err());
        assert!(PlainDate::from_format("xx/02/zzzz", "m/d/Y").is_err());
        assert!(PlainDate::from_format("xx/yy/2023", "m/d/Y").is_err());
        assert!(PlainDate::from_format("xx/yy/zzzz", "m/d/Y").is_err());

        assert!(PlainDate::from_format("xx01/02/2023", "mm/d/Y").is_err());
        assert!(PlainDate::from_format("1022023", "nmY").is_err())
    }

    #[test]
    fn test_format_php_shortcuts() {
        let d = PlainDate::new(2023, 0, 5); // Jan 5
        assert_eq!(d.format("Y-m-d"), "2023-01-05");
        assert_eq!(d.format("y-n-j"), "23-1-5");

        let d2 = PlainDate::new(2023, 11, 23); // Dec 23
        assert_eq!(d2.format("y-n-j"), "23-12-23");
        assert_eq!(d2.format("Y-m-d"), "2023-12-23");
    }
    #[test]
    fn test_from_format_missing_year() {
        let current_year = PlainDate::get_current_year();
        let d = PlainDate::from_format("08-22", "m-d").unwrap();
        assert_eq!(d.year(), current_year);
        assert_eq!(d.month(), 7); // 0-based
        assert_eq!(d.day(), 22);
    }
}
