// The meetings of one CalDAV calendar object (RFC 4791): a meeting, its repeat and the
// occurrences of it that were moved or cancelled. A repeat is expanded in the meeting's own wall
// clock, and the offset of each occurrence comes from the file's own `VTIMEZONE`, so there is no
// time zone database here.

use std::collections::HashSet;

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeDelta, Timelike, Utc};
use depesha_core::calendar::{Entry, Meeting, Participation, Wall, entries};
use depesha_core::mailbox_tag;

use crate::rule::{self, End, Until};
use crate::{Event, Mine};

// A wall clock of an unknown offset may be anywhere from UTC-12 to UTC+14: seconds west and east.
const WEST: i64 = 12 * 3600;
const EAST: i64 = 14 * 3600;

/// The meetings of the calendar object `ics`, found at `href`, that overlap the window from `from`
/// to `to`; `me` are the addresses of the calendar's owner.
///
/// A time without a known offset (no `VTIMEZONE` for its zone, or no zone at all) is kept when it
/// may fall in the window anywhere on Earth: the interface places it by the zone's name or by the
/// reader's own clock.
pub fn events_in(
    ics: &str,
    account_id: &str,
    href: &str,
    me: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<Event> {
    let object = Object {
        account_id,
        href,
        me,
        from: from.timestamp(),
        to: to.timestamp(),
    };
    let all = entries(ics.as_bytes());
    let (moved, masters): (Vec<&Entry>, Vec<&Entry>) = all.iter().partition(|e| e.recurrence_id.is_some());
    let mut events = Vec::new();
    for master in &masters {
        let its: Vec<&Entry> = moved
            .iter()
            .copied()
            .filter(|one| one.meeting.uid == master.meeting.uid)
            .collect();
        object.expand(master, &its, &mut events);
    }
    for one in &moved {
        let master = masters.iter().find(|m| m.meeting.uid == one.meeting.uid);
        object.moved(one, master.copied(), &mut events);
    }
    events.sort_by(|a, b| {
        let at = |e: &Event| naive(&e.start).map(|t| seconds(t) - i64::from(e.start.offset.unwrap_or(0)));
        at(a).cmp(&at(b)).then_with(|| a.id.cmp(&b.id))
    });
    events
}

struct Object<'a> {
    account_id: &'a str,
    href: &'a str,
    me: &'a [String],
    from: i64,
    to: i64,
}

