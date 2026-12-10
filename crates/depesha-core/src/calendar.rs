//! A meeting invitation in a letter (`text/calendar`, RFC 5545): the meeting the reading pane
//! shows as a card, its update and its cancellation, and why the card cannot be drawn.
//!
//! The core reads the file and says what it holds; the words and the reader's own time zone
//! belong to the interface. Times travel as the wall clock the calendar wrote plus the zone it
//! named, so a time in a zone the system knows (IANA, or the Windows name the table in
//! `windows_zones` translates) is turned into the reader's local time without a time zone
//! database in the core.

use std::borrow::Cow;

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use mail_parser::{Message, MessageParser, MessagePart, MimeHeaders};
use serde::{Deserialize, Serialize};

use crate::markup::{BLOCKS, plain_text};
use crate::message::tag_attribute;

mod windows_zones;

/// What the calendar asks of the reader: an invitation, an answer to one, or its cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Method {
    Request,
    Reply,
    Cancel,
    Publish,
    #[serde(other)]
    Other,
}

/// Why an invitation shows as a plain attachment instead of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Problem {
    /// The file is no calendar at all: its text is not one, or it holds no `VCALENDAR`.
    NotCalendar,
    /// A calendar with no meeting the card could show: no `VEVENT`, or none with a start.
    NoEvent,
}

/// What the reader answers to an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Answer {
    Accepted,
    Tentative,
    Declined,
}

/// How often a meeting comes back (`FREQ`), and what a week's `BYDAY` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
    Yearly,
    #[serde(other)]
    Other,
}

/// A meeting's place in the day, as the calendar wrote it: a date, a wall clock and, when the
/// file named one, the zone that clock is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Wall {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    /// The date without a time: the whole day.
    pub all_day: bool,
    /// The IANA zone name the calendar's `TZID` stands for, `UTC` for a time ending in `Z`.
    pub zone: Option<String>,
    /// What the file's own `VTIMEZONE` says the offset is, seconds east of UTC: the fallback
    /// for a zone name the interface cannot resolve.
    pub offset: Option<i32>,
}

/// A person of the invitation: the organizer or one of those invited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Party {
    /// `CN`; empty when the file names no one, and the interface shows the address instead.
    pub name: String,
    pub email: String,
}

/// What a person is to the meeting: holds it (`CHAIR`), must come, may come, or is only told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Role {
    Chair,
    Required,
    Optional,
    NonParticipant,
    #[serde(other)]
    Other,
}

/// What a person answered the invitation with (`PARTSTAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum Participation {
    Accepted,
    Declined,
    Tentative,
    NeedsAction,
    Delegated,
    #[serde(other)]
    Other,
}

/// One of those invited, with what the organizer asked of them and what they answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Attendee {
    pub name: String,
    pub email: String,
    pub role: Option<Role>,
    pub status: Option<Participation>,
}

/// The rule a meeting repeats by (`RRULE`), as far as the card shows it: how often, and on which
/// days. Anything else the rule says is left to the interface to call «repeats».
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Repeat {
    pub freq: Frequency,
    /// `INTERVAL`: every other day, every third week; 1 when the file does not say.
    pub interval: u32,
    /// Days of the week the rule names, 1 is Monday and 7 is Sunday, as RFC 5545 counts them.
    pub days: Vec<u8>,
    /// `BYMONTHDAY`: the day of the month a monthly meeting falls on.
    pub month_day: Option<u32>,
}

/// A meeting of the calendar, as the card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Meeting {
    pub uid: Option<String>,
    /// The number of the invitation's version (`SEQUENCE`): a larger one is an update.
    pub sequence: u32,
    /// The name of the meeting, without the word the sender's client put in front of it.
    pub title: String,
    /// `STATUS:CANCELLED`: the meeting is off.
    pub cancelled: bool,
    pub start: Wall,
    pub end: Option<Wall>,
    pub all_day: bool,
    pub location: Option<String>,
    /// Where the meeting is held online: from a property that names it, else the first link to a
    /// known video service in its place or text.
    pub link: Option<String>,
    pub organizer: Option<Party>,
    pub attendees: Vec<Attendee>,
    pub repeat: Option<Repeat>,
    pub description: Option<String>,
}

/// What a calendar part of a letter holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Notice {
    pub method: Method,
    /// `METHOD:CANCEL`, or `STATUS:CANCELLED` in the meeting itself.
    pub cancelled: bool,
    /// `SEQUENCE` of the first meeting: a number above zero is at least an update.
    pub sequence: u32,
    /// The `.ics` attachment the calendar came as, for «Save .ics»; none when the calendar is
    /// one of the letter's alternative forms and there is no file to save.
    pub file: Option<u32>,
    pub problem: Option<Problem>,
    pub events: Vec<Meeting>,
    /// The same meeting in an earlier letter of the conversation, with a smaller `SEQUENCE`:
    /// what the card shows as «was → is». Filled by the caller that can read earlier letters.
    #[serde(default)]
    pub previous: Option<Box<Meeting>>,
    /// What the reader answered to this letter. Filled by the caller that keeps the answers.
    #[serde(default)]
    pub answer: Option<Answer>,
    /// What the reader answered to the version in `previous`; filled by the caller.
    #[serde(default)]
    pub previous_answer: Option<Answer>,
    /// The mailbox can send an answer to this invitation. Filled by the caller that knows the
    /// mailbox; see `can_answer`.
    #[serde(default)]
    pub answerable: bool,
}

impl Notice {
    /// Whether an answer can be sent from this mailbox: an Exchange one, the letter an
    /// invitation of a single meeting that is still on, and the organizer someone else.
    pub fn can_answer(&self, exchange: bool, own_addresses: &[String]) -> bool {
        let Some(first) = self.events.first() else {
            return false;
        };
        let own = |email: &str| {
            own_addresses
                .iter()
                .any(|a| a.trim().eq_ignore_ascii_case(email.trim()))
        };
        exchange
            && self.method == Method::Request
            && !self.cancelled
            && self.problem.is_none()
            && self.events.iter().all(|m| m.uid == first.uid)
            && !first.organizer.as_ref().is_some_and(|o| own(&o.email))
    }
}

/// How many meetings of one file the card carries: a file with more is shown by its first and a
/// count, so there is no use in reading all of them.
const MAX_EVENTS: usize = 20;

/// What a calendar part says, or why its card cannot be drawn. `file` is the attachment the
/// calendar is, so that the card can save it.
pub fn read(text: &[u8], file: Option<u32>) -> Notice {
    let lines = logical_lines(text);
    let walk = walk(&lines);
    let mut notice = Notice {
        method: walk.method,
        cancelled: false,
        sequence: 0,
        file,
        problem: None,
        events: Vec::new(),
        previous: None,
        answer: None,
        previous_answer: None,
        answerable: false,
    };
    // A meeting is read after the walk: the zone it names may stand below it in the file.
    notice.events = walk
        .meetings
        .iter()
        .take(MAX_EVENTS)
        .filter_map(|props| meeting_of(props, &walk.zones))
        .collect();
    notice.cancelled = notice.method == Method::Cancel || notice.events.iter().any(|m| m.cancelled);
    notice.sequence = notice.events.first().map_or(0, |m| m.sequence);
    if notice.events.is_empty() {
        notice.problem = Some(if walk.calendar {
            Problem::NoEvent
        } else {
            Problem::NotCalendar
        });
    }
    notice
}

/// A `VEVENT` of a calendar object, with the parts a calendar repeats it by that the card does not
/// read.
#[derive(Debug, Clone)]
pub struct Entry {
    pub meeting: Meeting,
    /// `RRULE` as the file writes it.
    pub rule: Option<String>,
    /// The occurrence of a repeat this `VEVENT` replaces.
    pub recurrence_id: Option<Wall>,
    /// `EXDATE`: the occurrences the repeat leaves out.
    pub except: Vec<Wall>,
    /// `RDATE`: occurrences beyond those of the rule.
    pub added: Vec<Wall>,
    /// `DURATION` as the file writes it, for a meeting without `DTEND`.
    pub duration: Option<String>,
    /// `SEQUENCE`; none when the file has none, where `meeting.sequence` is 0.
    pub sequence: Option<u32>,
    zone: Option<Zone>,
}

impl Entry {
    /// Seconds east of UTC that the file's own `VTIMEZONE` of the start gives the wall clock `at`
    /// in that zone.
    pub fn offset(&self, at: &Wall) -> Option<i32> {
        self.zone.as_ref().and_then(|zone| zone_offset(zone, at))
    }
}

/// All the `VEVENT`s of a calendar object, such as one resource of a CalDAV calendar: a meeting
/// and the occurrences of it that were moved or cancelled.
pub fn entries(text: &[u8]) -> Vec<Entry> {
    let lines = logical_lines(text);
    let walk = walk(&lines);
    walk.meetings
        .iter()
        .filter_map(|props| entry_of(props, &walk.zones))
        .collect()
}

// What a walk over the lines of a file found.
struct Walk<'a> {
    calendar: bool,
    method: Method,
    zones: Vec<Zone>,
    meetings: Vec<Vec<Line<'a>>>,
}

fn walk(lines: &[String]) -> Walk<'_> {
    let mut walk = Walk {
        calendar: false,
        method: Method::Other,
        zones: Vec::new(),
        meetings: Vec::new(),
    };
    let mut zone: Option<Zone> = None;
    let mut observance: Option<Observance> = None;
    let mut meeting: Option<Vec<Line<'_>>> = None;
    // How deep the walk is in components inside a meeting, such as `VALARM`: their `ATTENDEE`,
    // `DURATION` and `DESCRIPTION` are not the meeting's.
    let mut nested = 0_u32;
    for text in lines {
        let text = text.trim_end_matches(['\r', '\t']);
        let Some(line) = Line::parse(text) else {
            continue;
        };
        let name = line.name.to_ascii_uppercase();
        if meeting.is_some() {
            let event = line.value.trim().eq_ignore_ascii_case("VEVENT");
            match name.as_str() {
                "BEGIN" if !event => nested += 1,
                "END" if !event && nested > 0 => nested -= 1,
                "END" if event => nested = 0,
                _ => {}
            }
            if nested > 0 || (name == "END" && !event) {
                continue;
            }
        }
        match name.as_str() {
            "BEGIN" => match line.value.trim().to_ascii_uppercase().as_str() {
                "VCALENDAR" => walk.calendar = true,
                "VTIMEZONE" => zone = Some(Zone::default()),
                "STANDARD" | "DAYLIGHT" => observance = Some(Observance::new()),
                "VEVENT" => meeting = Some(Vec::new()),
                _ => {}
            },
            "END" => match line.value.trim().to_ascii_uppercase().as_str() {
                "VEVENT" => walk.meetings.extend(meeting.take()),
                "STANDARD" | "DAYLIGHT" => {
                    if let (Some(observance), Some(zone)) = (observance.take(), zone.as_mut()) {
                        zone.observances.push(observance);
                    }
                }
                "VTIMEZONE" => walk.zones.extend(zone.take()),
                _ => {}
            },
            // `METHOD` stands on the calendar itself, not inside a meeting or a zone.
            "METHOD" if meeting.is_none() && observance.is_none() && zone.is_none() => {
                walk.method = method(line.value.trim());
            }
            _ => {
                if let Some(observance) = observance.as_mut() {
                    observance.prop(&line);
                } else if let Some(meeting) = meeting.as_mut() {
                    meeting.push(line);
                } else if let Some(zone) = zone.as_mut()
                    && name == "TZID"
                {
                    zone.id = unescape(line.value.trim());
                }
            }
        }
    }
    walk
}

/// The calendar of a letter: its `.ics` attachment, or a `text/calendar` part of one of its
/// alternative forms — which is no file, and has nothing to save.
pub fn of_message(msg: &Message<'_>) -> Option<Notice> {
    let (text, file) = calendar_text(msg)?;
    Some(read(text.as_bytes(), file))
}

