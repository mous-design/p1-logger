use chrono::{DateTime, Datelike, Days, LocalResult, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone};
use chrono_tz::Tz;
use p1_logger::aggregate::METER_BUCKET_SECONDS;
use serde::{Deserialize, Serialize};

const SECONDS_PER_HOUR: i64 = 3_600;

/// Lives in the frontend because Vite only serves files from there. The
/// frontend formats times with the same file.
const METER_JSON: &str = include_str!("../../../frontend/src/meter.json");

/// The end of the year 9999. Keeps an anchor from the query string far away
/// from the dates chrono can't represent, where its arithmetic panics.
const MAX_ANCHOR: i64 = 253_402_300_799;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
    Year,
    FiveYear,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Minute,
    Day,
}

/// Bucket size for the cumulative meter registers (electricity, gas).
/// Separate from `Resolution`: the meter tables are stored per 5 minutes
/// only, and hourly is derived from those at query time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MeterResolution {
    FiveMinutes,
    Hour,
}

impl MeterResolution {
    pub fn seconds(self) -> i64 {
        match self {
            MeterResolution::FiveMinutes => METER_BUCKET_SECONDS,
            MeterResolution::Hour => SECONDS_PER_HOUR,
        }
    }
}

impl Period {
    pub fn parse(raw: &str) -> Option<Period> {
        match raw {
            "day" => Some(Period::Day),
            "week" => Some(Period::Week),
            "month" => Some(Period::Month),
            "year" => Some(Period::Year),
            "5year" => Some(Period::FiveYear),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Period::Day => "day",
            Period::Week => "week",
            Period::Month => "month",
            Period::Year => "year",
            Period::FiveYear => "5year",
        }
    }

    /// `day`/`week` need per-minute detail to be worth looking at; `month`
    /// and up would be thousands to tens of thousands of minute-points for
    /// a line chart, so they use the daily aggregate instead (see
    /// docs/adr/0005).
    pub fn resolution(self) -> Resolution {
        match self {
            Period::Day | Period::Week => Resolution::Minute,
            Period::Month | Period::Year | Period::FiveYear => Resolution::Day,
        }
    }

    /// 5-minute detail only for a single day (288 buckets); from a week up
    /// that would be thousands of points, so those stay hourly.
    pub fn meter_resolution(self) -> MeterResolution {
        match self {
            Period::Day => MeterResolution::FiveMinutes,
            Period::Week | Period::Month | Period::Year | Period::FiveYear => MeterResolution::Hour,
        }
    }
}

/// Where a period starts and ends, and where to go from there.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PeriodBounds {
    pub start: i64,
    /// Exclusive: the start of the period after this one.
    pub end: i64,
    /// An anchor in the period before this one.
    pub previous: i64,
    /// An anchor in the period after this one, never later than now. `None`
    /// if that period hasn't started yet.
    pub next: Option<i64>,
}

/// The calendar at the meter. A day is a day there, wherever the dashboard is
/// viewed (docs/adr/0003).
#[derive(Deserialize)]
pub struct Calendar {
    #[serde(rename = "timeZone")]
    time_zone: Tz,
}

impl Calendar {
    /// Panics on an unknown time zone, so call it at startup.
    pub fn of_meter() -> Calendar {
        serde_json::from_str(METER_JSON).expect("meter.json holds a valid time zone")
    }

    /// The bounds of the `period` that contains `anchor`. `None` if `anchor`,
    /// which comes straight from the query string, is not a usable date.
    ///
    /// `previous` and `next` keep the anchor's weekday and time for a day or
    /// week, so switching to a shorter period stays on a comparable day. For
    /// longer periods they go to the 1st, because not every month has a 31st.
    pub fn bounds(&self, period: Period, anchor: i64, now: i64) -> Option<PeriodBounds> {
        if !(0..=MAX_ANCHOR).contains(&anchor) {
            return None;
        }
        let local_anchor = DateTime::from_timestamp(anchor, 0)?.with_timezone(&self.time_zone).naive_local();
        let date = local_anchor.date();
        let year = date.year();
        let january_1st = |year| NaiveDate::from_ymd_opt(year, 1, 1);

        let (first_day, end_day, previous_day, next_day) = match period {
            Period::Day => {
                let one_day = Days::new(1);
                (date, date + one_day, date - one_day, date + one_day)
            }
            Period::Week => {
                let one_week = Days::new(7);
                let monday = date - Days::new(date.weekday().num_days_from_monday().into());
                (monday, monday + one_week, date - one_week, date + one_week)
            }
            Period::Month => {
                let one_month = Months::new(1);
                let first = date.with_day(1)?;
                (first, first + one_month, first - one_month, first + one_month)
            }
            Period::Year => {
                (january_1st(year)?, january_1st(year + 1)?, january_1st(year - 1)?, january_1st(year + 1)?)
            }
            Period::FiveYear => {
                (january_1st(year - 4)?, january_1st(year + 1)?, january_1st(year - 5)?, january_1st(year + 5)?)
            }
        };

        let midnight = |day: NaiveDate| self.epoch(day.and_time(NaiveTime::MIN));
        let at_anchor_time = |day: NaiveDate| self.epoch(day.and_time(local_anchor.time()));
        let end = midnight(end_day)?;
        Some(PeriodBounds {
            start: midnight(first_day)?,
            end,
            previous: at_anchor_time(previous_day)?,
            next: if end <= now { Some(at_anchor_time(next_day)?.min(now)) } else { None },
        })
    }

