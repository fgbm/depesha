//! Reminders of the meetings of the mailboxes with a calendar, a set time before each (decision 6.1 А).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use depesha_calendar::{Event, Mine};
use depesha_core::{ErrorKind, mailbox_tag};
use serde::Serialize;
use serde_json::Value;

use crate::calendar::{self, Span, instant};
use crate::config::Settings;
use crate::desktop_notify::{ru_form, web_link};
use crate::lang::pick;
use crate::plugins;
use crate::state::AppState;
use crate::tr;

const PLUGIN: &str = "calendar";
// Minutes before a meeting, when the plugin's settings name none (`plugins/calendar/remind.ts`).
const LEAD: i64 = 10;
// Seconds between two asks of the mailboxes.
const ASK_EVERY: i64 = 5 * 60;
// How far ahead the mailboxes are asked, seconds; no lead is longer.
const AHEAD: i64 = 2 * 3600;
// The longest sleep, seconds. A sleep's clock stops while the computer sleeps, so a long one
// would wake late after it.
const NAP: i64 = 60;
// Seconds to the next ask after a round a mailbox did not answer for its network; each such round
// doubles it up to `ASK_EVERY`. A refusal is not asked sooner: a wrong password tried often locks
// an AD account. Nor is a server that asks to wait (HTTP 429).
const RETRY: i64 = 60;
// The page activates the plugins after the window shows, and a toast sent before that is lost.
// The page sends no signal that it is ready, so the first round waits.
const START: Duration = Duration::from_secs(15);

/// Idle while the plugin or its reminders are off; a save of the settings wakes it.
pub async fn run(state: Arc<AppState>) {
    tokio::time::sleep(START).await;
    let mut plan = Plan::default();
    let mut asked: Option<i64> = None;
    let mut failures: u32 = 0;
    loop {
        if lead(&state.settings()).is_none() {
            // Switched on again, it asks at once.
            (asked, failures) = (None, 0);
            state.calendar_remind.notified().await;
            continue;
        }
        let now = Utc::now().timestamp();
        // A clock set back asks again too.
        if asked.is_none_or(|at| !(at..at + ask_after(failures)).contains(&now)) {
            asked = Some(now);
            failures = if ask(&state, &mut plan, now).await {
                failures.saturating_add(1)
            } else {
                0
            };
        }
        let now = Utc::now().timestamp();
        // Read again after the ask: reminders switched off while it waited remind of nothing.
        let settings = state.settings();
        let lead = lead(&settings);
        for m in plan.step(now, lead, settings.may_remind()) {
            tell(&state, &m, now);
        }
        let wake = lead
            .and_then(|lead| plan.next(now, lead))
            .map_or(NAP, |at| (at - now).clamp(1, NAP));
        tokio::select! {
            () = state.calendar_remind.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(wake.unsigned_abs())) => {}
        }
    }
}

// Whether a mailbox did not answer for its network, the one failure worth asking again soon.
async fn ask(state: &Arc<AppState>, plan: &mut Plan, now: i64) -> bool {
    // A paused mailbox waits for the user to fix it: a wrong password tried in the background
    // locks an AD account.
    let running = |id: &str| state.worker(id).is_ok_and(|w| !w.is_paused());
    match calendar::background_events(state, now, now + AHEAD, running).await {
        Ok(span) => {
            // Kind and tag only: the error's words may quote the server's answer (#191).
            for f in &span.failed {
                tracing::debug!(
                    account = %mailbox_tag(&f.account_id),
                    kind = f.error.kind.as_str(),
                    tag = f.error.tag,
                    "calendar reminders: a mailbox did not answer"
                );
            }
            let soon = network_failed(&span.failed);
            plan.took(span);
            soon
        }
        Err(e) => {
            tracing::warn!(
                kind = e.kind.as_str(),
                tag = e.tag,
                "calendar reminders: the meetings were not asked"
            );
            false
        }
    }
}

fn network_failed(failed: &[calendar::Failed]) -> bool {
    failed.iter().any(|f| f.error.kind == ErrorKind::Network)
}

// Seconds from an ask to the next one, after `failures` rounds in a row a mailbox did not answer
// for its network.
fn ask_after(failures: u32) -> i64 {
    match failures.checked_sub(1) {
        None => ASK_EVERY,
        Some(doublings) => 2_i64
            .checked_pow(doublings)
            .map_or(ASK_EVERY, |k| RETRY.saturating_mul(k).min(ASK_EVERY)),
    }
}