fn calendar_text(msg: &Message<'_>) -> Option<(String, Option<u32>)> {
    // The file first: that is what the reader can save, and what the letter's list of files has.
    for (at, &id) in msg.attachments.iter().enumerate() {
        let Some(part) = msg.parts.get(id as usize) else {
            continue;
        };
        if calendar_part(part) == Some(true)
            && let Some(text) = text_of(part)
        {
            return Some((text, Some(at as u32)));
        }
    }
    // A calendar that is one of the letter's alternative forms is no file of it.
    for part in &msg.parts {
        if calendar_part(part) == Some(false)
            && let Some(text) = text_of(part)
        {
            return Some((text, None));
        }
    }
    None
}

/// The calendar of a whole letter, for the earlier letter of a conversation that holds the same
/// meeting.
pub fn from_message(raw: &[u8]) -> Option<Notice> {
    let msg = MessageParser::default().parse(raw)?;
    of_message(&msg)
}

/// The method of a letter's calendar and the meeting it is about as a whole: a single meeting or a
/// series. A letter about one occurrence only (`RECURRENCE-ID`) has none, though it carries the
/// series' `UID`.
pub fn series(raw: &[u8]) -> Option<(Method, Meeting)> {
    let msg = MessageParser::default().parse(raw)?;
    let (text, _) = calendar_text(&msg)?;
    let lines = logical_lines(text.as_bytes());
    let walk = walk(&lines);
    let series = walk
        .meetings
        .iter()
        .filter(|props| !props.iter().any(|line| line.name.eq_ignore_ascii_case("RECURRENCE-ID")))
        .find_map(|props| meeting_of(props, &walk.zones))?;
    Some((walk.method, series))
}

/// The method of [`series`] and the `UID` of its meeting.
pub fn series_uid(raw: &[u8]) -> Option<(Method, String)> {
    let (method, meeting) = series(raw)?;
    Some((method, meeting.uid?))
}

/// Whether the part is a calendar of the letter, and whether it came as a file of it — a name
/// or a disposition to save it — rather than as one of the letter's alternative forms.
pub(crate) fn calendar_part(part: &MessagePart<'_>) -> Option<bool> {
    let calendar = part.content_type().is_some_and(|ct| {
        let subtype = ct.subtype().unwrap_or_default();
        (ct.ctype().eq_ignore_ascii_case("text") && subtype.eq_ignore_ascii_case("calendar"))
            || (ct.ctype().eq_ignore_ascii_case("application") && subtype.eq_ignore_ascii_case("ics"))
    }) || part
        .attachment_name()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".ics"));
    if !calendar {
        return None;
    }
    let named = part.attachment_name().is_some();
    let attached = part.content_disposition().is_some_and(|d| d.is_attachment());
    Some(named || attached)
}

fn text_of(part: &MessagePart<'_>) -> Option<String> {
    part.text_contents()
        .map(str::to_owned)
        .or_else(|| Some(String::from_utf8_lossy(part.contents()).into_owned()))
}

fn method(value: &str) -> Method {
    match value.to_ascii_uppercase().as_str() {
        "REQUEST" => Method::Request,
        "REPLY" => Method::Reply,
        "CANCEL" => Method::Cancel,
        "PUBLISH" => Method::Publish,
        _ => Method::Other,
    }
}

/// The lines of the file as RFC 5545 means them: a line that starts with a space or a tab
/// continues the one before, and the two are one line whose bytes are joined before anything
/// reads them as text. A fold may part a letter's UTF-8 bytes or an escape (`\` and `n`), so
/// joining the bytes first is what keeps them whole.
fn logical_lines(raw: &[u8]) -> Vec<String> {
    let mut joined: Vec<Vec<u8>> = Vec::new();
    for physical in raw.split(|&b| b == b'\n') {
        let line = physical.strip_suffix(b"\r").unwrap_or(physical);
        match (line.first(), joined.last_mut()) {
            (Some(b' ' | b'\t'), Some(previous)) => previous.extend_from_slice(&line[1..]),
            _ => joined.push(line.to_vec()),
        }
    }
    joined
        .into_iter()
        .map(|line| String::from_utf8_lossy(&line).into_owned())
        .collect()
}

/// One `NAME;PARAM=VALUE:value` line: the name, its parameters and the value, still escaped.
struct Line<'a> {
    name: &'a str,
    params: Vec<(&'a str, String)>,
    value: &'a str,
}

impl<'a> Line<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let (head, value) = split_once(text, ':')?;
        let mut parts = split(head, ';');
        let name = parts.next()?.trim();
        if name.is_empty() {
            return None;
        }
        let params = parts
            .filter_map(|part| {
                let (key, value) = split_once(part, '=')?;
                Some((key.trim(), unquote(value.trim())))
            })
            .collect();
        Some(Self { name, params, value })
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }
}

/// Splits at the first `at` that is not inside a quoted parameter value.
fn split_once(text: &str, at: char) -> Option<(&str, &str)> {
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            c if c == at && !quoted => return Some((&text[..i], &text[i + c.len_utf8()..])),
            _ => {}
        }
    }
    None
}

/// The parts of `text` between `at`s that are not inside quotes.
fn split(text: &str, at: char) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (head, tail) = split_once(rest, at).unwrap_or((rest, ""));
        rest = tail;
        Some(head)
    })
}

fn unquote(value: &str) -> String {
    value.trim_matches('"').to_owned()
}

/// The value of a property as RFC 5545 escapes it: `\,`, `\;` and `\n` are characters of the
/// text, not parts of it.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(next) => out.push(next),
            None => out.push('\\'),
        }
    }
    out
}

// The words a client writes before the name of a cancelled meeting, in English and in Russian.
const CANCELLED_WORDS: [&str; 3] = ["canceled:", "cancelled:", "отменено:"];

// The other words a client writes before the name in a letter and in `SUMMARY`.
const LETTER_WORDS: [&str; 11] = [
    "updated:",
    "accepted:",
    "declined:",
    "tentative:",
    "re:",
    "fw:",
    "fwd:",
    "обновлено:",
    "принято:",
    "отклонено:",
    "под вопросом:",
];

/// The name of the meeting of a letter or a calendar file, without the words the sender's client
/// wrote in front of it, in any case: Exchange puts «Canceled:» and «Updated:» into `SUMMARY` and
/// into the letter's subject, and a Russian Outlook writes «Отменено:» and «Обновлено:». A name
/// of such words alone stays as written.
pub fn title(value: &str) -> String {
    without_words(value, &[&CANCELLED_WORDS, &LETTER_WORDS])
}

/// The name of an Exchange calendar item. Exchange writes only a cancellation into the item's own
/// subject, so any other word there is the organizer's and stays.
pub fn item_title(subject: &str) -> String {
    without_words(subject, &[&CANCELLED_WORDS])
}

fn without_words(value: &str, lists: &[&[&str]]) -> String {
    let whole = value.trim();
    let mut text = whole;
    while let Some(rest) = lists
        .iter()
        .flat_map(|words| words.iter())
        .find_map(|word| after_word(text, word))
    {
        text = rest.trim_start();
    }
    if text.is_empty() { whole } else { text }.to_owned()
}

// The text after `word` when it starts with it, compared letter by letter in lower case: a
// lowered text may differ in length, so its offsets would not be the text's.
fn after_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let mut chars = text.chars();
    for expected in word.chars() {
        let c = chars.next()?;
        if !c.to_lowercase().eq(expected.to_lowercase()) {
            return None;
        }
    }
    Some(chars.as_str())
}

/// A `VTIMEZONE` of the file: what daylight saving does to the meeting's own zone there.
#[derive(Debug, Default, Clone)]
struct Zone {
    id: String,
    observances: Vec<Observance>,
}

/// One `STANDARD` or `DAYLIGHT` block of a `VTIMEZONE`: an offset and when the zone changes into
/// it, by a yearly rule or on the days `RDATE` lists. Times are the zone's local ones.
#[derive(Debug, Clone)]
struct Observance {
    offset_from: Option<i32>,
    offset_to: Option<i32>,
    // `DTSTART`: the first change, before which the block is not in force.
    start: Option<NaiveDateTime>,
    rule: bool,
    by_month: Option<u32>,
    by_day: Option<(i8, u8)>,
    by_month_day: Option<u32>,
    // `UNTIL` of the rule: the last change by it, and whether it is written in UTC.
    until: Option<(NaiveDateTime, bool)>,
    dates: Vec<NaiveDateTime>,
}

impl Observance {
    fn new() -> Self {
        Self {
            offset_from: None,
            offset_to: None,
            start: None,
            rule: false,
            by_month: None,
            by_day: None,
            by_month_day: None,
            until: None,
            dates: Vec::new(),
        }
    }

    fn prop(&mut self, line: &Line<'_>) {
        let value = line.value.trim();
        match line.name.to_ascii_uppercase().as_str() {
            "RRULE" => {
                self.rule = true;
                for (key, value) in rule_parts(value) {
                    match key.as_str() {
                        "BYMONTH" => self.by_month = value.parse().ok(),
                        "BYMONTHDAY" => self.by_month_day = value.parse().ok(),
                        "BYDAY" => self.by_day = by_day(&value),
                        "UNTIL" => {
                            self.until = date_time(&value).map(|until| (until, value.ends_with(['Z', 'z'])));
                        }
                        _ => {}
                    }
                }
            }
            "TZOFFSETFROM" => self.offset_from = offset(&unescape(value)),
            "TZOFFSETTO" => self.offset_to = offset(&unescape(value)),
            "DTSTART" => self.start = date_time(value),
            "RDATE" => self.dates.extend(value.split(',').filter_map(date_time)),
            _ => {}
        }
    }

    // The changes into this block's offset from the year before `year` to the year after it, and
    // around the end of a rule that ended earlier; a block without a rule changes the zone only on
    // its own days, whatever the year.
    fn changes(&self, year: i32) -> Vec<NaiveDateTime> {
        if !self.rule {
            return self.start.iter().chain(&self.dates).copied().collect();
        }
        let time = self.start.map_or(NaiveTime::MIN, |start| start.time());
        let shift = TimeDelta::seconds(i64::from(self.offset_from.unwrap_or(0)));
        // A rule that ended years ago still made the zone's last change by it.
        let ended = self.until.map_or(year, |(until, _)| year.min(until.year()));
        let mut years: Vec<i32> = (year - 1..=year + 1).chain(ended - 1..=ended + 1).collect();
        years.sort_unstable();
        years.dedup();
        years
            .into_iter()
            .filter_map(|year| {
                let (month, day) = self.transition(year)?;
                Some(NaiveDate::from_ymd_opt(year, month, day)?.and_time(time))
            })
            .filter(|change| self.start.is_none_or(|start| *change >= start))
            .filter(|change| {
                self.until.is_none_or(|(until, utc)| {
                    let at = if utc { *change - shift } else { *change };
                    at <= until
                })
            })
            .collect()
    }

    /// The day of `year` the zone changes on, when the rule says it in the way the card reads.
    fn transition(&self, year: i32) -> Option<(u32, u32)> {
        let month = self.by_month?;
        if let Some(day) = self.by_month_day {
            return Some((month, day));
        }
        let (ordinal, weekday) = self.by_day?;
        nth_weekday(year, month, weekday, ordinal)
    }

    fn offset(&self) -> Option<i32> {
        self.offset_to
    }
}

// `20261105`, `20261105T090000` and `20261105T060000Z` as a date and a wall clock, the zone aside.
fn date_time(value: &str) -> Option<NaiveDateTime> {
    let value = value.trim();
    let digits = |from: usize, to: usize| value.get(from..to)?.parse::<u32>().ok();
    let date = NaiveDate::from_ymd_opt(i32::try_from(digits(0, 4)?).ok()?, digits(4, 6)?, digits(6, 8)?)?;
    if value.len() == 8 {
        return Some(date.and_time(NaiveTime::MIN));
    }
    if value.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    date.and_hms_opt(digits(9, 11)?, digits(11, 13)?, digits(13, 15)?)
}

