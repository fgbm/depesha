// The meetings of one CalDAV calendar object (RFC 4791): a meeting, its repeat and the
// occurrences of it that were moved or cancelled. A repeat is expanded in the meeting's own wall
// clock, and the offset of each occurrence comes from the file's own `VTIMEZONE`, so there is no
// time zone database here.

use std::collections::HashSet;

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeDelta, Timelike, Utc};
use depesha_core::calendar::{Entry, Meeting, Participation, Wall, entries};
use depesha_core::mailbox_tag;

use crate::rule::{self, End, Until};
use crate::{Event, Mine, cancelled_by};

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

/// The meeting `href`, or its occurrence `key` (the part of an `Event::id` after `#`), of the
/// calendar object `ics`, as [`events_in`] gives it in a window that holds it; none when the
/// object holds no such meeting.
pub(crate) fn event_of(ics: &str, account_id: &str, href: &str, me: &[String], key: Option<&str>) -> Option<Event> {
    let id = key.map_or_else(|| href.to_owned(), |key| format!("{href}#{key}"));
    let all = entries(ics.as_bytes());
    let (moved, masters): (Vec<&Entry>, Vec<&Entry>) = all.iter().partition(|e| e.recurrence_id.is_some());
    let anywhere = Object {
        account_id,
        href,
        me,
        from: i64::MIN,
        to: i64::MAX,
    };
    let mut events = Vec::new();
    // An override keeps the name of the occurrence it replaces wherever it moved to.
    for one in &moved {
        let master = masters.iter().find(|m| m.meeting.uid == one.meeting.uid);
        anywhere.moved(one, master.copied(), &mut events);
    }
    // An occurrence of a repeat starts less than a day off the wall clock of its name. A repeat
    // is not expanded without bounds: a meeting that repeats has no id without `#`.
    let around = key.and_then(named).map(|at| {
        let day = 86_400;
        let at = seconds(at);
        Object {
            from: at - 2 * day,
            to: at + 2 * day,
            ..anywhere
        }
    });
    for master in &masters {
        let window = match (&around, key) {
            (Some(around), _) => around,
            (None, None) if master.rule.is_none() && master.added.is_empty() => &anywhere,
            (None, _) => continue,
        };
        let its: Vec<&Entry> = moved
            .iter()
            .copied()
            .filter(|one| one.meeting.uid == master.meeting.uid)
            .collect();
        window.expand(master, &its, &mut events);
    }
    events.into_iter().find(|e| e.id == id)
}

// The wall clock an occurrence's name gives, in any of the forms of `key`.
fn named(key: &str) -> Option<NaiveDateTime> {
    let key = key.trim_end_matches(['Z', 'z']);
    NaiveDateTime::parse_from_str(key, "%Y%m%dT%H%M%S")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(key, "%Y%m%d").ok()?.and_hms_opt(0, 0, 0))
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
        let (Some((_, original)), Some(start)) = (original(id, master), naive(&one.meeting.start)) else {
            return;
        };
        let id = format!("{}#{original}", self.href);
        self.push(one, id, start, length(one), version(one, master), events);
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
        if self.overlaps(&start, &end) {
            events.push(self.event(entry, id, start, end, sequence));
        }
    }

    fn event(&self, entry: &Entry, id: String, start: Wall, end: Wall, sequence: Option<u32>) -> Event {
        let m = &entry.meeting;
        Event {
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
        }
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

// The version of the override `one` of the series `master`: Google numbers a moved occurrence on
// its own, but a letter about the repeat carries the repeat's version.
fn version(one: &Entry, master: Option<&Entry>) -> Option<u32> {
    master.map_or(one.sequence, |master| master.sequence)
}

// The occurrence an override replaces (its `RECURRENCE-ID` is `id`), in the wall clock of its
// repeat, and its name there, so that the occurrence keeps its name when it moves.
fn original(id: &Wall, master: Option<&Entry>) -> Option<(NaiveDateTime, String)> {
    match master {
        Some(master) => in_clock(id, master).map(|at| (at, key(at, &master.meeting.start))),
        None => naive(id).map(|at| (at, key(at, id))),
    }
}

// What the removal of a cancelled meeting does to its calendar object.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Cut {
    // The object less what the removal takes, with the `EXDATE` it needs; every other byte as it
    // was.
    Edit(Vec<u8>),
    Whole,
    // The meeting is live there, or the object cannot be edited safely.
    Refuse,
}