impl Object<'_> {
    // The occurrences of a meeting in the window, less those left out or moved.
    fn expand(&self, master: &Entry, moved: &[&Entry], events: &mut Vec<Event>) {
        let base = &master.meeting.start;
        let Some(first) = naive(base) else {
            return;
        };
        let length = length(master);
        let gone: HashSet<NaiveDateTime> = master
            .except
            .iter()
            .chain(moved.iter().filter_map(|one| one.recurrence_id.as_ref()))
            .filter_map(|wall| in_clock(wall, master))
            .collect();
        if master.rule.is_none() && master.added.is_empty() {
            if !gone.contains(&first) {
                self.push(master, self.href.to_owned(), first, length, master.sequence, events);
            }
            return;
        }
        let mut times = vec![first];
        if let Some(text) = master.rule.as_deref() {
            match rule::parse(text) {
                Ok(rule) => times.extend(
                    self.dates(master, &rule, first, length)
                        .into_iter()
                        .map(|date| date.and_time(first.time())),
                ),
                Err(part) => tracing::debug!(
                    account = %mailbox_tag(self.account_id),
                    "calendar: a repeat by {part} shows its first occurrence only"
                ),
            }
        }
        // `RDATE` adds to the rule's occurrences and is not counted by its `COUNT` and `UNTIL`.
        times.extend(master.added.iter().filter_map(|wall| in_clock(wall, master)));
        times.sort_unstable();
        times.dedup();
        for at in times {
            if !gone.contains(&at) {
                let id = format!("{}#{}", self.href, key(at, base));
                self.push(master, id, at, length, master.sequence, events);
            }
        }
    }

    // The dates of the repeat after its first, about the window.
    fn dates(&self, master: &Entry, rule: &rule::Rule, first: NaiveDateTime, length: TimeDelta) -> Vec<NaiveDate> {
        // A wall clock is less than a day off UTC; a day more on each side keeps all that may overlap.
        let day = TimeDelta::days(1);
        let at = |t: i64| DateTime::from_timestamp(t, 0).map(|t| t.naive_utc());
        let skip = at(self.from)
            .and_then(|t| t.checked_sub_signed(length)?.checked_sub_signed(day))
            .map_or(first.date(), |t| t.date());
        let last = at(self.to)
            .and_then(|t| t.checked_add_signed(day))
            .map_or(NaiveDate::MAX, |t| t.date());
        let past = |date: NaiveDate| match rule.until {
            None => false,
            Some(Until::Date(until)) => date > until,
            Some(Until::Wall(until)) => date.and_time(first.time()) > until,
            Some(Until::Instant(until)) => {
                let at = date.and_time(first.time());
                // An unknown offset keeps an occurrence that comes before UNTIL somewhere.
                let offset = wall_at(master, at).offset.map_or(EAST, i64::from);
                seconds(at) - offset > seconds(until)
            }
        };
        let (dates, end) = rule.dates(first.date(), skip, last, past);
        if end == End::Guard {
            tracing::debug!(
                account = %mailbox_tag(self.account_id),
                "calendar: a repeat stopped after {} steps",
                rule::GUARD
            );
        }
        dates
    }

    // An occurrence moved or cancelled, under the name of the one it replaces.
    fn moved(&self, one: &Entry, master: Option<&Entry>, events: &mut Vec<Event>) {
        let Some(id) = one.recurrence_id.as_ref() else {
            return;
        };
        // Named in the clock of the repeat, so that the occurrence keeps its name when it moves.
        let original = match master {
            Some(master) => in_clock(id, master).map(|at| key(at, &master.meeting.start)),
            None => naive(id).map(|at| key(at, id)),
        };
        let (Some(original), Some(start)) = (original, naive(&one.meeting.start)) else {
            return;
        };
        // Google numbers a moved occurrence on its own, but a letter about the repeat carries the
        // repeat's version.
        let sequence = master.map_or(one.sequence, |master| master.sequence);
        let id = format!("{}#{original}", self.href);
        self.push(one, id, start, length(one), sequence, events);
    }

    fn push(
        &self,
        entry: &Entry,
        id: String,
        at: NaiveDateTime,
        length: TimeDelta,
        sequence: Option<u32>,
        events: &mut Vec<Event>,
    ) {
        let Some(end) = at.checked_add_signed(length) else {
            return;
        };
        let (start, end) = (wall_at(entry, at), wall_at(entry, end));
        if !self.overlaps(&start, &end) {
            return;
        }
        let m = &entry.meeting;
        events.push(Event {
            account_id: self.account_id.to_owned(),
            id,
            change_key: None,
            uid: m.uid.clone(),
            title: m.title.clone(),
            start,
            end,
            all_day: m.all_day,
            location: m.location.clone(),
            link: m.link.clone(),
            description: m.description.clone(),
            organizer: m.organizer.clone(),
            mine: mine(m, self.me),
            cancelled: m.cancelled,
            calendar: None,
            sequence,
        });
    }

    // A meeting of no length shows when it starts in the window.
    fn overlaps(&self, start: &Wall, end: &Wall) -> bool {
        let (Some(start), Some(end)) = (bounds(start), bounds(end)) else {
            return false;
        };
        start.0 < self.to && (end.1 > self.from || start.1 >= self.from)
    }
}

// What the owner of the calendar is to the meeting. An event nobody organizes is the owner's own.
fn mine(m: &Meeting, me: &[String]) -> Mine {
    let own = |email: &str| me.iter().any(|a| a.trim().eq_ignore_ascii_case(email.trim()));
    if m.organizer.as_ref().is_some_and(|o| own(&o.email)) {
        return Mine::Organizer;
    }
    if let Some(attendee) = m.attendees.iter().find(|a| own(&a.email)) {
        // RFC 5545 takes an attendee without `PARTSTAT` for one who has not answered.
        return match attendee.status {
            None | Some(Participation::NeedsAction) => Mine::Unanswered,
            Some(Participation::Accepted) => Mine::Accepted,
            Some(Participation::Tentative) => Mine::Tentative,
            Some(Participation::Declined) => Mine::Declined,
            Some(Participation::Delegated | Participation::Other) => Mine::Unknown,
        };
    }
    if m.organizer.is_none() {
        Mine::Organizer
    } else {
        Mine::Unknown
    }
}