/// What `calendar-reminder` carries, sent when a meeting is near and the main window is in front.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Reminder {
    title: String,
    body: String,
    /// The way into the meeting's call, a web link.
    link: Option<String>,
}

fn reminder(m: &Meeting, title: String, body: String) -> Reminder {
    Reminder {
        title,
        body,
        link: m.link.clone(),
    }
}

// The main window in front shows it as a toast; otherwise the system does, and a click brings
// the window up. Either offers to join the call when the meeting has a link to one.
fn tell(state: &AppState, m: &Meeting, now: i64) {
    let (title, body) = (heading(m, now), when(m, &chrono::Local));
    if crate::background::main_in_front(&state.app) {
        state.emit_main("calendar-reminder", reminder(m, title, body));
    } else {
        state.notifier.remind(&state.app, &title, &body, m.link.as_deref());
    }
}

// The lead in seconds, while the plugin and its reminders are on.
fn lead(settings: &Settings) -> Option<i64> {
    if !plugins::enabled(settings, PLUGIN) {
        return None;
    }
    let own = |key: &str| settings.plugin_settings.get(PLUGIN).and_then(|o| o.get(key));
    if own("remind").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let minutes = own("lead")
        .and_then(Value::as_i64)
        .filter(|m| (1..=AHEAD / 60).contains(m))
        .unwrap_or(LEAD);
    Some(minutes * 60)
}

// A meeting a reminder may be shown for; times in unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Meeting {
    account_id: String,
    id: String,
    uid: Option<String>,
    title: String,
    location: Option<String>,
    start: i64,
    end: i64,
    // The href of its CalDAV calendar or the id of its EWS folder.
    calendar: Option<String>,
    // The way into its call (`depesha_calendar::Event::link`), a web link only: the toast and the
    // notification offer «Join» for the same links.
    link: Option<String>,
}

// With the start: a meeting moved to another time, or another time of a repeated one, is told
// again. A meeting in two mailboxes has one `uid` and is told once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Uid(String, i64),
    Item(String, String, i64),
}

impl Key {
    fn start(&self) -> i64 {
        match self {
            Key::Uid(_, start) | Key::Item(_, _, start) => *start,
        }
    }
}

impl Meeting {
    fn key(&self) -> Key {
        match &self.uid {
            Some(uid) => Key::Uid(uid.clone(), self.start),
            None => Key::Item(self.account_id.clone(), self.id.clone(), self.start),
        }
    }
}

// The meetings of the last answers, and those already reminded of. Kept in memory only, so a
// restart inside a meeting's lead reminds of it once more.
#[derive(Default)]
struct Plan {
    meetings: Vec<Meeting>,
    reminded: HashSet<Key>,
}

impl Plan {
    // A mailbox that did not answer keeps its meetings of the last answer, and so does a calendar
    // that did not. The rest take the new answer.
    fn took(&mut self, span: Span) {
        let mut mailboxes = HashSet::new();
        let mut calendars = HashSet::new();
        for f in &span.failed {
            match &f.href {
                None => mailboxes.insert(f.account_id.as_str()),
                Some(href) => calendars.insert((f.account_id.as_str(), href.as_str())),
            };
        }
        let kept = |m: &Meeting| {
            mailboxes.contains(m.account_id.as_str())
                || m.calendar
                    .as_deref()
                    .is_some_and(|c| calendars.contains(&(m.account_id.as_str(), c)))
        };
        self.meetings.retain(kept);
        let fresh: Vec<Meeting> = span
            .events
            .into_iter()
            .filter_map(meeting)
            .filter(|m| !kept(m))
            .collect();
        self.meetings.extend(fresh);
    }

    // The meetings to tell of now, each once: their moment has come and they have not started.
    // While the reminders are off or held back, none is taken, so one not started by the end is
    // told then.
    fn step(&mut self, now: i64, lead: Option<i64>, may_remind: bool) -> Vec<Meeting> {
        self.reminded.retain(|k| k.start() > now);
        let Some(lead) = lead.filter(|_| may_remind) else {
            return Vec::new();
        };
        let reminded = &mut self.reminded;
        self.meetings
            .iter()
            .filter(|m| m.start - lead <= now && now < m.start && reminded.insert(m.key()))
            .cloned()
            .collect()
    }