    /// A time that occurs twice in autumn is the first of the two. One that
    /// is skipped in spring moves on by the skipped hour.
    fn epoch(&self, local: NaiveDateTime) -> Option<i64> {
        let time = match self.time_zone.from_local_datetime(&local) {
            LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => time,
            LocalResult::None => self.time_zone.from_local_datetime(&(local + TimeDelta::hours(1))).earliest()?,
        };
        Some(time.timestamp())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIODS: [Period; 5] = [Period::Day, Period::Week, Period::Month, Period::Year, Period::FiveYear];

    /// Epoch of a time with its UTC offset written out, so the expected
    /// values don't depend on the time zone conversion under test.
    fn at(rfc3339: &str) -> i64 {
        DateTime::parse_from_rfc3339(rfc3339).unwrap().timestamp()
    }

    /// Christmas 2026, a Friday.
    fn now() -> i64 {
        at("2026-12-25T12:00:00+01:00")
    }

    fn bounds(period: Period, anchor: &str) -> PeriodBounds {
        Calendar::of_meter().bounds(period, at(anchor), now()).unwrap()
    }

    fn assert_covers(period: Period, anchor: &str, start: &str, end: &str) {
        let bounds = bounds(period, anchor);
        assert_eq!((bounds.start, bounds.end), (at(start), at(end)), "{} of {anchor}", period.as_str());
    }

    #[test]
    fn periods_start_and_end_at_midnight_at_the_meter() {
        let thursday = "2026-07-16T14:00:00+02:00";
        assert_covers(Period::Day, thursday, "2026-07-16T00:00:00+02:00", "2026-07-17T00:00:00+02:00");
        assert_covers(Period::Week, thursday, "2026-07-13T00:00:00+02:00", "2026-07-20T00:00:00+02:00");
        assert_covers(Period::Month, thursday, "2026-07-01T00:00:00+02:00", "2026-08-01T00:00:00+02:00");
        assert_covers(Period::Year, thursday, "2026-01-01T00:00:00+01:00", "2027-01-01T00:00:00+01:00");
        assert_covers(Period::FiveYear, thursday, "2022-01-01T00:00:00+01:00", "2027-01-01T00:00:00+01:00");
    }

    #[test]
    fn just_after_midnight_belongs_to_the_new_day_although_utc_is_still_on_the_old_one() {
        assert_covers(
            Period::Day,
            "2026-07-16T00:30:00+02:00",
            "2026-07-16T00:00:00+02:00",
            "2026-07-17T00:00:00+02:00",
        );
    }

    #[test]
    fn periods_with_the_march_clock_change_are_an_hour_shorter() {
        let sunday = "2026-03-29T12:00:00+02:00";
        assert_covers(Period::Day, sunday, "2026-03-29T00:00:00+01:00", "2026-03-30T00:00:00+02:00");
        assert_covers(Period::Week, sunday, "2026-03-23T00:00:00+01:00", "2026-03-30T00:00:00+02:00");
        assert_covers(Period::Month, sunday, "2026-03-01T00:00:00+01:00", "2026-04-01T00:00:00+02:00");
        let day = bounds(Period::Day, sunday);
        assert_eq!(day.end - day.start, 23 * SECONDS_PER_HOUR);
    }

    #[test]
    fn periods_with_the_october_clock_change_are_an_hour_longer() {
        let sunday = "2026-10-25T12:00:00+01:00";
        assert_covers(Period::Day, sunday, "2026-10-25T00:00:00+02:00", "2026-10-26T00:00:00+01:00");
        assert_covers(Period::Week, sunday, "2026-10-19T00:00:00+02:00", "2026-10-26T00:00:00+01:00");
        assert_covers(Period::Month, sunday, "2026-10-01T00:00:00+02:00", "2026-11-01T00:00:00+01:00");
        let day = bounds(Period::Day, sunday);
        assert_eq!(day.end - day.start, 25 * SECONDS_PER_HOUR);
    }

    /// The anchor times are the skipped and the doubled hour, and the last
    /// half hour of a day, which is where a shift could miss a day.
    #[test]
    fn going_back_joins_up_without_a_gap_or_overlap() {
        let calendar = Calendar::of_meter();
        for time in ["02:30", "23:30"] {
            for period in [Period::Day, Period::Week, Period::Month, Period::Year] {
                let mut current = bounds(period, &format!("2026-12-24T{time}:00+01:00"));
                while current.start > at("2024-01-01T00:00:00+01:00") {
                    let previous = calendar.bounds(period, current.previous, now()).unwrap();
                    assert_eq!(previous.end, current.start, "{} at {time}", period.as_str());
                    current = previous;
                }
            }
        }
    }

    #[test]
    fn going_forward_joins_up_until_the_current_period() {
        let calendar = Calendar::of_meter();
        for time in ["02:30", "23:30"] {
            for period in [Period::Day, Period::Week, Period::Month, Period::Year] {
                let mut current = bounds(period, &format!("2024-01-10T{time}:00+01:00"));
                while let Some(next) = current.next {
                    let next = calendar.bounds(period, next, now()).unwrap();
                    assert_eq!(next.start, current.end, "{} at {time}", period.as_str());
                    current = next;
                }
                assert!(current.start <= now() && now() < current.end, "{} at {time}", period.as_str());
            }
        }
    }

    #[test]
    fn a_shift_keeps_the_weekday_and_goes_to_the_1st_for_a_month_or_longer() {
        let tuesday = "2026-03-31T14:00:00+02:00";
        let shifts = |period| {
            let bounds = bounds(period, tuesday);
            (bounds.previous, bounds.next.unwrap())
        };
        assert_eq!(shifts(Period::Day), (at("2026-03-30T14:00:00+02:00"), at("2026-04-01T14:00:00+02:00")));
        assert_eq!(shifts(Period::Week), (at("2026-03-24T14:00:00+01:00"), at("2026-04-07T14:00:00+02:00")));
        assert_eq!(shifts(Period::Month), (at("2026-02-01T14:00:00+01:00"), at("2026-04-01T14:00:00+02:00")));
        assert_eq!(bounds(Period::Year, tuesday).previous, at("2025-01-01T14:00:00+01:00"));
    }

    #[test]
    fn next_is_never_in_the_future() {
        // The Saturday of last week: a week later is tomorrow.
        assert_eq!(bounds(Period::Week, "2026-12-19T12:00:00+01:00").next, Some(now()));
        // 2020-2024 goes to 2022-2026, not to 2025-2029.
        assert_eq!(bounds(Period::FiveYear, "2024-06-01T12:00:00+02:00").next, Some(now()));
    }

    #[test]
    fn there_is_no_next_from_the_current_period_or_a_later_one() {
        for period in PERIODS {
            assert_eq!(bounds(period, "2026-12-25T09:00:00+01:00").next, None);
            assert_eq!(bounds(period, "2040-01-01T09:00:00+01:00").next, None);
        }
    }

    #[test]
    fn a_new_period_starts_exactly_at_midnight() {
        let calendar = Calendar::of_meter();
        let (yesterday, midnight) = (at("2026-12-24T12:00:00+01:00"), at("2026-12-25T00:00:00+01:00"));
        assert_eq!(calendar.bounds(Period::Day, yesterday, midnight - 1).unwrap().next, None);
        assert_eq!(calendar.bounds(Period::Day, yesterday, midnight).unwrap().next, Some(midnight));
    }

    #[test]
    fn resolution_matches_the_established_day_month_split() {
        assert!(Period::Day.resolution() == Resolution::Minute);
        assert!(Period::Week.resolution() == Resolution::Minute);
        assert!(Period::Month.resolution() == Resolution::Day);
        assert!(Period::Year.resolution() == Resolution::Day);
        assert!(Period::FiveYear.resolution() == Resolution::Day);
    }

    #[test]
    fn an_unusable_anchor_is_rejected_instead_of_overflowing() {
        let calendar = Calendar::of_meter();
        for period in PERIODS {
            for anchor in [i64::MIN, -1, MAX_ANCHOR + 1, i64::MAX] {
                assert!(calendar.bounds(period, anchor, now()).is_none());
            }
            for anchor in [0, MAX_ANCHOR] {
                assert!(calendar.bounds(period, anchor, now()).is_some());
            }
        }
    }

    #[test]
    fn parse_rejects_unknown_period() {
        assert!(Period::parse("fortnight").is_none());
    }
}
