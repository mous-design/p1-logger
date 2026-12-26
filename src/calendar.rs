//! The calendar at the meter: which day a moment falls in, and when a day
//! starts. A day is a day there, wherever the programs or the dashboard run
//! (docs/adr/0003).

use chrono::{DateTime, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone};
use chrono_tz::Tz;
use serde::Deserialize;

/// Lives in the frontend because Vite only serves files from there. The
/// frontend formats times with the same file.
const METER_JSON: &str = include_str!("../frontend/src/meter.json");

#[derive(Deserialize)]
pub struct Calendar {
    #[serde(rename = "timeZone")]
    time_zone: Tz,
}

impl Calendar {
    /// Panics on an unknown time zone. The file is compiled in, so the tests
    /// already catch that.
    pub fn of_meter() -> Calendar {
        serde_json::from_str(METER_JSON).expect("meter.json holds a valid time zone")
    }

    pub fn today(&self) -> NaiveDate {
        chrono::Utc::now().with_timezone(&self.time_zone).date_naive()
    }

    pub fn date_of(&self, epoch: i64) -> NaiveDate {
        self.local_time(epoch).date()
    }

    /// A day lasts until the start of the next one: 23, 24 or 25 hours.
    pub fn day_start(&self, date: NaiveDate) -> i64 {
        self.epoch(date.and_time(NaiveTime::MIN))
    }

    pub fn local_time(&self, epoch: i64) -> NaiveDateTime {
        let time = DateTime::from_timestamp(epoch, 0).expect("epoch in representable range");
        time.with_timezone(&self.time_zone).naive_local()
    }

    /// A time that occurs twice in autumn is the first of the two. One that
    /// is skipped in spring moves on by the skipped hour.
    pub fn epoch(&self, local: NaiveDateTime) -> i64 {
        let time = match self.time_zone.from_local_datetime(&local) {
            LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => time,
            LocalResult::None => self
                .time_zone
                .from_local_datetime(&(local + TimeDelta::hours(1)))
                .earliest()
                .expect("the clock skips one hour at most"),
        };
        time.timestamp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(rfc3339: &str) -> i64 {
        DateTime::parse_from_rfc3339(rfc3339).unwrap().timestamp()
    }

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn a_day_runs_from_midnight_to_midnight_at_the_meter() {
        let calendar = Calendar::of_meter();
        for (day, start, next_start) in [
            ("2026-12-25", "2026-12-25T00:00:00+01:00", "2026-12-26T00:00:00+01:00"),
            ("2026-07-16", "2026-07-16T00:00:00+02:00", "2026-07-17T00:00:00+02:00"),
            // The clock changes: 23 and 25 hours.
            ("2026-03-29", "2026-03-29T00:00:00+01:00", "2026-03-30T00:00:00+02:00"),
            ("2026-10-25", "2026-10-25T00:00:00+02:00", "2026-10-26T00:00:00+01:00"),
        ] {
            assert_eq!(calendar.day_start(date(day)), at(start));
            assert_eq!(calendar.date_of(at(start)), date(day));
            assert_eq!(calendar.date_of(at(next_start) - 1), date(day));
            assert_eq!(calendar.date_of(at(next_start)), date(day).succ_opt().unwrap());
        }
    }
}