// Taking the meeting `key` (the part of an `Event::id` after `#`; none for the object's one
// meeting) off the calendar object `ics` of the mailbox of `me`. Each `VEVENT` is held cancelled
// or live by `cancelled_by` as the listing holds it, `letter` as there, and an occurrence without
// an override of its own goes as its series. The object keeps every `VEVENT` held live. An
// occurrence cancelled alone leaves by an `EXDATE`; a cancelled series leaves with its cancelled
// overrides, and its live ones stay as they are (an object of overrides alone is valid, RFC 4791
// §4.1). An object with nothing live left goes whole, unless it holds more than meetings.
pub(crate) fn cut(ics: &[u8], key: Option<&str>, me: &[String], letter: Option<u32>) -> Cut {
    let lines: Vec<&[u8]> = ics.split_inclusive(|&b| b == b'\n').collect();
    let props = unfolded(&lines);
    let blocks = meetings(&props);
    // A `VEVENT` that does not parse could be a live meeting.
    let read: Option<Vec<(&Block, Entry)>> = blocks
        .iter()
        .map(|block| Some((block, alone(&lines, &blocks, block)?)))
        .collect();
    let Some(read) = read else {
        return Cut::Refuse;
    };
    let Some((_, first)) = read.first() else {
        return Cut::Refuse;
    };
    // RFC 4791 §4.1: an object holds one meeting, and the letter is about its UID alone.
    if read.iter().any(|(_, e)| e.meeting.uid != first.meeting.uid) {
        return Cut::Refuse;
    }
    let (masters, overrides): (Vec<_>, Vec<_>) = read.iter().partition(|(_, e)| e.recurrence_id.is_none());
    let master = match masters.as_slice() {
        [] => None,
        [master] => Some(*master),
        _ => return Cut::Refuse,
    };
    let series = master.map(|(_, m)| m);
    // Only what `cancelled_by` reads of the events counts here.
    let listing = Object {
        account_id: "",
        href: "",
        me,
        from: i64::MIN,
        to: i64::MAX,
    };
    let off = |entry: &Entry, sequence: Option<u32>| {
        let at = entry.meeting.start.clone();
        cancelled_by(&listing.event(entry, String::new(), at.clone(), at, sequence), letter).is_some()
    };
    let series_off = series.map(|m| off(m, m.sequence));
    let overrides: Vec<(&Block, &Entry, bool)> = overrides
        .iter()
        .map(|(block, one)| (*block, one, off(one, version(one, series))))
        .collect();
    let named = key.and_then(|key| {
        overrides.iter().find(|(_, one, _)| {
            let name = one.recurrence_id.as_ref().and_then(|id| original(id, series));
            name.is_some_and(|(_, name)| name == key)
        })
    });
    let own_off = named.map_or(series_off, |(_, _, off)| Some(*off));
    if own_off != Some(true) {
        return Cut::Refuse;
    }
    if series_off.unwrap_or(true) && overrides.iter().all(|(_, _, off)| *off) {
        return if only_meetings(&props) { Cut::Whole } else { Cut::Refuse };
    }
    let (gone, exdate) = match (master, series_off) {
        (Some((block, _)), Some(true)) => {
            // A range would refer to a series that is no longer there.
            if overrides.iter().any(|(b, _, off)| !off && ranged(&props, b)) {
                return Cut::Refuse;
            }
            let cancelled = overrides.iter().filter(|(_, _, off)| *off).map(|(b, _, _)| *b);
            (std::iter::once(*block).chain(cancelled).collect(), None)
        }
        _ => {
            let Some((gone, _, _)) = named else {
                return Cut::Refuse;
            };
            let exdate = match master {
                Some((master, _)) => match exdate(&lines, &props, master, gone) {
                    Some(exdate) => Some(exdate),
                    None => return Cut::Refuse,
                },
                None => None,
            };
            (vec![*gone], exdate)
        }
    };
    Cut::Edit(rewritten(&lines, &gone, exdate))
}

// Whether the object holds nothing but meetings and the zones they name. RFC 4791 §4.1 keeps a
// `VTODO` or a `VJOURNAL` out of an object of meetings, but a server may not, and `meetings`
// does not see it.
fn only_meetings(props: &[Prop]) -> bool {
    let mut depth = 0_usize;
    for prop in props {
        let name = name(&prop.text);
        if name.eq_ignore_ascii_case("END") {
            depth = depth.saturating_sub(1);
            continue;
        }
        if !name.eq_ignore_ascii_case("BEGIN") {
            continue;
        }
        let component = head_and_value(&prop.text).map_or("", |(_, v)| v.trim());
        let allowed = match depth {
            0 => component.eq_ignore_ascii_case("VCALENDAR"),
            1 => ["VEVENT", "VTIMEZONE"]
                .iter()
                .any(|c| component.eq_ignore_ascii_case(c)),
            // Alarms of a meeting, and the rules of a zone.
            _ => true,
        };
        if !allowed {
            return false;
        }
        depth += 1;
    }
    true
}

