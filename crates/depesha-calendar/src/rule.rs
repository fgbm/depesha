// A repeat rule (`RRULE`, RFC 5545 §3.3.10) as the dates it puts a meeting on. The time of day
// stays the meeting's own: the parts that would change it are not supported.

use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, Weekday};

// The periods (days, weeks, months or years) a walk goes through at most. A rule with `COUNT`
// is counted from its start: 10 000 days is 27 years of a daily meeting.
pub(crate) const GUARD: u32 = 10_000;

// Parts that change the time of day or pick from a set; a rule with one of them is not expanded.
const UNSUPPORTED: [&str; 6] = ["BYSETPOS", "BYWEEKNO", "BYYEARDAY", "BYHOUR", "BYMINUTE", "BYSECOND"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Until {
    // Ends in `Z`: UTC.
    Instant(NaiveDateTime),
    // Without `Z`: in the zone of the meeting's start.
    Wall(NaiveDateTime),
    Date(NaiveDate),
}

#[derive(Debug, Clone)]
pub(crate) struct Rule {
    freq: Freq,
    interval: u32,
    count: Option<u32>,
    pub(crate) until: Option<Until>,
    // An ordinal of 0 is every such weekday of the period.
    by_day: Vec<(i32, Weekday)>,
    by_month_day: Vec<i32>,
    by_month: Vec<u32>,
    week_start: Weekday,
}

// Whether a walk went through all the dates it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    Guard,
}

// The rule, or the name of the part that keeps it from being expanded.
pub(crate) fn parse(text: &str) -> Result<Rule, &'static str> {
    let mut freq = None;
    let mut rule = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
        by_month_day: Vec::new(),
        by_month: Vec::new(),
        week_start: Weekday::Mon,
    };
    for part in text.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=').ok_or("RRULE")?;
        let name = name.trim().to_ascii_uppercase();
        let value = value.trim();
        if let Some(part) = UNSUPPORTED.iter().find(|part| **part == name) {
            return Err(part);
        }
        match name.as_str() {
            "FREQ" => freq = Some(frequency(value)?),
            "INTERVAL" => rule.interval = value.parse().ok().filter(|n| *n > 0).ok_or("INTERVAL")?,
            "COUNT" => rule.count = Some(value.parse().ok().filter(|n| *n > 0).ok_or("COUNT")?),
            "UNTIL" => rule.until = Some(until(value).ok_or("UNTIL")?),
            "BYDAY" => rule.by_day = list(value, by_day).ok_or("BYDAY")?,
            "BYMONTHDAY" => {
                rule.by_month_day = list(value, |v| v.parse().ok().filter(|d: &i32| (1..=31).contains(&d.abs())))
                    .ok_or("BYMONTHDAY")?;
            }
            "BYMONTH" => {
                rule.by_month = list(value, |v| v.parse().ok().filter(|m| (1..=12).contains(m))).ok_or("BYMONTH")?;
            }
            "WKST" => rule.week_start = weekday(value).ok_or("WKST")?,
            // `X-` names and the parts of later standards say nothing the dates depend on.
            _ => {}
        }
    }
    rule.freq = freq.ok_or("FREQ")?;
    Ok(rule)
}

fn frequency(value: &str) -> Result<Freq, &'static str> {
    match value.to_ascii_uppercase().as_str() {
        "DAILY" => Ok(Freq::Daily),
        "WEEKLY" => Ok(Freq::Weekly),
        "MONTHLY" => Ok(Freq::Monthly),
        "YEARLY" => Ok(Freq::Yearly),
        "HOURLY" => Err("FREQ=HOURLY"),
        "MINUTELY" => Err("FREQ=MINUTELY"),
        "SECONDLY" => Err("FREQ=SECONDLY"),
        _ => Err("FREQ"),
    }
}

fn list<T>(value: &str, one: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    value.split(',').map(|v| one(v.trim())).collect()
}

// `TU`, `2TU` and `-1FR`.
fn by_day(value: &str) -> Option<(i32, Weekday)> {
    let at = value.len().checked_sub(2)?;
    let day = weekday(value.get(at..)?)?;
    let ordinal = match value.get(..at)? {
        "" => 0,
        n => n.parse::<i32>().ok().filter(|n| *n != 0 && n.abs() <= 53)?,
    };
    Some((ordinal, day))
}

