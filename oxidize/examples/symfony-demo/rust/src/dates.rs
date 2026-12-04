//! The few date formats the ported endpoints print. Doctrine stores
//! `datetime_immutable` columns as `Y-m-d H:i:s` in UTC (the PHP default
//! timezone of the official images), so plain civil-date arithmetic is enough;
//! no date crate is needed.

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A `Y-m-d H:i:s` timestamp, split into its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl DateTime {
    /// Parses `Y-m-d H:i:s` (the format Doctrine writes for SQLite and MySQL).
    pub fn parse(s: &str) -> Option<Self> {
        let (date, time) = s.trim().split_once(' ')?;
        let mut d = date.split('-');
        let mut t = time.split(':');
        let dt = DateTime {
            year: d.next()?.parse().ok()?,
            month: d.next()?.parse().ok()?,
            day: d.next()?.parse().ok()?,
            hour: t.next()?.parse().ok()?,
            minute: t.next()?.parse().ok()?,
            second: t.next()?.get(..2)?.parse().ok()?,
        };
        let valid = (1..=12).contains(&dt.month)
            && (1..=31).contains(&dt.day)
            && dt.hour < 24
            && dt.minute < 60
            && dt.second < 60;
        valid.then_some(dt)
    }

    /// The current UTC time.
    pub fn now_utc() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self::from_unix(secs)
    }

    pub fn from_unix(secs: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        DateTime {
            year,
            month,
            day,
            hour: (rem / 3600) as u32,
            minute: (rem % 3600 / 60) as u32,
            second: (rem % 60) as u32,
        }
    }

    /// PHP `Y-m-d H:i:s`.
    pub fn sql(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// PHP `date('r')` in GMT (RFC 2822): `Mon, 13 Feb 2023 10:14:11 +0000`.
    pub fn rfc2822(&self) -> String {
        format!(
            "{}, {:02} {} {:04} {:02}:{:02}:{:02} +0000",
            DAYS[self.weekday()],
            self.day,
            MONTHS[self.month as usize - 1],
            self.year,
            self.hour,
            self.minute,
            self.second
        )
    }

    /// PHP `M d, Y`: `Feb 13, 2023`.
    pub fn short(&self) -> String {
        format!(
            "{} {:02}, {:04}",
            MONTHS[self.month as usize - 1],
            self.day,
            self.year
        )
    }

    /// 0 = Monday.
    fn weekday(&self) -> usize {
        // 1970-01-01 was a Thursday (3).
        (days_from_civil(self.year, self.month, self.day) + 3).rem_euclid(7) as usize
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_php() {
        // php -r 'echo (new DateTime("2023-02-13 10:14:11", new DateTimeZone("UTC")))->format("r");'
        let d = DateTime::parse("2023-02-13 10:14:11").unwrap();
        assert_eq!(d.rfc2822(), "Mon, 13 Feb 2023 10:14:11 +0000");
        assert_eq!(d.short(), "Feb 13, 2023");
        assert_eq!(d.sql(), "2023-02-13 10:14:11");
        assert_eq!(
            DateTime::parse("2000-02-29 00:00:00").unwrap().rfc2822(),
            "Tue, 29 Feb 2000 00:00:00 +0000"
        );
    }

    #[test]
    fn unix_round_trip() {
        assert_eq!(DateTime::from_unix(0).sql(), "1970-01-01 00:00:00");
        assert_eq!(
            DateTime::from_unix(1_676_283_251).sql(),
            "2023-02-13 10:14:11"
        );
        for days in [-1000_i64, 0, 59, 60, 11_016, 20_000, 30_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(DateTime::parse("2023-02-13"), None);
        assert_eq!(DateTime::parse("2023-13-01 00:00:00"), None);
        assert_eq!(DateTime::parse("x"), None);
    }
}