    // The next moment of a meeting not reminded of yet.
    fn next(&self, now: i64, lead: i64) -> Option<i64> {
        self.meetings
            .iter()
            .filter(|m| m.start - lead > now && !self.reminded.contains(&m.key()))
            .map(|m| m.start - lead)
            .min()
    }
}

fn meeting(e: Event) -> Option<Meeting> {
    if e.cancelled || e.all_day || e.start.all_day || e.mine == Mine::Declined {
        return None;
    }
    Some(Meeting {
        start: instant(&e.start)?,
        end: instant(&e.end)?,
        account_id: e.account_id,
        id: e.id,
        uid: e.uid.filter(|uid| !uid.is_empty()),
        title: e.title,
        location: e.location,
        calendar: e.calendar,
        link: e.link.filter(|l| web_link(l)),
    })
}

// «Через 10 минут: Созвон»; a part of a minute counts as a whole one.
fn heading(m: &Meeting, now: i64) -> String {
    let n = usize::try_from((m.start - now + 59) / 60).unwrap_or(0).max(1);
    let title = match m.title.trim() {
        "" => pick("(no title)", "(без названия)"),
        title => title,
    };
    let en = if n == 1 { "minute" } else { "minutes" };
    let ru = ru_form(n, "минуту", "минуты", "минут");
    tr!("In {n} {en}: {title}", "Через {n} {ru}: {title}")
}