/// `+0300` and `-0430` as seconds east of UTC.
fn offset(value: &str) -> Option<i32> {
    let text = value.trim().trim_start_matches("GMT").trim_matches('"');
    let (sign, rest) = match text.strip_prefix('+') {
        Some(rest) => (1, rest),
        None => (-1, text.strip_prefix('-')?),
    };
    // The text comes from the letter: a cut inside a letter outside ASCII is no number.
    let number = |from: usize, to: usize| rest.get(from..to)?.parse::<i32>().ok();
    let (hours, minutes) = match rest.len() {
        4 | 6 => (number(0, 2)?, number(2, 4)?),
        _ => return None,
    };
    Some(sign * (hours * 3600 + minutes * 60))
}

/// The day of a month that falls on `weekday` (1 is Monday) for the `ordinal`th time: 2 is the
/// second one, -1 the last.
fn nth_weekday(year: i32, month: u32, weekday: u8, ordinal: i8) -> Option<(u32, u32)> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let target = chrono::Weekday::try_from(weekday.saturating_sub(1)).ok()?;
    let shift =
        (i64::from(target.num_days_from_monday()) - i64::from(first.weekday().num_days_from_monday())).rem_euclid(7);
    let first_day = 1 + shift as u32;
    let days = days_in_month(year, month)?;
    // An ordinal of 0 names no single day.
    let weeks = u32::from(ordinal.unsigned_abs()).checked_sub(1)? * 7;
    let day = if ordinal > 0 {
        first_day + weeks
    } else {
        (days - (days - first_day) % 7).checked_sub(weeks)?
    };
    (1..=days).contains(&day).then_some((month, day))
}

fn days_in_month(year: i32, month: u32) -> Option<u32> {
    let (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    Some((first - chrono::Days::new(1)).day())
}

/// `FREQ=WEEKLY;BYDAY=TU` as its parts of upper case names and their values.
fn rule_parts(value: &str) -> Vec<(String, String)> {
    value
        .split(';')
        .filter_map(|part| {
            let (key, value) = part.split_once('=')?;
            Some((key.trim().to_ascii_uppercase(), value.trim().to_owned()))
        })
        .collect()
}

/// `TU` and `-1SU` as a day of the week (1 is Monday) and, when the file gives one, its ordinal.
fn by_day(value: &str) -> Option<(i8, u8)> {
    let name = value.trim();
    let split = name.len().checked_sub(2)?;
    // `get` and not an index: a cut inside a letter outside ASCII is no day.
    let (number, letters) = (name.get(..split)?, name.get(split..)?);
    let days = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
    let at = days.iter().position(|d| d.eq_ignore_ascii_case(letters))?;
    let ordinal = number.parse().unwrap_or(0);
    Some((ordinal, at as u8 + 1))
}

fn repeat(value: &str) -> Option<Repeat> {
    let mut repeat = Repeat {
        freq: Frequency::Other,
        interval: 1,
        days: Vec::new(),
        month_day: None,
    };
    for (key, value) in rule_parts(value) {
        match key.as_str() {
            "FREQ" => {
                repeat.freq = match value.to_ascii_uppercase().as_str() {
                    "DAILY" => Frequency::Daily,
                    "WEEKLY" => Frequency::Weekly,
                    "MONTHLY" => Frequency::Monthly,
                    "YEARLY" => Frequency::Yearly,
                    _ => Frequency::Other,
                }
            }
            "INTERVAL" => repeat.interval = value.parse().unwrap_or(1).max(1),
            "BYMONTHDAY" => repeat.month_day = value.parse().ok(),
            "BYDAY" => repeat.days = value.split(',').filter_map(|d| by_day(d).map(|(_, day)| day)).collect(),
            _ => {}
        }
    }
    Some(repeat)
}

/// The wall clock a `DTSTART`, `DTEND` or `DTSTAMP`-like property holds.
fn wall(line: &Line<'_>, zones: &[Zone]) -> Option<Wall> {
    let value = line.value.trim();
    let digits = |from: usize, to: usize| value.get(from..to)?.parse::<u32>().ok();
    let year = i32::try_from(digits(0, 4)?).ok()?;
    let month = digits(4, 6)?;
    let day = digits(6, 8)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let all_day = value.len() == 8;
    let (hour, minute) = if all_day {
        (0, 0)
    } else {
        if value.as_bytes().get(8).is_none_or(|b| *b != b'T') {
            return None;
        }
        (digits(9, 11)?, digits(11, 13)?)
    };
    let mut wall = Wall {
        year,
        month,
        day,
        hour,
        minute,
        all_day,
        zone: None,
        offset: None,
    };
    if value.len() > 15 && value.as_bytes().get(15) == Some(&b'Z') {
        wall.zone = Some("UTC".to_owned());
        wall.offset = Some(0);
        return Some(wall);
    }
    let Some(tzid) = line.param("TZID") else {
        return Some(wall);
    };
    let tzid = unescape(tzid);
    wall.zone = zone_name(&tzid);
    wall.offset = zones
        .iter()
        .find(|zone| zone.id.eq_ignore_ascii_case(&tzid))
        .and_then(|zone| zone_offset(zone, &wall));
    Some(wall)
}

/// The IANA name a `TZID` stands for: itself when it is one, else the name Windows gives it.
fn zone_name(tzid: &str) -> Option<String> {
    let name = tzid.trim();
    if name.is_empty() {
        return None;
    }
    if name.eq_ignore_ascii_case("UTC") || name.eq_ignore_ascii_case("GMT") || name.eq_ignore_ascii_case("Z") {
        return Some("UTC".to_owned());
    }
    if let Some(iana) = windows_zones::iana(name) {
        return Some(iana.to_owned());
    }
    Some(name.to_owned())
}

/// The offset the file's own `VTIMEZONE` puts this zone into at the meeting's wall clock.
fn zone_offset(zone: &Zone, at: &Wall) -> Option<i32> {
    let offsets: Vec<i32> = zone.observances.iter().filter_map(Observance::offset).collect();
    let first = *offsets.first()?;
    if offsets.iter().all(|o| *o == first) {
        return Some(first);
    }
    let moment = NaiveDate::from_ymd_opt(at.year, at.month, at.day)?.and_hms_opt(at.hour, at.minute, 0)?;
    // The last change before the meeting sets the offset. Before the first change the file knows,
    // the zone is in the offset that change starts from.
    let mut last: Option<(NaiveDateTime, i32)> = None;
    let mut next: Option<(NaiveDateTime, i32)> = None;
    for observance in &zone.observances {
        let Some(to) = observance.offset() else {
            continue;
        };
        for change in observance.changes(at.year) {
            if change <= moment {
                if last.is_none_or(|(at, _)| change > at) {
                    last = Some((change, to));
                }
            } else if next.is_none_or(|(at, _)| change < at) {
                next = Some((change, observance.offset_from.unwrap_or(to)));
            }
        }
    }
    last.or(next).map(|(_, offset)| offset)
}

/// The meeting of one `VEVENT`, when it has a start the card can show.
fn meeting_of(props: &[Line<'_>], zones: &[Zone]) -> Option<Meeting> {
    let get = |name: &str| props.iter().find(|line| line.name.eq_ignore_ascii_case(name));
    let text = |line: &Line<'_>| unescape(line.value).trim().to_owned();
    let start = get("DTSTART").and_then(|line| wall(line, zones))?;
    let end = get("DTEND").and_then(|line| wall(line, zones));
    let all_day = start.all_day
        || get("X-MICROSOFT-CDO-ALLDAYEVENT").is_some_and(|line| line.value.trim().eq_ignore_ascii_case("TRUE"));
    // Whole: a link may stand past what the card keeps.
    let notes = get("DESCRIPTION").map(|line| plain(&unescape(line.value)).into_owned());
    let location = get("LOCATION").map(text).filter(|place| !place.is_empty());
    // `URL` is often the event's page, not its call, so it counts only as a text does.
    let online: Vec<String> = [
        "X-MICROSOFT-SKYPETEAMSMEETINGURL",
        "X-MICROSOFT-ONLINEMEETINGCONFLINK",
        "X-GOOGLE-CONFERENCE",
        "CONFERENCE",
    ]
    .iter()
    .flat_map(|name| props.iter().filter(|line| line.name.eq_ignore_ascii_case(name)))
    .map(text)
    .collect();
    let url = get("URL").map(text);
    let link = meeting_link(
        online.iter().map(String::as_str),
        [location.as_deref(), url.as_deref(), notes.as_deref()]
            .into_iter()
            .flatten(),
    );
    Some(Meeting {
        uid: get("UID").map(text).filter(|uid| !uid.is_empty()),
        sequence: get("SEQUENCE")
            .and_then(|line| line.value.trim().parse().ok())
            .unwrap_or(0),
        title: get("SUMMARY").map(|line| title(&text(line))).unwrap_or_default(),
        cancelled: get("STATUS").is_some_and(|line| line.value.trim().eq_ignore_ascii_case("CANCELLED")),
        start,
        end,
        all_day,
        location,
        link,
        organizer: get("ORGANIZER").map(|line| party(line, line.param("CN"))),
        attendees: props
            .iter()
            .filter(|line| line.name.eq_ignore_ascii_case("ATTENDEE"))
            .map(|line| {
                let role = line.param("ROLE").map(role);
                let status = line.param("PARTSTAT").map(participation);
                let party = party(line, line.param("CN"));
                Attendee {
                    name: party.name,
                    email: party.email,
                    role,
                    status,
                }
            })
            .collect(),
        repeat: get("RRULE").and_then(|line| repeat(line.value)),
        description: notes.as_deref().and_then(description),
    })
}

fn entry_of(props: &[Line<'_>], zones: &[Zone]) -> Option<Entry> {
    let meeting = meeting_of(props, zones)?;
    let get = |name: &str| props.iter().find(|line| line.name.eq_ignore_ascii_case(name));
    let raw = |name: &str| {
        get(name)
            .map(|line| line.value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    // One `EXDATE` or `RDATE` line may list several times, all in the zone of its `TZID`.
    let listed = |name: &str| -> Vec<Wall> {
        props
            .iter()
            .filter(|line| line.name.eq_ignore_ascii_case(name))
            .flat_map(|line| {
                line.value.split(',').filter_map(|value| {
                    let one = Line {
                        name: line.name,
                        params: line.params.clone(),
                        value,
                    };
                    wall(&one, zones)
                })
            })
            .collect()
    };
    let zone = get("DTSTART")
        .and_then(|line| line.param("TZID"))
        .map(unescape)
        .and_then(|tzid| zones.iter().find(|zone| zone.id.eq_ignore_ascii_case(&tzid)))
        .cloned();
    Some(Entry {
        meeting,
        rule: raw("RRULE"),
        recurrence_id: get("RECURRENCE-ID").and_then(|line| wall(line, zones)),
        except: listed("EXDATE"),
        added: listed("RDATE"),
        duration: raw("DURATION"),
        sequence: raw("SEQUENCE").and_then(|value| value.parse().ok()),
        zone,
    })
}

/// The person a `ORGANIZER` or `ATTENDEE` line names: the `CN` when the file gives one.
fn party(line: &Line<'_>, name: Option<&str>) -> Party {
    let address = unescape(line.value);
    let email = address
        .trim()
        .strip_prefix("mailto:")
        .or_else(|| address.trim().strip_prefix("MAILTO:"))
        .unwrap_or(address.trim())
        .to_owned();
    Party {
        name: name.map(unescape).unwrap_or_default().trim().to_owned(),
        email,
    }
}

fn role(value: &str) -> Role {
    match value.trim().to_ascii_uppercase().as_str() {
        "CHAIR" => Role::Chair,
        "REQ-PARTICIPANT" => Role::Required,
        "OPT-PARTICIPANT" => Role::Optional,
        "NON-PARTICIPANT" => Role::NonParticipant,
        _ => Role::Other,
    }
}

fn participation(value: &str) -> Participation {
    match value.trim().to_ascii_uppercase().as_str() {
        "ACCEPTED" => Participation::Accepted,
        "DECLINED" => Participation::Declined,
        "TENTATIVE" => Participation::Tentative,
        "NEEDS-ACTION" => Participation::NeedsAction,
        "DELEGATED" => Participation::Delegated,
        _ => Participation::Other,
    }
}

// The video services whose links «Подключиться» opens. A link in a meeting's place or text counts
// only on one of these hosts: the agenda may link a wiki page or a document first. `*.` stands
// for any subdomain, and the name itself is then not one: `ktalk.ru` is the service's own site.
const VIDEO_SERVICES: [&str; 17] = [
    "teams.microsoft.com",
    "teams.live.com",
    "teams.cloud.microsoft",
    "zoom.us",
    "*.zoom.us",
    "*.zoomgov.com",
    "meet.google.com",
    "telemost.yandex.ru",
    "telemost.360.yandex.ru",
    "*.ktalk.ru",
    "meet.jit.si",
    "jazz.sber.ru",
    // SberJazz under its newer name.
    "salutejazz.ru",
    "*.mts-link.ru",
    "dion.vc",
    "*.webex.com",
    "join.skype.com",
];

// A Teams link may lead to a channel or a chat; only these paths lead to a meeting.
const TEAMS_HOSTS: [&str; 3] = ["teams.microsoft.com", "teams.live.com", "teams.cloud.microsoft"];
const TEAMS_MEETINGS: [&str; 2] = ["/l/meetup-join/", "/meet/"];

// Characters of a description kept: a body may be a whole letter pasted into the meeting.
const DESCRIPTION_CHARS: usize = 16_000;

/// The notes of a meeting as a card shows them: trimmed, lines ended by `\n`, none when empty,
/// and cut with `…` after 16 000 characters.
pub fn description(text: &str) -> Option<String> {
    let text = text.trim().replace("\r\n", "\n");
    if text.is_empty() {
        return None;
    }
    Some(match text.char_indices().nth(DESCRIPTION_CHARS) {
        Some((at, _)) => format!("{}…", text.get(..at).unwrap_or_default()),
        None => text,
    })
}

// Google writes a description as HTML. A text with `<br>`, a closing tag or an entity is taken
// for it: a plain one may hold `<https://…>` or `<name@host>`, but hardly `</b>` or `&amp;`.
fn is_html(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let entity = ["&amp;", "&lt;", "&gt;", "&nbsp;", "&quot;", "&#"]
        .iter()
        .any(|entity| lower.contains(entity));
    entity
        || lower.match_indices('<').any(|(at, _)| {
            let tag = lower.get(at + 1..).unwrap_or_default();
            let br = tag
                .strip_prefix("br")
                .is_some_and(|rest| rest.starts_with(['>', '/', ' ']));
            let closing = tag
                .strip_prefix('/')
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic()));
            br || closing
        })
}

// The text of a description written as HTML: a block or `<br>` ends a line, and a link keeps its
// address, which may be the way into the call. Google appends the block of its call to the HTML
// as text with `\n`, so a line end among words ends a line too.
fn plain(text: &str) -> Cow<'_, str> {
    if !is_html(text) {
        return Cow::Borrowed(text);
    }
    let words = plain_text(&text_lines(&anchors(&bracketed(text))));
    let mut lines = Vec::new();
    let mut empty = 0;
    for line in words.lines() {
        // A line end between two tags is a space to HTML, so a line may start with one. A
        // no-break space indents the line, but one alone leaves it empty.
        let line = if line.trim().is_empty() { "" } else { line.trim_ascii() };
        empty = if line.is_empty() { empty + 1 } else { 0 };
        if empty <= 2 {
            lines.push(line);
        }
    }
    Cow::Owned(lines.join("\n"))
}

// Each `<` that opens no tag as `&lt;`, so that `<https://…>`, `<tel:…>` and `<name@host>` stay
// text. A tag opens with `<!`, `<?`, or `<`, an optional `/` and a name of ASCII letters, digits
// and `-` that starts with a letter and ends at white space, `/` or `>`. A `>` alone is text to
// HTML already.
fn bracketed(html: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut at = 0;
    for (open, _) in html.match_indices('<') {
        if opens_tag(html.get(open + 1..).unwrap_or_default()) {
            continue;
        }
        out.push_str(html.get(at..open).unwrap_or_default());
        out.push_str("&lt;");
        at = open + 1;
    }
    if out.is_empty() {
        return Cow::Borrowed(html);
    }
    out.push_str(html.get(at..).unwrap_or_default());
    Cow::Owned(out)
}

// `after` is the text after the `<`.
fn opens_tag(after: &str) -> bool {
    if after.starts_with(['!', '?']) {
        return true;
    }
    let named = after.strip_prefix('/').unwrap_or(after);
    named.starts_with(|c: char| c.is_ascii_alphabetic())
        && named
            .trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-')
            .starts_with(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'))
}

// Each line end among words as `<br>`. White space alone between two tags is the HTML's own,
// and so is the first line end of words where `plain_text` has just ended a line. After
// `bracketed` each `<` opens a tag, which runs up to `>`, or a comment up to `-->`.
fn text_lines(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let (mut at, mut from) = (0, 0);
    // As in `plain_text`, the text starts a line.
    let mut line_start = true;
    // A mark not found once is not further on either.
    let (mut no_end, mut no_comment_end) = (false, false);
    while let Some(open) = html.get(from..).and_then(|rest| rest.find('<')).map(|i| from + i) {
        from = open + 1;
        let rest = html.get(from..).unwrap_or_default();
        let comment = rest.starts_with("!--");
        let (mark, missing) = match comment {
            true => ("-->", &mut no_comment_end),
            false => (">", &mut no_end),
        };
        let found = if *missing { None } else { rest.find(mark) };
        let Some(end) = found else {
            *missing = true;
            continue;
        };
        let close = from + end + mark.len();
        line_start &= !push_words(&mut out, html.get(at..open).unwrap_or_default(), line_start);
        out.push_str(html.get(open..close).unwrap_or_default());
        line_start |= !comment && ends_line(rest);
        (at, from) = (close, close);
    }
    push_words(&mut out, html.get(at..).unwrap_or_default(), line_start);
    out
}

// `words` with their line ends as `<br>`. At the start of a line the first line end goes, with
// the spaces before it. White space alone is pushed as it is and gives false.
fn push_words(out: &mut String, words: &str, line_start: bool) -> bool {
    if words.trim().is_empty() {
        out.push_str(words);
        return false;
    }
    let rest = words.trim_start_matches([' ', '\t']);
    let words = match line_start {
        true => rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .unwrap_or(words),
        false => words,
    };
    out.push_str(&words.replace("\r\n", "<br>").replace('\n', "<br>"));
    true
}

// `plain_text` ends a line at `<br>` and at a block, opening or closing, and names a tag by its
// ASCII letters and digits. `after` is the text after the `<`.
fn ends_line(after: &str) -> bool {
    let named = after.strip_prefix('/').unwrap_or(after);
    let name = named
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    name.eq_ignore_ascii_case("br") || BLOCKS.iter().any(|block| block.eq_ignore_ascii_case(name))
}

// `<a href="X">T</a>` as `T (X)`, or as `X` when `T` says the same.
fn anchors(html: &str) -> String {
    // ASCII lower case keeps every byte where it was, so an offset in it is one in `html`.
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    while let Some(open) = anchor_at(&lower, at) {
        let Some(head_end) = lower.get(open..).and_then(|rest| rest.find('>')).map(|i| open + i) else {
            break;
        };
        let Some(close) = lower
            .get(head_end..)
            .and_then(|rest| rest.find("</a>"))
            .map(|i| head_end + i)
        else {
            break;
        };
        let inner = html.get(head_end + 1..close).unwrap_or_default();
        out.push_str(html.get(at..open).unwrap_or_default());
        // A `<` of the address could open a tag in the HTML `plain_text` reads. Its `&` stays: the
        // attribute is HTML already.
        let href = html
            .get(open..head_end)
            .and_then(|tag| tag_attribute(tag, "href"))
            .map(|href| href.replace('<', "&lt;"));
        match href {
            Some(href) if plain_text(inner).trim() == plain_text(&href).trim() => out.push_str(&href),
            Some(href) => {
                out.push_str(inner);
                out.push_str(" (");
                out.push_str(&href);
                out.push(')');
            }
            None => out.push_str(inner),
        }
        at = close + "</a>".len();
    }
    out.push_str(html.get(at..).unwrap_or_default());
    out
}

// Where the next `<a` tag starts: `<abbr>` and `<area>` are other tags.
fn anchor_at(lower: &str, mut from: usize) -> Option<usize> {
    loop {
        let open = from + lower.get(from..)?.find("<a")?;
        let next = lower.get(open + 2..)?;
        if next.starts_with(|c: char| c.is_ascii_whitespace() || c == '>') {
            return Some(open);
        }
        from = open + 2;
    }
}

/// The way into the meeting's call, which «Подключиться» opens. `online` are the values of the
/// properties that name it, and the first web address there is taken whatever its host. Else
/// the first link to a known video service in `texts` is taken, the earlier text first: a
/// meeting's place, then its description.
pub fn meeting_link<'a>(
    online: impl IntoIterator<Item = &'a str>,
    texts: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    online
        .into_iter()
        .map(str::trim)
        .find(|value| scheme_end(value).is_some())
        .or_else(|| texts.into_iter().find_map(|text| links(text).find(|link| video(link))))
        .map(str::to_owned)
}

// The length of the `http://` or `https://` the value starts with, in any case.
fn scheme_end(value: &str) -> Option<usize> {
    ["http://", "https://"].into_iter().find_map(|scheme| {
        value
            .get(..scheme.len())
            .filter(|head| head.eq_ignore_ascii_case(scheme))
            .map(|_| scheme.len())
    })
}

// The web addresses of a text, in order. One ends at a space, a quote or a bracket, and the
// punctuation after it is not part of it.
fn links(text: &str) -> impl Iterator<Item = &str> {
    // ASCII lower case keeps every byte where it was, so an offset in it is one in `text`.
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    std::iter::from_fn(move || {
        loop {
            let at = from + lower.get(from..)?.find("http")?;
            let tail = text.get(at..)?;
            if scheme_end(tail).is_none() {
                from = at + "http".len();
                continue;
            }
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '(' | ')' | '«' | '»'))
                .unwrap_or(tail.len());
            from = at + end;
            return tail
                .get(..end)
                .map(|link| link.trim_end_matches(['.', ',', ';', ':', '!', '?', ']', '}', '*', '\'']));
        }
    })
}