// The object without the physical lines of `gone`, with `exdate` after its line.
fn rewritten(lines: &[&[u8]], gone: &[&Block], exdate: Option<(usize, String)>) -> Vec<u8> {
    let mut out = Vec::with_capacity(lines.iter().map(|line| line.len()).sum::<usize>() + 80);
    for (n, line) in lines.iter().enumerate() {
        if !gone.iter().any(|b| (b.first..=b.last).contains(&n)) {
            out.extend_from_slice(line);
        }
        if let Some((after, text)) = &exdate
            && *after == n
        {
            out.extend_from_slice(text.as_bytes());
        }
    }
    out
}

// A line as RFC 5545 means it: the physical lines it spans, and its text with the folds undone.
struct Prop {
    first: usize,
    last: usize,
    text: String,
}

// The bytes of a fold are joined before they are read as text: a fold may part a letter's bytes.
fn unfolded(lines: &[&[u8]]) -> Vec<Prop> {
    let mut joined: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let bare = line.strip_suffix(b"\n").unwrap_or(line);
        let bare = bare.strip_suffix(b"\r").unwrap_or(bare);
        match (bare.split_first(), joined.last_mut()) {
            (Some((b' ' | b'\t', rest)), Some(prop)) => {
                prop.1 = n;
                prop.2.extend_from_slice(rest);
            }
            _ => joined.push((n, n, bare.to_vec())),
        }
    }
    joined
        .into_iter()
        .map(|(first, last, text)| Prop {
            first,
            last,
            text: String::from_utf8_lossy(&text).into_owned(),
        })
        .collect()
}

// A `VEVENT` of the object: the physical lines it spans and its own properties by their index in
// the props, those of its `VALARM`s left out.
struct Block {
    first: usize,
    last: usize,
    props: Vec<usize>,
}

fn meetings(props: &[Prop]) -> Vec<Block> {
    let mut blocks = Vec::new();
    // The block being read, and how deep in components inside it the walk is.
    let mut open: Option<(Block, u32)> = None;
    for (n, prop) in props.iter().enumerate() {
        let name = name(&prop.text).to_ascii_uppercase();
        let Some((block, nested)) = open.as_mut() else {
            let value = head_and_value(&prop.text).map(|(_, v)| v.trim());
            if name == "BEGIN" && value.is_some_and(|v| v.eq_ignore_ascii_case("VEVENT")) {
                let block = Block {
                    first: prop.first,
                    last: prop.last,
                    props: Vec::new(),
                };
                open = Some((block, 0));
            }
            continue;
        };
        match name.as_str() {
            "BEGIN" => *nested += 1,
            "END" if *nested > 0 => *nested -= 1,
            "END" => {
                block.last = prop.last;
                blocks.extend(open.take().map(|(block, _)| block));
            }
            _ if *nested == 0 => block.props.push(n),
            _ => {}
        }
    }
    blocks
}

// The meeting of `block`, read with what stands outside every `VEVENT`: the zones it names.
fn alone(lines: &[&[u8]], blocks: &[Block], block: &Block) -> Option<Entry> {
    let within = |b: &Block, n: usize| (b.first..=b.last).contains(&n);
    let text: Vec<u8> = lines
        .iter()
        .enumerate()
        .filter(|&(n, _)| within(block, n) || !blocks.iter().any(|b| within(b, n)))
        .flat_map(|(_, line)| line.iter().copied())
        .collect();
    entries(&text).into_iter().next()
}

// The `EXDATE` that leaves the occurrence the override `gone` replaces out of the series
// `master`, and the physical line it goes after: the last of the series' `DTSTART`. It copies the
// parameters and the value of the override's `RECURRENCE-ID`: a value rebuilt from the wall
// clock would lose its seconds, and its zone where the file has no `VTIMEZONE` for it. None for
// an override of a range of occurrences (`RANGE`), and for a `RECURRENCE-ID` of another value
// type than the series' `DTSTART`, a date against a time: RFC 5545 §3.8.4.4 forbids it, and an
// `EXDATE` of its value would leave out no occurrence.
fn exdate(lines: &[&[u8]], props: &[Prop], master: &Block, gone: &Block) -> Option<(usize, String)> {
    let start = own(props, master, "DTSTART")?;
    let (head, value) = head_and_value(&own(props, gone, "RECURRENCE-ID")?.text)?;
    let (_, from) = head_and_value(&start.text)?;
    if has_range(head) || is_date(from) != is_date(value) {
        return None;
    }
    let params: String = params_of(head)
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .map(|p| format!(";{p}"))
        .collect();
    let ending = if lines.get(start.last)?.ends_with(b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let line = format!("EXDATE{params}:{}", value.trim());
    Some((start.last, folded(&line, ending)))
}

// The property `wanted` of the `VEVENT` `block` itself.
fn own<'p>(props: &'p [Prop], block: &Block, wanted: &str) -> Option<&'p Prop> {
    block
        .props
        .iter()
        .filter_map(|&n| props.get(n))
        .find(|p| name(&p.text).eq_ignore_ascii_case(wanted))
}