// «16:00–17:00 · Переговорная 3», in the time of `zone`.
fn when<Tz: TimeZone>(m: &Meeting, zone: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let time = |t: i64| {
        DateTime::from_timestamp(t, 0)
            .map(|t| t.with_timezone(zone).format("%H:%M").to_string())
            .unwrap_or_default()
    };
    let times = format!("{}–{}", time(m.start), time(m.end));
    match m.location.as_deref().map(str::trim) {
        Some(place) if !place.is_empty() => format!("{times} · {place}"),
        _ => times,
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use depesha_core::calendar::Wall;
    use serde_json::json;

    use super::*;
    use crate::calendar::Failed;
    use crate::error::CmdError;
    use crate::lang::{self, Lang};

    const MINUTE: i64 = 60;

    fn at(hour: u32, minute: u32) -> i64 {
        Utc.with_ymd_and_hms(2026, 12, 9, hour, minute, 0).unwrap().timestamp()
    }

    fn wall(hour: u32, all_day: bool) -> Wall {
        Wall {
            year: 2026,
            month: 12,
            day: 9,
            hour,
            minute: 0,
            all_day,
            zone: Some("UTC".into()),
            offset: Some(0),
        }
    }

    fn event(account_id: &str, id: &str, hour: u32) -> Event {
        Event {
            account_id: account_id.into(),
            id: id.into(),
            change_key: None,
            uid: None,
            title: format!("Meeting {id}"),
            start: wall(hour, false),
            end: wall(hour + 1, false),
            all_day: false,
            location: None,
            link: None,
            description: None,
            organizer: None,
            mine: Mine::Accepted,
            cancelled: false,
            calendar: None,
            sequence: None,
        }
    }

    fn answered(events: Vec<Event>) -> Span {
        Span {
            events,
            failed: Vec::new(),
            calendars: Vec::new(),
        }
    }

    fn ids(told: &[Meeting]) -> Vec<String> {
        told.iter().map(|m| m.id.clone()).collect()
    }

    fn plan_of(events: Vec<Event>) -> Plan {
        let mut plan = Plan::default();
        plan.took(answered(events));
        plan
    }

    // A step with the reminders on and no «Do not disturb».
    fn due(plan: &mut Plan, now: i64, lead: i64) -> Vec<Meeting> {
        plan.step(now, Some(lead), true)
    }

    #[test]
    fn a_meeting_is_due_the_lead_before_it_starts() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "four", 16), event("a", "five", 17)]);
        assert!(due(&mut plan, at(15, 49), lead).is_empty());
        assert_eq!(plan.next(at(15, 49), lead), Some(at(15, 50)));
        assert_eq!(ids(&due(&mut plan, at(15, 50), lead)), ["four"]);
        assert_eq!(plan.next(at(15, 50), lead), Some(at(16, 50)));
        // Another lead moves the moments of the meetings already asked.
        assert_eq!(plan.next(at(15, 50), 30 * MINUTE), Some(at(16, 30)));
    }

    #[test]
    fn declined_cancelled_and_all_day_meetings_are_not_reminded() {
        let mut declined = event("a", "declined", 16);
        declined.mine = Mine::Declined;
        let mut cancelled = event("a", "cancelled", 16);
        cancelled.cancelled = true;
        let mut all_day = event("a", "all-day", 16);
        all_day.all_day = true;
        let mut whole_day = event("a", "whole-day", 16);
        whole_day.start = wall(0, true);
        let mut tentative = event("a", "tentative", 16);
        tentative.mine = Mine::Tentative;
        let events = vec![
            declined,
            cancelled,
            all_day,
            whole_day,
            tentative,
            event("a", "kept", 16),
        ];
        let mut plan = plan_of(events);
        assert_eq!(ids(&due(&mut plan, at(15, 55), 10 * MINUTE)), ["tentative", "kept"]);
    }

    #[test]
    fn a_meeting_is_reminded_once_and_again_when_it_moves() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "m", 16)]);
        assert_eq!(ids(&due(&mut plan, at(15, 50), lead)), ["m"]);
        assert!(due(&mut plan, at(15, 51), lead).is_empty());
        assert_eq!(plan.next(at(15, 51), lead), None);
        plan.took(answered(vec![event("a", "m", 16)]));
        assert!(due(&mut plan, at(15, 55), lead).is_empty());
        // Moved to another hour, it is another meeting for the reminder.
        plan.took(answered(vec![event("a", "m", 17)]));
        assert_eq!(ids(&due(&mut plan, at(16, 50), lead)), ["m"]);
    }

    #[test]
    fn a_moment_missed_while_asleep_still_reminds_before_the_start() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "m", 16), event("a", "gone", 15)]);
        // Asleep from 14:30 to 15:58: «gone» started meanwhile, «m» has not yet.
        assert_eq!(ids(&due(&mut plan, at(15, 58), lead)), ["m"]);
        let mut late = plan_of(vec![event("a", "m", 16)]);
        assert!(due(&mut late, at(16, 0), lead).is_empty());
        // Asked for the first time inside the lead, it is due at once.
        let mut first = plan_of(vec![event("a", "m", 16)]);
        assert_eq!(ids(&due(&mut first, at(15, 55), lead)), ["m"]);
    }

    #[test]
    fn a_mailbox_that_did_not_answer_keeps_its_meetings_of_the_last_answer() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "one", 16), event("b", "two", 16)]);
        plan.took(Span {
            events: vec![event("a", "three", 17)],
            failed: vec![Failed {
                account_id: "b".into(),
                calendar: None,
                href: None,
                // A secret the keyring did not give: the mailbox was not even asked.
                error: CmdError::new(ErrorKind::Keyring, "locked"),
            }],
            calendars: Vec::new(),
        });
        assert_eq!(ids(&due(&mut plan, at(15, 50), lead)), ["two"]);
        assert_eq!(ids(&due(&mut plan, at(16, 50), lead)), ["three"]);
    }

    #[test]
    fn a_calendar_that_did_not_answer_keeps_its_own_meetings_of_the_last_answer() {
        let lead = 10 * MINUTE;
        let of = |calendar: &str, id: &str, hour: u32| Event {
            calendar: Some(calendar.into()),
            ..event("a", id, hour)
        };
        let mut plan = plan_of(vec![
            of("/home/", "one", 16),
            of("/work/", "two", 17),
            of("/work/", "dropped", 18),
        ]);
        for _ in 0..2 {
            plan.took(Span {
                events: vec![of("/work/", "two", 17), of("/work/", "new", 19)],
                failed: vec![Failed {
                    account_id: "a".into(),
                    calendar: Some("Дом".into()),
                    href: Some("/home/".into()),
                    error: CmdError::new(ErrorKind::Other, "403"),
                }],
                calendars: Vec::new(),
            });
        }
        assert_eq!(ids(&plan.meetings), ["one", "two", "new"]);
        assert_eq!(ids(&due(&mut plan, at(15, 50), lead)), ["one"]);
    }

    fn settings(disabled: &[&str], own: Option<serde_json::Value>) -> Settings {
        let mut s = Settings {
            disabled_plugins: disabled.iter().map(|&p| p.to_owned()).collect(),
            ..Settings::default()
        };
        if let Some(own) = own {
            s.plugin_settings.insert("calendar".into(), own);
        }
        s
    }

    #[test]
    fn nothing_is_reminded_while_the_plugin_or_its_reminders_are_off() {
        assert_eq!(lead(&settings(&[], None)), Some(10 * MINUTE));
        assert_eq!(
            lead(&settings(&["snooze"], Some(json!({ "lead": 30 })))),
            Some(30 * MINUTE)
        );
        assert_eq!(lead(&settings(&["calendar"], None)), None);
        assert_eq!(lead(&settings(&[], Some(json!({ "remind": false, "lead": 5 })))), None);
        assert_eq!(
            lead(&settings(&[], Some(json!({ "remind": true, "lead": 5 })))),
            Some(5 * MINUTE)
        );
        // A lead the settings cannot give falls back to the default.
        for odd in [json!(0), json!(-5), json!(600), json!("15"), json!(null)] {
            assert_eq!(
                lead(&settings(&[], Some(json!({ "lead": odd })))),
                Some(10 * MINUTE),
                "{odd}"
            );
        }
    }

    #[test]
    fn the_reminder_reaches_the_window_in_its_shape() {
        let mut m = meeting_at(0, "Sync", None);
        let sent = |m: &Meeting| serde_json::to_value(reminder(m, "T".into(), "B".into())).unwrap();
        assert_eq!(sent(&m), json!({ "title": "T", "body": "B", "link": null }));
        m.link = Some("https://telemost.yandex.ru/j/1".into());
        assert_eq!(
            sent(&m),
            json!({ "title": "T", "body": "B", "link": "https://telemost.yandex.ru/j/1" })
        );
    }

    fn meeting_at(start: i64, title: &str, location: Option<&str>) -> Meeting {
        Meeting {
            account_id: "a".into(),
            id: "m".into(),
            uid: None,
            title: title.into(),
            location: location.map(Into::into),
            start,
            end: start + 3600,
            calendar: None,
            link: None,
        }
    }

    #[test]
    fn the_heading_counts_the_minutes_left() {
        let start = at(16, 0);
        let m = meeting_at(start, "Созвон с подрядчиком", None);
        lang::pin(Lang::Ru);
        assert_eq!(heading(&m, start - 10 * MINUTE), "Через 10 минут: Созвон с подрядчиком");
        assert_eq!(heading(&m, start - MINUTE), "Через 1 минуту: Созвон с подрядчиком");
        assert_eq!(heading(&m, start - 2 * MINUTE), "Через 2 минуты: Созвон с подрядчиком");
        assert_eq!(heading(&m, start - 5 * MINUTE), "Через 5 минут: Созвон с подрядчиком");
        assert_eq!(
            heading(&m, start - 21 * MINUTE),
            "Через 21 минуту: Созвон с подрядчиком"
        );
        // A part of a minute counts as a whole one: «in 0 minutes» says nothing.
        assert_eq!(
            heading(&m, start - 9 * MINUTE - 1),
            "Через 10 минут: Созвон с подрядчиком"
        );
        assert_eq!(heading(&m, start - 20), "Через 1 минуту: Созвон с подрядчиком");
        assert_eq!(
            heading(&meeting_at(start, " ", None), start - 600),
            "Через 10 минут: (без названия)"
        );
        lang::pin(Lang::En);
        assert_eq!(heading(&m, start - MINUTE), "In 1 minute: Созвон с подрядчиком");
        assert_eq!(heading(&m, start - 10 * MINUTE), "In 10 minutes: Созвон с подрядчиком");
    }

    #[test]
    fn the_body_has_the_local_times_and_the_place() {
        let msk = FixedOffset::east_opt(3 * 3600).unwrap();
        let m = meeting_at(at(13, 0), "x", Some("Переговорная 3"));
        assert_eq!(when(&m, &msk), "16:00–17:00 · Переговорная 3");
        assert_eq!(when(&meeting_at(at(13, 0), "x", None), &Utc), "13:00–14:00");
        assert_eq!(when(&meeting_at(at(13, 0), "x", Some("  ")), &Utc), "13:00–14:00");
    }

    #[test]
    fn the_walls_of_exchange_are_read_as_utc() {
        assert_eq!(instant(&wall(16, false)), Some(at(16, 0)));
        let m = meeting(event("a", "m", 16)).unwrap();
        assert_eq!((m.start, m.end, m.title.as_str()), (at(16, 0), at(17, 0), "Meeting m"));
    }

    #[test]
    fn the_reminder_of_a_meeting_with_a_call_carries_its_link() {
        let call = Event {
            link: Some("https://telemost.yandex.ru/j/123".into()),
            ..event("a", "call", 16)
        };
        let mut plan = plan_of(vec![call, event("a", "room", 16)]);
        let told = due(&mut plan, at(15, 50), 10 * MINUTE);
        let links: Vec<Option<&str>> = told.iter().map(|m| m.link.as_deref()).collect();
        assert_eq!(links, [Some("https://telemost.yandex.ru/j/123"), None]);
    }

    #[test]
    fn a_call_link_that_is_not_a_web_one_is_left_out_of_the_reminder() {
        for link in ["https://", "https://a b", "javascript:alert(1)", ""] {
            let e = Event {
                link: Some(link.into()),
                ..event("a", "call", 16)
            };
            assert_eq!(meeting(e).unwrap().link, None, "{link}");
        }
    }

    #[test]
    fn do_not_disturb_holds_a_reminder_back_until_it_ends() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "four", 16), event("a", "five", 17)]);
        // «Do not disturb» from 15:50 to 16:55: «four» starts meanwhile, «five» does not.
        assert!(plan.step(at(15, 50), Some(lead), false).is_empty());
        assert!(plan.step(at(16, 50), Some(lead), false).is_empty());
        assert_eq!(ids(&plan.step(at(16, 55), Some(lead), true)), ["five"]);
    }

    #[test]
    fn nothing_is_told_while_the_reminders_are_off_and_nothing_is_lost_to_it() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "m", 16)]);
        assert!(plan.step(at(15, 50), None, true).is_empty());
        assert!(plan.reminded.is_empty());
        assert_eq!(ids(&plan.step(at(15, 52), Some(lead), true)), ["m"]);
    }

    #[test]
    fn a_reminded_meeting_is_forgotten_once_it_started() {
        let lead = 10 * MINUTE;
        let mut plan = plan_of(vec![event("a", "m", 16)]);
        due(&mut plan, at(15, 50), lead);
        assert_eq!(plan.reminded.len(), 1);
        plan.step(at(15, 59), None, true);
        assert_eq!(plan.reminded.len(), 1);
        plan.step(at(16, 0), None, true);
        assert!(plan.reminded.is_empty());
    }

    #[test]
    fn a_meeting_in_two_mailboxes_is_told_once() {
        let lead = 10 * MINUTE;
        let with_uid = |account: &str, id: &str, hour: u32, uid: Option<&str>| Event {
            uid: uid.map(Into::into),
            ..event(account, id, hour)
        };
        let mut plan = plan_of(vec![
            with_uid("a", "a1", 16, Some("u1")),
            with_uid("b", "b1", 16, Some("u1")),
            with_uid("a", "a2", 16, None),
            with_uid("b", "b2", 16, None),
            with_uid("a", "a3", 17, Some("u1")),
        ]);
        assert_eq!(ids(&due(&mut plan, at(15, 50), lead)), ["a1", "a2", "b2"]);
        // Another time of a repeated meeting has the same `uid` and is told too.
        assert_eq!(ids(&due(&mut plan, at(16, 50), lead)), ["a3"]);
        // A mailbox that answers late does not tell again of what the other one told.
        plan.took(answered(vec![with_uid("c", "c1", 17, Some("u1"))]));
        assert!(due(&mut plan, at(16, 51), lead).is_empty());
    }

    #[test]
    fn only_a_mailbox_cut_off_by_its_network_brings_the_next_ask_sooner() {
        let failed = |kind| Failed {
            account_id: "a".into(),
            calendar: None,
            href: None,
            error: CmdError::new(kind, "x"),
        };
        assert!(!network_failed(&[]));
        assert!(network_failed(&[failed(ErrorKind::Auth), failed(ErrorKind::Network)]));
        for kind in [
            ErrorKind::Auth,
            ErrorKind::RateLimited,
            ErrorKind::Certificate,
            ErrorKind::Keyring,
            ErrorKind::Other,
        ] {
            assert!(!network_failed(&[failed(kind)]), "{kind:?}");
        }
    }

    #[test]
    fn after_a_round_a_mailbox_did_not_answer_the_next_comes_sooner() {
        let after: Vec<i64> = [0, 1, 2, 3, 4, 5, u32::MAX].into_iter().map(ask_after).collect();
        assert_eq!(after, [300, 60, 120, 240, 300, 300, 300]);
    }
}