fn weekday(value: &str) -> Option<Weekday> {
    Some(match value.to_ascii_uppercase().as_str() {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

// `20261105`, `20261105T090000` and `20261105T060000Z`.
fn until(value: &str) -> Option<Until> {
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        return date_time(utc).map(Until::Instant);
    }
    if value.len() == 8 {
        return date(value).map(Until::Date);
    }
    date_time(value).map(Until::Wall)
}

fn number(value: &str, from: usize, to: usize) -> Option<u32> {
    let digits = value.get(from..to)?;
    digits
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| digits.parse().ok())?
}

fn date(value: &str) -> Option<NaiveDate> {
    let year = i32::try_from(number(value, 0, 4)?).ok()?;
    NaiveDate::from_ymd_opt(year, number(value, 4, 6)?, number(value, 6, 8)?)
}

fn date_time(value: &str) -> Option<NaiveDateTime> {
    if value.len() != 15 || value.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    date(value)?.and_hms_opt(number(value, 9, 11)?, number(value, 11, 13)?, number(value, 13, 15)?)
}

impl Rule {
    // The dates after `first`, the start of the meeting, that the rule puts it on, from `skip`
    // to `last` and in order. `first` is the first occurrence: it is counted, but is not among
    // them. `past` tells a date beyond `UNTIL`.
    pub(crate) fn dates(
        &self,
        first: NaiveDate,
        skip: NaiveDate,
        last: NaiveDate,
        past: impl Fn(NaiveDate) -> bool,
    ) -> (Vec<NaiveDate>, End) {
        let mut dates = Vec::new();
        let mut counted = 1;
        let full = |counted: u32| self.count.is_some_and(|count| counted >= count);
        // Without `COUNT` nothing before the window has to be counted: the walk starts there.
        let mut period = if self.count.is_none() {
            self.period_of(first, skip)
        } else {
            0
        };
        for _ in 0..GUARD {
            let Some(start) = self.period_start(first, period).filter(|start| *start <= last) else {
                return (dates, End::Done);
            };
            for date in self.candidates(first, start) {
                if date <= first {
                    continue;
                }
                if date > last || past(date) || full(counted) {
                    return (dates, End::Done);
                }
                counted += 1;
                if date >= skip {
                    dates.push(date);
                }
            }
            period = period.saturating_add(1);
        }
        (dates, End::Guard)
    }

    // The period `date` falls in, counted from the one of `first` in steps of `INTERVAL`.
    fn period_of(&self, first: NaiveDate, date: NaiveDate) -> u32 {
        let periods = match self.freq {
            Freq::Daily => (date - first).num_days(),
            Freq::Weekly => (date - week_start(first, self.week_start)).num_days() / 7,
            Freq::Monthly => months(date) - months(first),
            Freq::Yearly => i64::from(date.year()) - i64::from(first.year()),
        };
        u32::try_from(periods.max(0) / i64::from(self.interval)).unwrap_or(u32::MAX)
    }

    // The first day of the `period`th period: a day, a week from `WKST`, a month or a year.
    fn period_start(&self, first: NaiveDate, period: u32) -> Option<NaiveDate> {
        let steps = u64::from(period) * u64::from(self.interval);
        match self.freq {
            Freq::Daily => first.checked_add_days(Days::new(steps)),
            Freq::Weekly => week_start(first, self.week_start).checked_add_days(Days::new(steps.checked_mul(7)?)),
            Freq::Monthly => first
                .with_day(1)?
                .checked_add_months(Months::new(u32::try_from(steps).ok()?)),
            Freq::Yearly => NaiveDate::from_ymd_opt(first.year().checked_add(i32::try_from(steps).ok()?)?, 1, 1),
        }
    }

    // The dates of the period that starts on `start`, in order.
    fn candidates(&self, first: NaiveDate, start: NaiveDate) -> Vec<NaiveDate> {
        let mut dates = match self.freq {
            Freq::Daily => vec![start],
            Freq::Weekly => {
                let days: Vec<Weekday> = if self.by_day.is_empty() {
                    vec![first.weekday()]
                } else {
                    self.by_day.iter().map(|(_, day)| *day).collect()
                };
                days.iter()
                    .filter_map(|day| start.checked_add_days(Days::new(u64::from(since(*day, self.week_start)))))
                    .collect()
            }
            Freq::Monthly => self.in_month(first, start.year(), start.month()),
            Freq::Yearly => self.in_year(first, start.year()),
        };
        // For a day and a week the `BY` parts only leave dates out; the others place them.
        if matches!(self.freq, Freq::Daily | Freq::Weekly) {
            dates.retain(|date| self.on_day(*date));
        }
        dates.retain(|date| self.by_month.is_empty() || self.by_month.contains(&date.month()));
        dates.sort_unstable();
        dates.dedup();
        dates
    }

    fn on_day(&self, date: NaiveDate) -> bool {
        let days = days_in_month(date.year(), date.month()).unwrap_or(31);
        let day = i32::try_from(date.day()).unwrap_or(0);
        (self.by_day.is_empty() || self.by_day.iter().any(|(_, d)| *d == date.weekday()))
            && (self.by_month_day.is_empty()
                || self
                    .by_month_day
                    .iter()
                    .any(|d| *d == day || *d == day - i32::try_from(days).unwrap_or(31) - 1))
    }

    fn in_month(&self, first: NaiveDate, year: i32, month: u32) -> Vec<NaiveDate> {
        let Some(days) = days_in_month(year, month) else {
            return Vec::new();
        };
        let month_days: Option<Vec<NaiveDate>> = (!self.by_month_day.is_empty()).then(|| {
            self.by_month_day
                .iter()
                .filter_map(|d| {
                    let day = if *d > 0 { *d } else { i32::try_from(days).ok()? + 1 + *d };
                    NaiveDate::from_ymd_opt(year, month, u32::try_from(day).ok()?)
                })
                .collect()
        });
        let weekdays = (!self.by_day.is_empty()).then(|| {
            let from = NaiveDate::from_ymd_opt(year, month, 1);
            let to = NaiveDate::from_ymd_opt(year, month, days);
            from.zip(to)
                .map(|(from, to)| weekdays_in(from, to, &self.by_day))
                .unwrap_or_default()
        });
        match (month_days, weekdays) {
            (Some(month_days), Some(weekdays)) => month_days.into_iter().filter(|d| weekdays.contains(d)).collect(),
            (Some(dates), None) | (None, Some(dates)) => dates,
            (None, None) => NaiveDate::from_ymd_opt(year, month, first.day()).into_iter().collect(),
        }
    }

    fn in_year(&self, first: NaiveDate, year: i32) -> Vec<NaiveDate> {
        // With no month named, an ordinal counts within the year: the 20th Monday of it.
        if self.by_month.is_empty() && self.by_month_day.is_empty() && !self.by_day.is_empty() {
            let from = NaiveDate::from_ymd_opt(year, 1, 1);
            let to = NaiveDate::from_ymd_opt(year, 12, 31);
            return from
                .zip(to)
                .map(|(from, to)| weekdays_in(from, to, &self.by_day))
                .unwrap_or_default();
        }
        let months: Vec<u32> = if !self.by_month.is_empty() {
            self.by_month.clone()
        } else if self.by_month_day.is_empty() && self.by_day.is_empty() {
            vec![first.month()]
        } else {
            (1..=12).collect()
        };
        months
            .into_iter()
            .flat_map(|month| self.in_month(first, year, month))
            .collect()
    }
}

// The days between `from` and `to`, both included, that `by_day` names.
fn weekdays_in(from: NaiveDate, to: NaiveDate, by_day: &[(i32, Weekday)]) -> Vec<NaiveDate> {
    let mut dates = Vec::new();
    for (ordinal, day) in by_day {
        let Some(first) = from.checked_add_days(Days::new(u64::from(since(*day, from.weekday())))) else {
            continue;
        };
        let Some(last) = to.checked_sub_days(Days::new(u64::from(since(to.weekday(), *day)))) else {
            continue;
        };
        let weeks = |n: i32| Days::new(7 * u64::from(n.unsigned_abs() - 1));
        match *ordinal {
            0 => dates.extend(first.iter_weeks().take_while(|date| *date <= to)),
            n if n > 0 => dates.extend(first.checked_add_days(weeks(n)).filter(|date| *date <= to)),
            n => dates.extend(last.checked_sub_days(weeks(n)).filter(|date| *date >= from)),
        }
    }
    dates
}

// Days from `start` on to the next `day`: 0 when they are the same weekday.
fn since(day: Weekday, start: Weekday) -> u32 {
    (day.num_days_from_monday() + 7 - start.num_days_from_monday()) % 7
}

fn week_start(date: NaiveDate, week_start: Weekday) -> NaiveDate {
    date.checked_sub_days(Days::new(u64::from(since(date.weekday(), week_start))))
        .unwrap_or(date)
}

fn months(date: NaiveDate) -> i64 {
    i64::from(date.year()) * 12 + i64::from(date.month0())
}

fn days_in_month(year: i32, month: u32) -> Option<u32> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    Some(first.checked_add_months(Months::new(1))?.pred_opt()?.day())
}