// Whether the link's host is one of `VIDEO_SERVICES`, on a Teams host with the path of a meeting.
// The user and the port before and after the host are not part of it.
fn video(link: &str) -> bool {
    let Some(after) = scheme_end(link).and_then(|end| link.get(end..)) else {
        return false;
    };
    let authority = after.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let path = after.get(authority.len()..).unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().trim_end_matches('.');
    let host = host.to_ascii_lowercase();
    let known = VIDEO_SERVICES.iter().any(|known| match known.strip_prefix("*.") {
        Some(domain) => host
            .strip_suffix(domain)
            .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.')),
        None => host == *known,
    });
    let meeting = || {
        TEAMS_MEETINGS.iter().any(|prefix| {
            path.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        })
    };
    known && (!TEAMS_HOSTS.contains(&host.as_str()) || meeting())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRLF: &[u8] = b"\r\n";
    const LF: &[u8] = b"\n";

    fn push(raw: &mut Vec<u8>, line: &str, eol: &[u8]) {
        raw.extend_from_slice(line.as_bytes());
        raw.extend_from_slice(eol);
    }

    /// A line parted in two by RFC 5545's fold, at the byte `at`: the reader must join the bytes
    /// before it decodes them, because the cut may fall inside a letter.
    fn push_folded(raw: &mut Vec<u8>, line: &str, at: usize, eol: &[u8]) {
        raw.extend_from_slice(line.as_bytes().get(..at).unwrap_or_default());
        raw.extend_from_slice(CRLF);
        raw.push(b' ');
        raw.extend_from_slice(line.as_bytes().get(at..).unwrap_or_default());
        raw.extend_from_slice(eol);
    }

    /// The invitation of the tests: the shape Exchange sends, with every awkwardness of it —
    /// CRLF and bare LF, folds inside a letter and inside an escape, parameters in quotes and
    /// without, a Windows zone name with its `VTIMEZONE`, and no empty line at the end.
    fn invitation() -> Vec<u8> {
        let mut raw = Vec::new();
        push(&mut raw, "BEGIN:VCALENDAR", CRLF);
        push(&mut raw, "METHOD:REQUEST", CRLF);
        push(&mut raw, "PRODID:-//Example Org//Example Mailer 1.0//EN", LF);
        push(&mut raw, "VERSION:2.0", CRLF);
        push(&mut raw, "BEGIN:VTIMEZONE", CRLF);
        push(&mut raw, "TZID:Russian Standard Time", CRLF);
        push(&mut raw, "BEGIN:STANDARD", CRLF);
        push(&mut raw, "DTSTART:16010101T000000", CRLF);
        push(&mut raw, "TZOFFSETFROM:+0300", CRLF);
        push(&mut raw, "TZOFFSETTO:+0300", CRLF);
        push(&mut raw, "END:STANDARD", CRLF);
        push(&mut raw, "BEGIN:DAYLIGHT", CRLF);
        push(&mut raw, "DTSTART:16010101T000000", CRLF);
        push(&mut raw, "TZOFFSETFROM:+0300", CRLF);
        push(&mut raw, "TZOFFSETTO:+0300", CRLF);
        push(&mut raw, "END:DAYLIGHT", CRLF);
        push(&mut raw, "END:VTIMEZONE", CRLF);
        push(&mut raw, "BEGIN:VEVENT", CRLF);
        // The name of the organizer is cut inside a Cyrillic letter.
        let organizer = "ORGANIZER;CN=Марина Ковалёва:MAILTO:marina@example.org";
        let inside = organizer.char_indices().map(|(i, _)| i).find(|i| *i > 20).unwrap_or(21) + 1;
        push_folded(&mut raw, organizer, inside, CRLF);
        // One of those invited has a comma in the name: the parameter is quoted because of it.
        push_folded(
            &mut raw,
            "ATTENDEE;ROLE=OPT-PARTICIPANT;PARTSTAT=ACCEPTED;RSVP=TRUE;CN=\"Иванов, Пётр\":MAILTO:petr@example.org",
            62,
            CRLF,
        );
        push_folded(
            &mut raw,
            "ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=Ольга Тестова:MAILTO:olga@example.org",
            70,
            LF,
        );
        // The escape `\n` is parted by the fold: `\` ends one line, `n` starts the next.
        let description = "DESCRIPTION;LANGUAGE=ru-RU:Повестка:\\nПервое\\, второе\\; третье\\nПодключиться: https://telemost.yandex.ru/j/12345678";
        let at = description.find("\\nПервое").unwrap_or(20) + 1;
        push_folded(&mut raw, description, at, CRLF);
        push_folded(
            &mut raw,
            "UID:040000008200E00074C5B7101A82E0080000-7A1B-4C2D-9E3F-EXAMPLE-0001",
            60,
            CRLF,
        );
        push_folded(
            &mut raw,
            "SUMMARY;LANGUAGE=ru-RU:Canceled: Заседание рабочей группы: отчётность, заявки",
            74,
            LF,
        );
        push(&mut raw, "DTSTART;TZID=Russian Standard Time:20261106T150000", CRLF);
        push(&mut raw, "DTEND;TZID=Russian Standard Time:20261106T160000", CRLF);
        push(&mut raw, "LOCATION;LANGUAGE=ru-RU:Переговорная 4", CRLF);
        push(&mut raw, "STATUS:CONFIRMED", CRLF);
        push(&mut raw, "SEQUENCE:2", CRLF);
        push(&mut raw, "X-MICROSOFT-CDO-ALLDAYEVENT:FALSE", CRLF);
        push(&mut raw, "END:VEVENT", CRLF);
        push(&mut raw, "END:VCALENDAR", CRLF);
        while raw.last() == Some(&b'\n') || raw.last() == Some(&b'\r') {
            raw.pop();
        }
        raw
    }

    fn read_invitation() -> Notice {
        read(&invitation(), Some(0))
    }

    #[test]
    fn a_folded_invitation_reads_whole() {
        let notice = read_invitation();
        assert_eq!(notice.method, Method::Request);
        assert!(!notice.cancelled);
        assert_eq!(notice.sequence, 2);
        assert_eq!(notice.file, Some(0));
        assert_eq!(notice.problem, None);
        let [meeting] = notice.events.as_slice() else {
            panic!("one meeting expected, got {:?}", notice.events);
        };
        // The fold inside a letter and the word Exchange puts in front of the name.
        assert_eq!(meeting.title, "Заседание рабочей группы: отчётность, заявки");
        assert_eq!(meeting.start.year, 2026);
        assert_eq!((meeting.start.month, meeting.start.day), (11, 6));
        assert_eq!((meeting.start.hour, meeting.start.minute), (15, 0));
        assert_eq!((meeting.end.as_ref().map(|e| e.hour)), Some(16));
        // The Windows name is the reader's «Москва»; the file's own zone says what it is off UTC.
        assert_eq!(meeting.start.zone.as_deref(), Some("Europe/Moscow"));
        assert_eq!(meeting.start.offset, Some(3 * 3600));
        assert!(!meeting.all_day);
        assert_eq!(meeting.location.as_deref(), Some("Переговорная 4"));
        assert_eq!(meeting.link.as_deref(), Some("https://telemost.yandex.ru/j/12345678"));
        let organizer = meeting.organizer.as_ref().expect("an organizer");
        assert_eq!(organizer.name, "Марина Ковалёва");
        assert_eq!(organizer.email, "marina@example.org");
        assert_eq!(meeting.attendees.len(), 2);
        // The quoted name keeps its comma; the fold inside the name is joined.
        assert_eq!(meeting.attendees[0].name, "Иванов, Пётр");
        assert_eq!(meeting.attendees[0].email, "petr@example.org");
        assert_eq!(meeting.attendees[0].role, Some(Role::Optional));
        assert_eq!(meeting.attendees[0].status, Some(Participation::Accepted));
        assert_eq!(meeting.attendees[1].name, "Ольга Тестова");
        assert_eq!(meeting.attendees[1].role, Some(Role::Required));
        assert_eq!(meeting.attendees[1].status, Some(Participation::NeedsAction));
        // `\n` parted by a fold is a line break; `\,` and `\;` are the characters themselves.
        let description = meeting.description.as_deref().expect("a description");
        assert!(
            description.starts_with("Повестка:\nПервое, второе; третье\n"),
            "{description}"
        );
    }

    /// A calendar of one meeting, for the states the card tells apart.
    fn calendar(method: &str, body: &[&str]) -> Vec<u8> {
        let mut raw = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
        raw.push_str(&format!("METHOD:{method}\r\nBEGIN:VEVENT\r\n"));
        for line in body {
            raw.push_str(line);
            raw.push_str("\r\n");
        }
        raw.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
        raw.into_bytes()
    }

    const WHEN: [&str; 2] = [
        "DTSTART;TZID=Europe/Moscow:20261106T150000",
        "DTEND;TZID=Europe/Moscow:20261106T160000",
    ];

    fn invite(method: &str, uid: &str, organizer: &str) -> Notice {
        let uid = format!("UID:{uid}");
        let organizer = format!("ORGANIZER;CN=Boss:mailto:{organizer}");
        let mut body = vec![uid.as_str(), organizer.as_str()];
        body.extend(WHEN);
        read(&calendar(method, &body), None)
    }

    fn own() -> Vec<String> {
        vec!["Me@Example.org".to_owned()]
    }

    #[test]
    fn an_invitation_of_an_exchange_mailbox_from_someone_else_can_be_answered() {
        let notice = invite("REQUEST", "u1", "boss@example.org");
        assert!(notice.can_answer(true, &own()));
    }

    #[test]
    fn nothing_can_be_answered_outside_exchange() {
        let notice = invite("REQUEST", "u1", "boss@example.org");
        assert!(!notice.can_answer(false, &own()));
    }

    #[test]
    fn only_a_request_can_be_answered() {
        for method in ["REPLY", "CANCEL", "PUBLISH"] {
            let notice = invite(method, "u1", "boss@example.org");
            assert!(!notice.can_answer(true, &own()), "{method}");
        }
    }

    #[test]
    fn a_cancelled_meeting_cannot_be_answered() {
        let mut body = vec!["UID:u1", "STATUS:CANCELLED"];
        body.extend(WHEN);
        let notice = read(&calendar("REQUEST", &body), None);
        assert!(notice.cancelled);
        assert!(!notice.can_answer(true, &own()));
    }

    #[test]
    fn a_calendar_with_a_problem_or_no_meeting_cannot_be_answered() {
        let notice = read(b"just text", None);
        assert!(notice.problem.is_some());
        assert!(!notice.can_answer(true, &own()));
        let mut empty = invite("REQUEST", "u1", "boss@example.org");
        empty.events.clear();
        assert!(!empty.can_answer(true, &own()));
    }

    #[test]
    fn a_file_of_different_meetings_cannot_be_answered() {
        let mut notice = invite("REQUEST", "u1", "boss@example.org");
        let mut other = notice.events[0].clone();
        notice.events.push(other.clone());
        assert!(notice.can_answer(true, &own()), "one meeting twice");
        other.uid = Some("u2".into());
        notice.events.push(other);
        assert!(!notice.can_answer(true, &own()));
    }

    #[test]
    fn an_invitation_of_the_mailbox_s_own_address_cannot_be_answered() {
        let notice = invite("REQUEST", "u1", "ME@example.ORG");
        assert!(!notice.can_answer(true, &own()));
    }

    #[test]
    fn a_cancellation_is_told_by_the_method_and_by_the_status() {
        let mut body = WHEN.to_vec();
        body.extend(["SUMMARY:Встреча", "STATUS:CANCELLED", "SEQUENCE:3"]);
        let notice = read(&calendar("CANCEL", &body), None);
        assert_eq!(notice.method, Method::Cancel);
        assert!(notice.cancelled);
        assert!(notice.events[0].cancelled);

        // The same meeting cancelled in a letter sent as a request: STATUS alone says it.
        let mut body = WHEN.to_vec();
        body.extend(["SUMMARY:Встреча", "STATUS:CANCELLED"]);
        assert!(read(&calendar("REQUEST", &body), None).cancelled);
    }

    #[test]
    fn an_answer_of_one_participant_is_a_reply() {
        let mut body = WHEN.to_vec();
        body.extend([
            "SUMMARY:Встреча",
            "ATTENDEE;PARTSTAT=DECLINED;CN=Пётр Примеров:MAILTO:petr@example.org",
        ]);
        let notice = read(&calendar("REPLY", &body), None);
        assert_eq!(notice.method, Method::Reply);
        assert_eq!(notice.events[0].attendees[0].status, Some(Participation::Declined));
    }

    #[test]
    fn a_date_without_a_time_is_the_whole_day() {
        let notice = read(
            &calendar(
                "REQUEST",
                &[
                    "SUMMARY:День без встреч",
                    "DTSTART;VALUE=DATE:20261106",
                    "DTEND;VALUE=DATE:20261107",
                ],
            ),
            None,
        );
        let meeting = &notice.events[0];
        assert!(meeting.all_day);
        assert!(meeting.start.all_day);
        assert_eq!(meeting.start.hour, 0);
        // No `Z` and no `TZID`: the date is the same wherever the reader is.
        assert_eq!(meeting.start.zone, None);
    }

    #[test]
    fn an_all_day_flag_marks_the_meeting_too() {
        let mut body = WHEN.to_vec();
        body.extend(["SUMMARY:День без встреч", "X-MICROSOFT-CDO-ALLDAYEVENT:TRUE"]);
        assert!(read(&calendar("REQUEST", &body), None).events[0].all_day);
    }

    #[test]
    fn a_zone_with_daylight_saving_takes_the_offset_of_the_meeting_s_date() {
        let mut text = String::from(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VTIMEZONE\r\n\
             TZID:W. Europe Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\n\
             TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\n\
             END:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\n\
             TZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\n\
             END:VTIMEZONE\r\nBEGIN:VEVENT\r\nSUMMARY:Встреча\r\n\
             DTSTART;TZID=W. Europe Standard Time:20260714T100000\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nSUMMARY:Встреча\r\n\
             DTSTART;TZID=W. Europe Standard Time:20260114T100000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        text.push_str("");
        let notice = read(text.as_bytes(), None);
        assert_eq!(notice.events[0].start.zone.as_deref(), Some("Europe/Berlin"));
        // The last Sunday of March has passed by July, and of October has not.
        assert_eq!(notice.events[0].start.offset, Some(2 * 3600));
        // January is after the last Sunday of October and before the one of March.
        assert_eq!(notice.events[1].start.offset, Some(3600));
        assert_eq!(nth_weekday(2026, 3, 7, -1), Some((3, 29)));
        assert_eq!(nth_weekday(2026, 10, 7, -1), Some((10, 25)));
        assert_eq!(nth_weekday(2026, 11, 2, 1), Some((11, 3)));
    }

    /// A meeting at 10:00 in a zone with daylight saving whose winter block carries `standard`
    /// lines, and the meeting's own `rule`.
    fn odd_calendar(standard: &str, rule: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VTIMEZONE\r\nTZID:Odd\r\n\
             BEGIN:STANDARD\r\nDTSTART:19701025T030000\r\nTZOFFSETFROM:+0200\r\n{standard}END:STANDARD\r\n\
             BEGIN:DAYLIGHT\r\nDTSTART:19700329T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
             RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
             BEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Встреча\r\nDTSTART;TZID=Odd:20260114T100000\r\n\
             {rule}END:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    #[test]
    fn a_calendar_with_odd_text_in_a_rule_or_a_zone_still_reads() {
        let standard = "TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\n";
        let cases = [
            // Letters outside ASCII where a day of the week or an offset should be.
            (standard.to_owned(), "RRULE:FREQ=WEEKLY;BYDAY=€\r\n"),
            (standard.to_owned(), "RRULE:FREQ=WEEKLY;BYDAY=1€,TU\r\n"),
            (standard.to_owned(), "RRULE:FREQ=WEEKLY;BYDAY=ПН\r\n"),
            ("TZOFFSETTO:+€a\r\n".to_owned(), ""),
            ("TZOFFSETTO:+0€\r\n".to_owned(), ""),
            ("TZOFFSETTO:-01€0\r\n".to_owned(), ""),
            (
                "TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=€\r\n".to_owned(),
                "",
            ),
            // An ordinal that is none, or too large or too small for a month.
            (
                "TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=SU\r\n".to_owned(),
                "",
            ),
            (
                "TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=200SU\r\n".to_owned(),
                "",
            ),
            (
                "TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-10SU\r\n".to_owned(),
                "",
            ),
            (
                "TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=9SU\r\n".to_owned(),
                "",
            ),
        ];
        for (standard, rule) in &cases {
            let text = odd_calendar(standard, rule);
            let notice = read(text.as_bytes(), None);
            assert_eq!(notice.problem, None, "{standard} {rule}");
            assert_eq!(notice.events.len(), 1, "{standard} {rule}");
            assert_eq!(notice.events[0].start.zone.as_deref(), Some("Odd"));
            assert_eq!(entries(text.as_bytes()).len(), 1, "{standard} {rule}");
            // The letter the calendar came in opens the same way.
            let letter = format!(
                "From: a@example.org\r\nTo: b@example.org\r\nSubject: s\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\nHi\r\n\
                 --m\r\nContent-Type: text/calendar; charset=utf-8; name=\"invite.ics\"\r\n\
                 Content-Disposition: attachment; filename=\"invite.ics\"\r\n\r\n{text}--m--\r\n"
            );
            let notice = from_message(letter.as_bytes()).expect("a calendar");
            assert_eq!(notice.events.len(), 1, "{standard} {rule}");
        }
        assert_eq!(nth_weekday(2026, 10, 7, 0), None);
        assert_eq!(nth_weekday(2026, 10, 7, -10), None);
        assert_eq!(nth_weekday(2026, 10, 7, 9), None);
        assert_eq!(nth_weekday(2026, 10, 7, -5), None);
        assert_eq!(nth_weekday(2026, 11, 7, -5), Some((11, 1)));
        assert_eq!(offset("+€a"), None);
        assert_eq!(offset("+0300"), Some(3 * 3600));
        assert_eq!(offset("-043000"), Some(-(4 * 3600 + 30 * 60)));
        assert_eq!(by_day("€"), None);
        assert_eq!(by_day("-1SU"), Some((-1, 7)));
        assert_eq!(by_day("+2tu"), Some((2, 2)));
    }

    #[test]
    fn a_zone_with_a_history_takes_the_offset_in_force_at_the_meeting() {
        // Moscow as a full time zone database writes it: daylight saving until 2010, a year of
        // +0400 from March 2011, and +0300 since October 2014.
        let zone = "BEGIN:VTIMEZONE\r\nTZID:Europe/Moscow\r\n\
             BEGIN:DAYLIGHT\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0400\r\nTZNAME:MSD\r\n\
             DTSTART:19930328T020000\r\nRRULE:FREQ=YEARLY;UNTIL=20100327T230000Z;BYMONTH=3;BYDAY=-1SU\r\n\
             END:DAYLIGHT\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:+0400\r\nTZOFFSETTO:+0300\r\nTZNAME:MSK\r\n\
             DTSTART:19961027T030000\r\nRRULE:FREQ=YEARLY;UNTIL=20101030T230000Z;BYMONTH=10;BYDAY=-1SU\r\n\
             END:STANDARD\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0400\r\nTZNAME:MSK\r\n\
             DTSTART:20110327T020000\r\nRDATE:20110327T020000\r\nEND:STANDARD\r\n\
             BEGIN:STANDARD\r\nTZOFFSETFROM:+0400\r\nTZOFFSETTO:+0300\r\nTZNAME:MSK\r\n\
             DTSTART:20141026T020000\r\nRDATE:20141026T020000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";
        let offset = |when: &str| {
            let text = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{zone}BEGIN:VEVENT\r\n\
                 DTSTART;TZID=Europe/Moscow:{when}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            );
            read(text.as_bytes(), None).events[0].start.offset
        };
        assert_eq!(offset("20260714T100000"), Some(3 * 3600));
        assert_eq!(offset("20090714T100000"), Some(4 * 3600));
        assert_eq!(offset("20090114T100000"), Some(3 * 3600));
        // The last change of 2010 is the one `UNTIL` names, in UTC.
        assert_eq!(offset("20101214T100000"), Some(3 * 3600));
        assert_eq!(offset("20120714T100000"), Some(4 * 3600));
        assert_eq!(offset("20140115T100000"), Some(4 * 3600));
        assert_eq!(offset("20141215T100000"), Some(3 * 3600));
        // Before the first change it knows, the zone is in the offset that change starts from.
        assert_eq!(offset("19900714T100000"), Some(3 * 3600));
    }

    #[test]
    fn on_the_day_the_clocks_change_the_hour_of_the_change_decides() {
        // Berlin as a time zone database writes it, and as Exchange does.
        let zones = [
            ("Europe/Berlin", "19700329T020000", "19701025T030000"),
            ("W. Europe Standard Time", "16010101T020000", "16010101T030000"),
        ];
        for (tzid, summer, winter) in zones {
            let zone = format!(
                "BEGIN:VTIMEZONE\r\nTZID:{tzid}\r\nBEGIN:DAYLIGHT\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
                 DTSTART:{summer}\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\n\
                 BEGIN:STANDARD\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nDTSTART:{winter}\r\n\
                 RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n"
            );
            let offset = |when: &str| {
                let text = format!(
                    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{zone}BEGIN:VEVENT\r\n\
                     DTSTART;TZID={tzid}:{when}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
                );
                read(text.as_bytes(), None).events[0].start.offset
            };
            assert_eq!(offset("20260329T013000"), Some(3600), "{tzid}");
            assert_eq!(offset("20260329T030000"), Some(2 * 3600), "{tzid}");
            assert_eq!(offset("20261025T023000"), Some(2 * 3600), "{tzid}");
            assert_eq!(offset("20261025T030000"), Some(3600), "{tzid}");
        }
    }

    #[test]
    fn a_reminder_left_open_does_not_take_its_meeting_with_it() {
        let mut body = WHEN.to_vec();
        body.extend([
            "SUMMARY:Встреча",
            "BEGIN:VALARM",
            "ACTION:DISPLAY",
            "ATTENDEE:mailto:me@example.org",
        ]);
        let notice = read(&calendar("REQUEST", &body), None);
        assert_eq!(notice.problem, None);
        let [meeting] = notice.events.as_slice() else {
            panic!("one meeting expected, got {:?}", notice.events);
        };
        assert_eq!(meeting.title, "Встреча");
        assert!(meeting.attendees.is_empty());
        assert_eq!(entries(&calendar("REQUEST", &body)).len(), 1);
    }

    #[test]
    fn a_zone_whose_rules_ended_long_ago_keeps_the_offset_of_their_last_change() {
        // Mexico City gave up daylight saving in October 2022: both rules end that year.
        let zone = "BEGIN:VTIMEZONE\r\nTZID:America/Mexico_City\r\n\
             BEGIN:DAYLIGHT\r\nTZOFFSETFROM:-0600\r\nTZOFFSETTO:-0500\r\nTZNAME:CDT\r\n\
             DTSTART:20020407T020000\r\nRRULE:FREQ=YEARLY;UNTIL=20220403T080000Z;BYMONTH=4;BYDAY=1SU\r\n\
             END:DAYLIGHT\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0600\r\nTZNAME:CST\r\n\
             DTSTART:20021027T020000\r\nRRULE:FREQ=YEARLY;UNTIL=20221030T070000Z;BYMONTH=10;BYDAY=-1SU\r\n\
             END:STANDARD\r\nEND:VTIMEZONE\r\n";
        let offset = |when: &str| {
            let text = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{zone}BEGIN:VEVENT\r\n\
                 DTSTART;TZID=America/Mexico_City:{when}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            );
            read(text.as_bytes(), None).events[0].start.offset
        };
        assert_eq!(offset("20260714T100000"), Some(-6 * 3600));
        assert_eq!(offset("20260114T100000"), Some(-6 * 3600));
        assert_eq!(offset("20230714T100000"), Some(-6 * 3600));
        assert_eq!(offset("20220714T100000"), Some(-5 * 3600));
        assert_eq!(offset("20221214T100000"), Some(-6 * 3600));
    }

    #[test]
    fn a_time_in_utc_stands_as_utc() {
        let notice = read(
            &calendar(
                "REQUEST",
                &["SUMMARY:Встреча", "DTSTART:20261106T120000Z", "DTEND:20261106T130000Z"],
            ),
            None,
        );
        let meeting = &notice.events[0];
        assert_eq!(meeting.start.zone.as_deref(), Some("UTC"));
        assert_eq!(meeting.start.offset, Some(0));
        assert_eq!(meeting.start.hour, 12);
    }

    #[test]
    fn a_file_of_several_meetings_holds_them_all() {
        let mut raw = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\n");
        for (title, day) in [("Первая", 9), ("Вторая", 16), ("Третья", 23)] {
            raw.push_str("BEGIN:VEVENT\r\n");
            raw.push_str(&format!("SUMMARY:{title}\r\n"));
            raw.push_str(&format!("DTSTART;TZID=Europe/Moscow:202611{day:02}T110000\r\n"));
            raw.push_str("END:VEVENT\r\n");
        }
        raw.push_str("END:VCALENDAR\r\n");
        let notice = read(raw.as_bytes(), None);
        assert_eq!(notice.events.len(), 3);
        assert_eq!(notice.events[2].start.day, 23);
        assert_eq!(notice.events[2].title, "Третья");
    }

    #[test]
    fn a_file_that_is_no_calendar_says_so_and_keeps_its_place() {
        let notice = read(b"\x00\x01not a calendar", Some(3));
        assert_eq!(notice.problem, Some(Problem::NotCalendar));
        assert!(notice.events.is_empty());
        assert_eq!(notice.file, Some(3));

        let notice = read(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n", None);
        assert_eq!(notice.problem, Some(Problem::NoEvent));

        // A meeting without a start cannot be put into a day: it is no meeting for the card.
        let notice = read(&calendar("REQUEST", &["SUMMARY:Без начала"]), None);
        assert_eq!(notice.problem, Some(Problem::NoEvent));
    }

    #[test]
    fn a_repeating_meeting_says_how_often_and_which_days() {
        let weekly = read(
            &calendar(
                "REQUEST",
                &[
                    "SUMMARY:Встреча",
                    "DTSTART;TZID=Europe/Moscow:20261103T100000",
                    "RRULE:FREQ=WEEKLY;BYDAY=TU",
                ],
            ),
            None,
        );
        assert_eq!(
            weekly.events[0].repeat,
            Some(Repeat {
                freq: Frequency::Weekly,
                interval: 1,
                days: vec![2],
                month_day: None
            })
        );
        let other_week = read(
            &calendar(
                "REQUEST",
                &[
                    "SUMMARY:Встреча",
                    "DTSTART;TZID=Europe/Moscow:20261103T100000",
                    "RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH",
                ],
            ),
            None,
        );
        let repeat = other_week.events[0].repeat.clone().expect("a rule");
        assert_eq!(repeat.interval, 2);
        assert_eq!(repeat.days, vec![1, 4]);
        let monthly = read(
            &calendar(
                "REQUEST",
                &[
                    "SUMMARY:Встреча",
                    "DTSTART;TZID=Europe/Moscow:20261109T110000",
                    "RRULE:FREQ=MONTHLY;BYMONTHDAY=9",
                ],
            ),
            None,
        );
        let repeat = monthly.events[0].repeat.clone().expect("a rule");
        assert_eq!(repeat.freq, Frequency::Monthly);
        assert_eq!(repeat.month_day, Some(9));
    }

    #[test]
    fn a_letter_carries_the_calendar_of_its_alternative_and_of_its_file() {
        let alternative = concat!(
            "From: a@example.org\r\nTo: b@example.org\r\nSubject: s\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee the invitation.\r\n",
            "--b\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\n\r\n",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n",
            "SUMMARY:Встреча\r\nDTSTART:20261106T120000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n--b--\r\n",
        );
        let notice = of_message(
            &MessageParser::default()
                .parse(alternative.as_bytes())
                .expect("a letter"),
        )
        .expect("a calendar");
        // No file to save: the calendar is the letter's other form, not an attachment of it.
        assert_eq!(notice.file, None);
        assert_eq!(notice.events[0].title, "Встреча");

        let attached = concat!(
            "From: a@example.org\r\nTo: b@example.org\r\nSubject: s\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\nHi\r\n",
            "--m\r\nContent-Type: text/calendar; name=\"invite.ics\"\r\n",
            "Content-Disposition: attachment; filename=\"invite.ics\"\r\n\r\n",
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:CANCEL\r\nBEGIN:VEVENT\r\n",
            "SUMMARY:Canceled: Встреча\r\nSTATUS:CANCELLED\r\nDTSTART:20261106T120000Z\r\n",
            "END:VEVENT\r\nEND:VCALENDAR\r\n--m--\r\n",
        );
        let notice =
            of_message(&MessageParser::default().parse(attached.as_bytes()).expect("a letter")).expect("a calendar");
        assert_eq!(notice.file, Some(0));
        assert!(notice.cancelled);
        assert_eq!(notice.events[0].title, "Встреча");

        let plain = "From: a@example.org\r\nTo: b@example.org\r\nSubject: s\r\n\r\nHello\r\n";
        assert!(of_message(&MessageParser::default().parse(plain.as_bytes()).expect("a letter")).is_none());
    }

    #[test]
    fn the_names_windows_gives_a_zone_are_the_ones_of_the_table() {
        assert_eq!(windows_zones::iana("Russian Standard Time"), Some("Europe/Moscow"));
        assert_eq!(windows_zones::iana("w. europe standard time"), Some("Europe/Berlin"));
        assert_eq!(windows_zones::iana("Nowhere Standard Time"), None);
    }

    #[test]
    fn the_lines_of_a_reminder_are_not_the_meeting_s() {
        let mut body = WHEN.to_vec();
        body.extend([
            "SUMMARY:Встреча",
            "ATTENDEE;PARTSTAT=ACCEPTED:mailto:petr@example.org",
            "BEGIN:VALARM",
            "ACTION:EMAIL",
            "TRIGGER:-PT15M",
            "SUMMARY:Напоминание",
            "DESCRIPTION:Через 15 минут",
            "ATTENDEE:mailto:me@example.org",
            "DURATION:PT5M",
            "REPEAT:1",
            "END:VALARM",
            "LOCATION:Переговорная 4",
        ]);
        let notice = read(&calendar("REQUEST", &body), None);
        let meeting = &notice.events[0];
        let attendees: Vec<&str> = meeting.attendees.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(attendees, ["petr@example.org"]);
        assert_eq!(meeting.title, "Встреча");
        assert_eq!(meeting.description, None);
        // A line after the reminder is the meeting's again.
        assert_eq!(meeting.location.as_deref(), Some("Переговорная 4"));
        let found = entries(&calendar("REQUEST", &body));
        assert_eq!(found[0].duration, None);
    }

    #[test]
    fn a_calendar_object_keeps_what_repeating_its_meeting_takes() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\n\
             BEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\n\
             RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\n\
             DTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
             RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
             BEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Планёрка\r\n\
             DTSTART;TZID=W. Europe Standard Time:20260302T090000\r\nDURATION:PT30M\r\n\
             RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=10\r\n\
             EXDATE;TZID=W. Europe Standard Time:20260309T090000,20260316T090000\r\n\
             EXDATE:20260323T080000Z\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nUID:u1\r\nSUMMARY:Планёрка\r\n\
             RECURRENCE-ID;TZID=W. Europe Standard Time:20260406T090000\r\n\
             DTSTART;TZID=W. Europe Standard Time:20260407T100000\r\n\
             DTEND;TZID=W. Europe Standard Time:20260407T103000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let found = entries(text.as_bytes());
        let [master, moved] = found.as_slice() else {
            panic!("two entries expected, got {found:?}");
        };
        assert_eq!(master.rule.as_deref(), Some("FREQ=WEEKLY;BYDAY=MO;COUNT=10"));
        assert_eq!(master.duration.as_deref(), Some("PT30M"));
        assert_eq!(master.recurrence_id, None);
        let except: Vec<_> = master
            .except
            .iter()
            .map(|w| (w.day, w.hour, w.zone.as_deref(), w.offset))
            .collect();
        assert_eq!(
            except,
            [
                (9, 9, Some("Europe/Berlin"), Some(3600)),
                (16, 9, Some("Europe/Berlin"), Some(3600)),
                (23, 8, Some("UTC"), Some(0)),
            ]
        );
        let id = moved.recurrence_id.as_ref().expect("a recurrence id");
        assert_eq!((id.month, id.day, id.hour, id.offset), (4, 6, 9, Some(7200)));
        // The zone of the start answers for any wall clock in it, not only the start's own.
        let mut summer = master.meeting.start.clone();
        summer.month = 7;
        assert_eq!(master.meeting.start.offset, Some(3600));
        assert_eq!(master.offset(&summer), Some(7200));
        // A file of many meetings is read whole: a calendar object holds all its moved occurrences.
        let many: String = (0..30)
            .map(|day| {
                format!(
                    "BEGIN:VEVENT\r\nDTSTART:2026{:02}01T090000Z\r\nEND:VEVENT\r\n",
                    day % 12 + 1
                )
            })
            .collect();
        let many = format!("BEGIN:VCALENDAR\r\n{many}END:VCALENDAR\r\n");
        assert_eq!(entries(many.as_bytes()).len(), 30);
        assert_eq!(read(many.as_bytes(), None).events.len(), MAX_EVENTS);
    }

    #[test]
    fn the_word_a_client_puts_before_the_name_is_not_part_of_it() {
        assert_eq!(title("Canceled: Встреча"), "Встреча");
        assert_eq!(title("Updated: Re: Встреча"), "Встреча");
        assert_eq!(title("Встреча: Canceled"), "Встреча: Canceled");
        // The words of a Russian Outlook, in any case.
        assert_eq!(title("Отменено: Обзор"), "Обзор");
        assert_eq!(title("ОТМЕНЕНО: Обзор"), "Обзор");
        assert_eq!(title("Обновлено: Принято: Обзор"), "Обзор");
        assert_eq!(title("Отклонено: Обзор"), "Обзор");
        assert_eq!(title("Под вопросом: Обзор"), "Обзор");
        assert_eq!(title("Обзор: Отменено"), "Обзор: Отменено");
        assert_eq!(title("Отмена: Обзор"), "Отмена: Обзор");
    }

    /// The link of the one meeting of a calendar of these lines.
    fn link_of(lines: &[&str]) -> Option<String> {
        let mut body = vec!["UID:link"];
        body.extend(WHEN);
        body.extend(lines);
        let notice = read(&calendar("REQUEST", &body), None);
        let [meeting] = notice.events.as_slice() else {
            panic!("one meeting expected, got {:?}", notice.events);
        };
        meeting.link.clone()
    }

    const TEAMS: &str = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0";

    #[test]
    fn a_property_naming_the_online_link_wins_whatever_its_host() {
        let teams = format!("DESCRIPTION:Подключиться: {TEAMS}");
        for property in [
            "X-MICROSOFT-SKYPETEAMSMEETINGURL:https://vks.corp.example/42",
            "X-MICROSOFT-ONLINEMEETINGCONFLINK:https://vks.corp.example/42",
            "X-GOOGLE-CONFERENCE:https://vks.corp.example/42",
            "CONFERENCE;VALUE=URI;FEATURE=VIDEO:https://vks.corp.example/42",
        ] {
            assert_eq!(
                link_of(&[property, &teams]).as_deref(),
                Some("https://vks.corp.example/42"),
                "{property}"
            );
        }
        // A conference by phone is no web address: the text is looked at.
        let phone = "CONFERENCE;VALUE=URI;FEATURE=PHONE:tel:+74950000000";
        assert_eq!(link_of(&[phone, &teams]).as_deref(), Some(TEAMS));
        let both = [phone, "CONFERENCE;VALUE=URI;FEATURE=VIDEO:https://vks.corp.example/7"];
        assert_eq!(link_of(&both).as_deref(), Some("https://vks.corp.example/7"));
    }

    #[test]
    fn in_the_text_only_a_link_of_a_video_service_counts() {
        let wiki_then_teams = format!("DESCRIPTION:Вики: https://wiki.corp.example/q4\\nTeams: <{TEAMS}>");
        assert_eq!(link_of(&[&wiki_then_teams]).as_deref(), Some(TEAMS));
        assert_eq!(link_of(&["DESCRIPTION:Вики: https://wiki.corp.example/q4"]), None);
        assert_eq!(
            link_of(&["URL:https://us02web.zoom.us/j/123"]).as_deref(),
            Some("https://us02web.zoom.us/j/123")
        );
        assert_eq!(link_of(&["URL:https://intranet.corp.example/events/1"]), None);
        let place = "LOCATION:Телемост https://telemost.yandex.ru/j/111";
        let text = "DESCRIPTION:Или https://telemost.yandex.ru/j/222";
        assert_eq!(
            link_of(&[text, place]).as_deref(),
            Some("https://telemost.yandex.ru/j/111")
        );
    }

    #[test]
    fn a_video_service_is_told_by_the_host_of_the_link() {
        let link = |text: &str| meeting_link([], [text]);
        for known in [
            "https://teams.live.com/meet/1",
            "https://zoom.us/j/1",
            "https://us02web.zoom.us/j/1",
            "https://meet.google.com/abc-defg-hij",
            "https://telemost.360.yandex.ru/j/1",
            "https://corp.ktalk.ru/abc",
            "https://meet.jit.si/room",
            "https://jazz.sber.ru/abc",
            "https://corp.webex.com/meet/x",
            "https://join.skype.com/abc",
            "HTTPS://Meet.Google.com/abc",
        ] {
            assert_eq!(link(&format!("Ссылка: {known}.")).as_deref(), Some(known), "{known}");
        }
        for unknown in [
            "https://ktalk.ru/",
            "https://webex.com/",
            "https://notzoom.us/j/1",
            "https://teams.microsoft.com.corp.example/x",
            "https://teams.microsoft.com@corp.example/x",
            "https://corp.example/?u=https://meet.google.com",
        ] {
            assert_eq!(link(unknown), None, "{unknown}");
        }
        // The port and the user of an address are not its host.
        assert_eq!(
            link("https://user@meet.jit.si:443/room").as_deref(),
            Some("https://user@meet.jit.si:443/room")
        );
        // A property naming the online link is taken as it is; anything but a web address is not.
        assert_eq!(
            meeting_link(["  https://vks.corp.example/1 "], []).as_deref(),
            Some("https://vks.corp.example/1")
        );
        assert_eq!(
            meeting_link(["tel:+70000000000"], ["https://zoom.us/j/2"]).as_deref(),
            Some("https://zoom.us/j/2")
        );
    }

    #[test]
    fn exchange_writes_only_a_cancellation_into_a_calendar_item_s_subject() {
        assert_eq!(item_title("Под вопросом: релиз"), "Под вопросом: релиз");
        assert_eq!(item_title("Updated: Обзор"), "Updated: Обзор");
        assert_eq!(item_title("Отменено: Обзор"), "Обзор");
        assert_eq!(item_title("CANCELLED: Обзор"), "Обзор");
        assert_eq!(item_title("Canceled: Re: Обзор"), "Re: Обзор");
    }

    #[test]
    fn a_name_of_the_words_alone_stays_as_written() {
        assert_eq!(item_title("Canceled:"), "Canceled:");
        assert_eq!(title("Canceled:"), "Canceled:");
        assert_eq!(title(" Отменено: Re: "), "Отменено: Re:");
    }

    /// The one meeting of a calendar of these lines.
    fn meeting_of_lines(lines: &[&str]) -> Meeting {
        let mut body = vec!["UID:one"];
        body.extend(WHEN);
        body.extend(lines);
        let notice = read(&calendar("REQUEST", &body), None);
        let [meeting] = notice.events.as_slice() else {
            panic!("one meeting expected, got {:?}", notice.events);
        };
        meeting.clone()
    }

    #[test]
    fn the_newer_names_of_the_services_are_known_too() {
        let link = |text: &str| meeting_link([], [text]);
        for known in [
            "https://teams.cloud.microsoft/meet/123?p=abc",
            "https://salutejazz.ru/calls/abc",
            "https://my.mts-link.ru/j/123",
            "https://agency.zoomgov.com/j/123",
            "https://dion.vc/event/abc",
        ] {
            assert_eq!(link(&format!("Ссылка: {known}")).as_deref(), Some(known), "{known}");
        }
        for unknown in ["https://mts-link.ru/", "https://zoomgov.com.corp.example/j/1"] {
            assert_eq!(link(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn a_teams_link_counts_only_when_it_leads_to_a_meeting() {
        let channel = "https://teams.microsoft.com/l/channel/19%3aabc%40thread.tacv2/General?groupId=1";
        let chat = "https://teams.microsoft.com/l/chat/0/0?users=anna@corp.example";
        let agenda = format!("Канал: {channel}\nЧат: {chat}\nВстреча: {TEAMS}");
        assert_eq!(meeting_link([], [agenda.as_str()]).as_deref(), Some(TEAMS));
        assert_eq!(meeting_link([], [channel]), None);
        for meeting in [
            "https://teams.live.com/meet/9876543210",
            "https://teams.microsoft.com/meet/123456?p=abc",
        ] {
            assert_eq!(meeting_link([], [meeting]).as_deref(), Some(meeting), "{meeting}");
        }
        // A property naming the online link is taken whatever its path.
        assert_eq!(meeting_link([channel], []).as_deref(), Some(channel));
    }

    #[test]
    fn brackets_and_marks_after_a_link_are_not_part_of_it() {
        for text in [
            "[https://zoom.us/j/1]",
            "{https://zoom.us/j/1}",
            "**https://zoom.us/j/1**",
            "'https://zoom.us/j/1'",
            "[Zoom](https://zoom.us/j/1)",
            "https://zoom.us/j/1].",
        ] {
            assert_eq!(
                meeting_link([], [text]).as_deref(),
                Some("https://zoom.us/j/1"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_description_is_trimmed_and_cut_past_its_length() {
        assert_eq!(description(" \r\n "), None);
        assert_eq!(
            description(" Повестка\r\nВторая строка \r\n").as_deref(),
            Some("Повестка\nВторая строка")
        );
        let whole = "ж".repeat(16_000);
        assert_eq!(description(&whole).as_deref(), Some(whole.as_str()));
        let cut = description(&"ж".repeat(20_000)).unwrap_or_default();
        assert_eq!(cut.chars().count(), 16_001);
        assert!(cut.ends_with("ж…"), "{}", &cut[cut.len() - 10..]);
    }

    #[test]
    fn a_long_description_is_cut_but_its_link_is_found() {
        let long = format!("DESCRIPTION:{} https://zoom.us/j/1", "ж".repeat(20_000));
        let meeting = meeting_of_lines(&[&long]);
        let text = meeting.description.unwrap_or_default();
        assert_eq!(text.chars().count(), 16_001);
        assert!(text.ends_with('…'));
        assert_eq!(meeting.link.as_deref(), Some("https://zoom.us/j/1"));
    }

    #[test]
    fn a_description_written_as_html_reads_as_text() {
        let html = concat!(
            "DESCRIPTION:Повестка:<br>итоги &amp; планы<ul><li>Первое</li><li>Второе</li></ul>",
            r#"<a href="https://meet.google.com/abc-defg-hij">Google Meet</a><br>"#,
            r#"<A HREF='https://wiki.corp.example/q?a=1&amp;b=2'>https://wiki.corp.example/q?a=1&amp;b=2</A>"#,
            "<p>Конец</p>",
        );
        let meeting = meeting_of_lines(&[html]);
        assert_eq!(
            meeting.description.as_deref(),
            Some(
                "Повестка:\nитоги & планы\nПервое\nВторое\nGoogle Meet (https://meet.google.com/abc-defg-hij)\nhttps://wiki.corp.example/q?a=1&b=2\nКонец"
            )
        );
        assert_eq!(meeting.link.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        // Angle brackets around an address are no HTML.
        let plain = "DESCRIPTION:Zoom: <https://zoom.us/j/1>\\nАнна <anna@corp.example>";
        let meeting = meeting_of_lines(&[plain]);
        assert_eq!(
            meeting.description.as_deref(),
            Some("Zoom: <https://zoom.us/j/1>\nАнна <anna@corp.example>")
        );
        assert_eq!(meeting.link.as_deref(), Some("https://zoom.us/j/1"));
    }

    #[test]
    fn a_plain_text_block_after_an_html_description_keeps_its_lines() {
        // Google appends the block of its call to an HTML description as text with `\n`.
        let mixed = concat!(
            "DESCRIPTION:<ul>\\n<li>Первое</li>\\n<li>Второе</li>\\n</ul>\\n<p>Повестка</p>Итоги\\n\\n",
            "-::~:~::~:~::-\\n",
            "Подключиться к Google Meet: https://meet.google.com/abc-defg-hij\\n",
            "Позвонить: +7 495 000-00-00\\n\\n\\n\\n\\n",
            "Не меняйте этот раздел.",
        );
        let meeting = meeting_of_lines(&[mixed]);
        assert_eq!(
            meeting.description.as_deref(),
            Some(concat!(
                "Первое\nВторое\nПовестка\nИтоги\n\n-::~:~::~:~::-\n",
                "Подключиться к Google Meet: https://meet.google.com/abc-defg-hij\n",
                "Позвонить: +7 495 000-00-00\n\n\nНе меняйте этот раздел."
            ))
        );
        assert_eq!(meeting.link.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
    }

    #[test]
    fn an_address_in_angle_brackets_inside_an_html_description_stays() {
        let html = "DESCRIPTION:<p>Повестка</p>Zoom: <https://zoom.us/j/1>\\nАнна <anna@corp.example>";
        let meeting = meeting_of_lines(&[html]);
        assert_eq!(
            meeting.description.as_deref(),
            Some("Повестка\nZoom: <https://zoom.us/j/1>\nАнна <anna@corp.example>")
        );
        assert_eq!(meeting.link.as_deref(), Some("https://zoom.us/j/1"));
    }

    #[test]
    fn a_bracket_in_a_link_s_address_keeps_the_text_after_the_link() {
        let html = r#"DESCRIPTION:<a href="https://wiki.corp.example/?q=<b">Вики</a> и после<br>Конец"#;
        assert_eq!(
            meeting_of_lines(&[html]).description.as_deref(),
            Some("Вики (https://wiki.corp.example/?q=<b) и после\nКонец")
        );
    }

    #[test]
    fn a_description_with_entities_and_no_tags_is_read_as_html() {
        let escaped = meeting_of_lines(&["DESCRIPTION:Q&amp\\;A: итоги\\nВторая строка"]);
        assert_eq!(escaped.description.as_deref(), Some("Q&A: итоги\nВторая строка"));
        let plain = meeting_of_lines(&["DESCRIPTION:Q&A: итоги & планы"]);
        assert_eq!(plain.description.as_deref(), Some("Q&A: итоги & планы"));
    }

    #[test]
    fn a_line_end_after_a_tag_that_ends_a_line_adds_no_empty_line() {
        assert_eq!(
            plain("Строка 1<br>\nСтрока 2<br>\nСтрока 3"),
            "Строка 1\nСтрока 2\nСтрока 3"
        );
        assert_eq!(plain("a<br>\r\nb"), "a\nb");
        assert_eq!(plain("a<BR/> \nb"), "a\nb");
        assert_eq!(plain("<p>a</p>\n\nb"), "a\n\nb");
        assert_eq!(plain("<p>\nтекст</p>"), "текст");
        assert_eq!(plain("a<br><span>\nb</span>"), "a\nb");
        // After an inline tag the line end is the text's own.
        assert_eq!(plain("<b>Итоги</b>\nСтрока"), "Итоги\nСтрока");
        assert_eq!(plain("<p>Итоги</p><b>a</b>\nb"), "Итоги\na\nb");
    }

    #[test]
    fn a_bracket_that_opens_no_tag_is_text() {
        for text in [
            "<tel:+74950000000>",
            "<www.zoom.us/j/1>",
            "<https://zoom.us/j/1 >",
            "<name@host>",
            "<ftp://x>",
            "1 < 2 > 0",
            "<>",
        ] {
            assert_eq!(
                plain(&format!("<p>Итоги</p>{text}")),
                format!("Итоги\n{text}"),
                "{text}"
            );
        }
        assert_eq!(plain("<p>Итоги</p><!--x@y-->Конец"), "Итоги\nКонец");
    }

    #[test]
    fn a_no_break_space_at_the_start_of_a_line_indents_it() {
        assert_eq!(plain("Список:<br>&nbsp;&nbsp;пункт"), "Список:\n\u{a0}\u{a0}пункт");
        // A line of no-break spaces alone is empty, and at most two empty lines are kept.
        let blank = "<p>&nbsp;</p>".repeat(4);
        assert_eq!(plain(&format!("а{blank}б")), "а\n\n\nб");
    }
}