// Whether the override `block` replaces a range of occurrences.
fn ranged(props: &[Prop], block: &Block) -> bool {
    own(props, block, "RECURRENCE-ID")
        .and_then(|p| head_and_value(&p.text))
        .is_some_and(|(head, _)| has_range(head))
}

fn has_range(head: &str) -> bool {
    params_of(head).into_iter().any(|p| {
        p.split('=')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("RANGE")
    })
}

// RFC 5545 §3.3.4 and §3.3.5: only a date-time holds a time, after a `T`.
fn is_date(value: &str) -> bool {
    !value.trim().contains(['T', 't'])
}

// The parameters of a property's head, split at each `;` outside a quoted value.
fn params_of(head: &str) -> Vec<&str> {
    let mut params = Vec::new();
    let mut quoted = false;
    let mut start = None;
    for (i, c) in head.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                if let Some(from) = start {
                    params.push(&head[from..i]);
                }
                start = Some(i + 1);
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        params.push(&head[from..]);
    }
    params
}

// RFC 5545 §3.1: a line is at most 75 octets, and a longer one goes on in lines that begin with a
// space. A letter is not parted.
fn folded(line: &str, ending: &str) -> String {
    const OCTETS: usize = 75;
    let mut out = String::with_capacity(line.len() + 8);
    let mut width = 0;
    for c in line.chars() {
        if width + c.len_utf8() > OCTETS {
            out.push_str(ending);
            out.push(' ');
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out.push_str(ending);
    out
}

fn name(text: &str) -> &str {
    text.split([';', ':']).next().unwrap_or_default().trim()
}

// Split at the first `:` outside a quoted parameter value.
fn head_and_value(text: &str) -> Option<(&str, &str)> {
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return Some((&text[..i], &text[i + 1..])),
            _ => {}
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    const OFF: &str = "STATUS:CANCELLED\r\n";

    fn vevent(props: &str) -> String {
        format!("BEGIN:VEVENT\r\nUID:u@example.org\r\nORGANIZER:mailto:boss@example.org\r\n{props}END:VEVENT\r\n")
    }

    fn object(parts: &[&str]) -> String {
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}END:VCALENDAR\r\n", parts.concat())
    }

    /// Mondays at 07:00 UTC from December 7.
    fn series(more: &str) -> String {
        vevent(&format!(
            "DTSTART:20261207T070000Z\r\nDTEND:20261207T080000Z\r\nRRULE:FREQ=WEEKLY\r\n{more}"
        ))
    }

    /// The occurrence of December `day` of `series`, moved two hours on.
    fn replaced(day: u32, more: &str) -> String {
        vevent(&format!(
            "RECURRENCE-ID:202612{day:02}T070000Z\r\nDTSTART:202612{day:02}T090000Z\r\nDTEND:202612{day:02}T100000Z\r\n{more}"
        ))
    }

    fn cut_of(ics: &str, key: &str, letter: Option<u32>) -> Cut {
        cut(ics.as_bytes(), Some(key), &["me@example.org".to_owned()], letter)
    }

    fn edit(parts: &[&str]) -> Cut {
        Cut::Edit(object(parts).into_bytes())
    }

    #[test]
    fn a_cancelled_series_goes_with_its_cancelled_overrides_and_leaves_its_live_ones() {
        let (gone, live) = (replaced(14, OFF), replaced(21, ""));
        let ics = object(&[&series(OFF), &gone, &live]);
        for key in ["20261214T070000Z", "20261207T070000Z"] {
            assert_eq!(cut_of(&ics, key, None), edit(&[&live]), "{key}");
        }
        let all = object(&[&series(OFF), &gone, &replaced(21, OFF)]);
        assert_eq!(cut_of(&all, "20261221T070000Z", None), Cut::Whole);
    }

    #[test]
    fn an_occurrence_cancelled_alone_takes_its_override_alone() {
        let (moved, other) = (replaced(21, ""), replaced(28, OFF));
        let ics = object(&[&series(""), &replaced(14, OFF), &moved, &other]);
        let left = series("").replacen("DTEND", "EXDATE:20261214T070000Z\r\nDTEND", 1);
        assert_eq!(cut_of(&ics, "20261214T070000Z", None), edit(&[&left, &moved, &other]));
        let alone = object(&[&replaced(14, OFF), &moved]);
        assert_eq!(cut_of(&alone, "20261214T070000Z", None), edit(&[&moved]));
    }

    #[test]
    fn a_live_meeting_is_refused() {
        let ics = object(&[&series(""), &replaced(14, OFF)]);
        assert_eq!(cut_of(&ics, "20261221T070000Z", None), Cut::Refuse);
        let ics = object(&[&series(OFF), &replaced(14, "")]);
        assert_eq!(cut_of(&ics, "20261214T070000Z", None), Cut::Refuse);
    }

    #[test]
    fn an_object_of_two_uids_or_two_series_is_refused() {
        let other = series(OFF).replace("UID:u@", "UID:v@");
        let key = "20261214T070000Z";
        assert_eq!(cut_of(&object(&[&series(OFF), &other]), key, None), Cut::Refuse);
        assert_eq!(cut_of(&object(&[&series(OFF), &series(OFF)]), key, None), Cut::Refuse);
    }

    /// With its series in the object an override is held at the series' version, as the listing
    /// holds it; alone, at its own.
    #[test]
    fn a_letter_cancels_the_versions_it_covers_as_the_listing_holds_them() {
        let ics = object(&[&series("SEQUENCE:1\r\n"), &replaced(21, "SEQUENCE:3\r\n")]);
        assert_eq!(cut_of(&ics, "20261214T070000Z", Some(2)), Cut::Whole);
        assert_eq!(cut_of(&ics, "20261214T070000Z", Some(0)), Cut::Refuse);
        let (older, newer) = (replaced(14, "SEQUENCE:1\r\n"), replaced(21, "SEQUENCE:3\r\n"));
        let ics = object(&[&older, &newer]);
        assert_eq!(cut_of(&ics, "20261214T070000Z", Some(2)), edit(&[&newer]));
        assert_eq!(cut_of(&ics, "20261221T070000Z", Some(2)), Cut::Refuse);
    }

    /// `meetings` does not see them, and the object's delete would take them along.
    #[test]
    fn an_object_that_holds_more_than_meetings_is_not_deleted() {
        let task = "BEGIN:VTODO\r\nUID:t@example.org\r\nSUMMARY:Отчёт\r\nEND:VTODO\r\n";
        let note = "BEGIN:VJOURNAL\r\nUID:j@example.org\r\nEND:VJOURNAL\r\n";
        for other in [task, note] {
            let ics = object(&[&series(OFF), other]);
            assert_eq!(cut_of(&ics, "20261214T070000Z", None), Cut::Refuse, "{other}");
        }
        let zone = "BEGIN:VTIMEZONE\r\nTZID:Europe/Moscow\r\nBEGIN:STANDARD\r\nDTSTART:19700101T000000\r\n\
            TZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";
        let alarmed = series(&format!(
            "{OFF}BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n"
        ));
        let ics = object(&[zone, &alarmed]);
        assert_eq!(cut_of(&ics, "20261214T070000Z", None), Cut::Whole);
    }

    #[test]
    fn an_override_of_a_range_is_refused() {
        for range in ["THISANDFUTURE", "THISANDPRIOR"] {
            let ranged =
                |day, more| replaced(day, more).replace("RECURRENCE-ID:", &format!("RECURRENCE-ID;RANGE={range}:"));
            let gone = object(&[&series(""), &ranged(14, OFF)]);
            assert_eq!(cut_of(&gone, "20261214T070000Z", None), Cut::Refuse, "{range}");
            let kept = object(&[&series(OFF), &ranged(21, "")]);
            assert_eq!(cut_of(&kept, "20261214T070000Z", None), Cut::Refuse, "{range}");
        }
    }

    #[test]
    fn an_override_named_by_another_value_type_than_its_series_is_refused() {
        let gone = replaced(14, OFF).replace("RECURRENCE-ID:20261214T070000Z", "RECURRENCE-ID;VALUE=DATE:20261214");
        assert_eq!(
            cut_of(&object(&[&series(""), &gone]), "20261214T070000Z", None),
            Cut::Refuse
        );
    }
}