// How long the meeting lasts: to `DTEND`, by `DURATION`, else a whole day for a date and no time
// for a time (RFC 5545 §3.6.1).
fn length(entry: &Entry) -> TimeDelta {
    let m = &entry.meeting;
    let to_end = m.end.as_ref().and_then(|end| {
        let (start_at, end_at) = (naive(&m.start)?, naive(end)?);
        if m.start.zone == end.zone {
            return Some(end_at - start_at);
        }
        let shift = TimeDelta::seconds(i64::from(end.offset?) - i64::from(m.start.offset?));
        Some(end_at - start_at - shift)
    });
    let whole_day = if m.start.all_day {
        TimeDelta::days(1)
    } else {
        TimeDelta::zero()
    };
    to_end
        .or_else(|| entry.duration.as_deref().and_then(duration))
        .unwrap_or(whole_day)
        .max(TimeDelta::zero())
}

// `PT1H30M`, `P1D` and `P2W` (RFC 5545 §3.3.6).
fn duration(text: &str) -> Option<TimeDelta> {
    let text = text.trim();
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let rest = rest.strip_prefix(['P', 'p'])?;
    let (mut total, mut number, mut time) = (0_i64, String::new(), false);
    for c in rest.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let unit = match (c.to_ascii_uppercase(), time) {
            ('T', false) => {
                time = true;
                continue;
            }
            ('W', false) => 7 * 86_400,
            ('D', false) => 86_400,
            ('H', true) => 3_600,
            ('M', true) => 60,
            ('S', true) => 1,
            _ => return None,
        };
        let n: i64 = number.parse().ok()?;
        number.clear();
        total = total.checked_add(n.checked_mul(unit)?)?;
    }
    if !number.is_empty() {
        return None;
    }
    TimeDelta::try_seconds(sign * total)
}

// The wall clock `at` in the zone of the entry's start, with the offset its `VTIMEZONE` gives it.
fn wall_at(entry: &Entry, at: NaiveDateTime) -> Wall {
    let base = &entry.meeting.start;
    let mut wall = Wall {
        year: at.year(),
        month: at.month(),
        day: at.day(),
        hour: at.hour(),
        minute: at.minute(),
        all_day: base.all_day,
        zone: base.zone.clone(),
        offset: None,
    };
    wall.offset = if wall.zone.as_deref() == Some("UTC") {
        Some(0)
    } else {
        entry.offset(&wall)
    };
    wall
}

// The time `wall` names in the wall clock of the repeat's start, where its occurrences are.
fn in_clock(wall: &Wall, master: &Entry) -> Option<NaiveDateTime> {
    let base = &master.meeting.start;
    let at = naive(wall)?;
    if wall.all_day || base.all_day {
        return Some(at.date().and_time(naive(base)?.time()));
    }
    if wall.zone == base.zone {
        return Some(at);
    }
    // Two zones and an offset unknown: the wall clocks are compared as they are written.
    let Some(offset) = wall
        .offset
        .or_else(|| (wall.zone.as_deref() == Some("UTC")).then_some(0))
    else {
        return Some(at);
    };
    let utc = at - TimeDelta::seconds(i64::from(offset));
    // Twice: the offset at the guess may differ from the one at the answer, around a change of
    // daylight saving.
    let mut local = utc;
    for _ in 0..2 {
        let Some(offset) = wall_at(master, local).offset else {
            return Some(at);
        };
        local = utc + TimeDelta::seconds(i64::from(offset));
    }
    Some(local)
}

// The value `RECURRENCE-ID` of an occurrence has in the form of the repeat's `DTSTART`.
fn key(at: NaiveDateTime, base: &Wall) -> String {
    let form = if base.all_day {
        "%Y%m%d"
    } else if base.zone.as_deref() == Some("UTC") {
        "%Y%m%dT%H%M%SZ"
    } else {
        "%Y%m%dT%H%M%S"
    };
    at.format(form).to_string()
}

fn naive(wall: &Wall) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(wall.year, wall.month, wall.day)?.and_hms_opt(wall.hour, wall.minute, 0)
}

// Unix seconds of a wall clock read as UTC.
fn seconds(at: NaiveDateTime) -> i64 {
    at.and_utc().timestamp()
}

// The earliest and the latest instant a wall clock may be, in unix seconds: the same one when its
// offset is known.
fn bounds(wall: &Wall) -> Option<(i64, i64)> {
    let at = seconds(naive(wall)?);
    Some(match wall.offset {
        Some(offset) => (at - i64::from(offset), at - i64::from(offset)),
        None => (at - EAST, at + WEST),
    })
}
