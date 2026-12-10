//! The meetings of the Exchange mailboxes for the calendar plugin.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, Months, Utc};
use depesha_calendar::Event;
use depesha_core::account::Account;
use depesha_core::calendar::Wall;
use depesha_core::ews::Session;
use depesha_core::mail::Conn;
use depesha_core::{Error, ErrorKind, mailbox_tag};
use serde::Serialize;

use crate::error::{CmdError, CmdResult};
use crate::state::{AppState, lock};
use crate::tr;
use crate::worker::kind_needs_user;

type Slot<S> = Arc<tokio::sync::Mutex<Option<S>>>;

/// An EWS session per account id, kept between calls. The map's lock only finds a mailbox's
/// slot; a call waits on the slot, so a mailbox never has two sessions at once.
pub struct Service<S = Session> {
    sessions: Mutex<HashMap<String, Slot<S>>>,
    // Mailboxes the background does not ask: an ask of theirs was refused for a reason only the
    // user can fix (a wrong password). NTLM authorises the connection, not the request, so the
    // worker may not be paused yet while a new connect of ours is refused.
    held: Mutex<HashSet<String>>,
}

impl<S> Default for Service<S> {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            held: Mutex::default(),
        }
    }
}

impl<S> Service<S> {
    /// Drops the mailbox's session and lets the background ask it again: its settings changed,
    /// or the mailbox is gone.
    pub fn forget(&self, account_id: &str) {
        lock(&self.sessions).remove(account_id);
        lock(&self.held).remove(account_id);
    }

    fn slot(&self, account_id: &str) -> Slot<S> {
        lock(&self.sessions).entry(account_id.to_owned()).or_default().clone()
    }
}

#[derive(Debug, Serialize)]
pub struct Span {
    pub events: Vec<Event>,
    /// Mailboxes that did not answer: one does not hide the meetings of the others.
    pub failed: Vec<Failed>,
}

#[derive(Debug, Serialize)]
pub struct Failed {
    pub account_id: String,
    pub error: CmdError,
}

/// The meetings between `from` and `to` (unix seconds) of every Exchange mailbox.
pub async fn events(state: &Arc<AppState>, from: i64, to: i64) -> CmdResult<Span> {
    let (from, to) = window(from, to)?;
    Ok(ask_all(&state.calendar, exchange(state), from, to, |_| true).await)
}

/// The same for work nobody asked for just now, of the mailboxes `running` lets through by id.
/// The others, and the mailboxes held, are neither asked nor failed.
pub async fn background_events(
    state: &Arc<AppState>,
    from: i64,
    to: i64,
    running: impl Fn(&str) -> bool,
) -> CmdResult<Span> {
    let (from, to) = window(from, to)?;
    Ok(ask_background(&state.calendar, exchange(state), from, to, running).await)
}

fn exchange(state: &Arc<AppState>) -> Vec<Exchange> {
    let mailboxes: Vec<Exchange> = lock(&state.config)
        .accounts
        .iter()
        .filter(|a| a.ews.is_some())
        .map(|a| Exchange {
            state: state.clone(),
            account: a.clone(),
        })
        .collect();
    lock(&state.calendar.sessions).retain(|id, _| mailboxes.iter().any(|m| m.account.id == *id));
    mailboxes
}

// Exchange refuses a `CalendarView` longer than two years (ErrorCalendarViewRangeTooBig), and
// its dates have four-digit years.
fn window(from: i64, to: i64) -> CmdResult<(DateTime<Utc>, DateTime<Utc>)> {
    let (Some(from), Some(to)) = (DateTime::from_timestamp(from, 0), DateTime::from_timestamp(to, 0)) else {
        return Err(window_error());
    };
    let too_long = from
        .checked_add_months(Months::new(24))
        .is_none_or(|longest| to > longest);
    if from >= to || too_long || from.year() < 1 || to.year() > 9999 {
        return Err(window_error());
    }
    Ok((from, to))
}

fn window_error() -> CmdError {
    CmdError::new(
        ErrorKind::BadRequest,
        tr!("the period of the calendar is wrong", "период календаря задан неверно"),
    )
}

// A mailbox apart from the app, so that the tests need neither the app nor Exchange.
trait Mailbox: Send + Sync + 'static {
    type Session: Send + 'static;

    fn id(&self) -> &str;

    fn connect(&self) -> impl Future<Output = depesha_core::Result<Self::Session>> + Send;

    fn events(
        &self,
        session: &mut Self::Session,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> impl Future<Output = depesha_core::Result<Vec<Event>>> + Send;
}

struct Exchange {
    state: Arc<AppState>,
    account: Account,
}

impl Mailbox for Exchange {
    type Session = Session;

    fn id(&self) -> &str {
        &self.account.id
    }

    async fn connect(&self) -> depesha_core::Result<Session> {
        match self.state.connect(&self.account).await? {
            Conn::Ews(s) => Ok(s),
            // Only a mailbox with `ews` set is asked, and it always connects over EWS.
            Conn::Imap(_) => Err(Error::Protocol("the mailbox is not on Exchange".into())),
        }
    }

    async fn events(
        &self,
        session: &mut Session,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> depesha_core::Result<Vec<Event>> {
        depesha_calendar::ews::events(session, &self.account.id, from, to).await
    }
}

async fn ask_background<M: Mailbox>(
    service: &Service<M::Session>,
    mailboxes: Vec<M>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    running: impl Fn(&str) -> bool,
) -> Span {
    let asked = |id: &str| running(id) && !lock(&service.held).contains(id);
    let span = ask_all(service, mailboxes, from, to, asked).await;
    let refused = span.failed.iter().filter(|f| kind_needs_user(f.error.kind));
    lock(&service.held).extend(refused.map(|f| f.account_id.clone()));
    span
}

// The mailboxes are asked at once, so a slow one does not hold the others up. The order of the
// answer does not depend on which mailbox answers first.
async fn ask_all<M: Mailbox>(
    service: &Service<M::Session>,
    mailboxes: Vec<M>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    asked: impl Fn(&str) -> bool,
) -> Span {
    let mailboxes: Vec<M> = mailboxes.into_iter().filter(|m| asked(m.id())).collect();
    let ids: Vec<String> = mailboxes.iter().map(|m| m.id().to_owned()).collect();
    let mut set = tokio::task::JoinSet::new();
    for (i, mailbox) in mailboxes.into_iter().enumerate() {
        let slot = service.slot(mailbox.id());
        set.spawn(async move { (i, ask(&slot, &mailbox, from, to).await) });
    }
    let mut results: Vec<Option<depesha_core::Result<Vec<Event>>>> = ids.iter().map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((i, result)) => results[i] = Some(result),
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            // Nothing aborts these tasks: one that went away went with the runtime.
            Err(_) => {}
        }
    }
    let mut span = Span {
        events: Vec::new(),
        failed: Vec::new(),
    };
    for (account_id, result) in ids.into_iter().zip(results) {
        match result.unwrap_or(Err(Error::Closed)) {
            Ok(events) => span.events.extend(events),
            Err(e) => span.failed.push(Failed {
                account_id,
                error: e.into(),
            }),
        }
    }
    span.events.sort_by(|a, b| {
        instant(&a.start)
            .cmp(&instant(&b.start))
            .then_with(|| a.account_id.cmp(&b.account_id))
            .then_with(|| a.id.cmp(&b.id))
    });
    span
}

// The walls of Exchange are all in UTC, so their fields sort as instants.
fn instant(w: &Wall) -> (i32, u32, u32, u32, u32) {
    (w.year, w.month, w.day, w.hour, w.minute)
}

// A kept session may carry an OAuth bearer that ran out after it was opened (the bearer is fixed
// at connect, and only a new connect refreshes it) or a connection the server forgot. So a kept
// session that fails other than with an answer of Exchange is replaced once. A session opened
// for this call is not retried.
async fn ask<M: Mailbox>(
    slot: &Slot<M::Session>,
    mailbox: &M,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> depesha_core::Result<Vec<Event>> {
    let mut slot = slot.lock().await;
    // Out of the slot while in use: a call dropped halfway leaves behind no session with a
    // request sent and its answer unread.
    if let Some(mut session) = slot.take() {
        let result = mailbox.events(&mut session, from, to).await;
        match result {
            // Kind and tag only: the error's words may quote the server's answer (#191).
            Err(e) if !serves(&e) => tracing::debug!(
                account = %mailbox_tag(mailbox.id()),
                kind = e.kind().as_str(),
                tag = e.tag(),
                "calendar: the kept EWS session failed, opening another"
            ),
            result => {
                *slot = Some(session);
                return result;
            }
        }
    }
    let mut session = mailbox.connect().await?;
    let result = mailbox.events(&mut session, from, to).await;
    if result.as_ref().err().is_none_or(serves) {
        *slot = Some(session);
    }
    result
}

// An answer of Exchange itself (ErrorServerBusy, a range it refuses) says nothing against the session.
fn serves(e: &Error) -> bool {
    matches!(e, Error::Ews { .. })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use chrono::TimeZone;
    use depesha_calendar::Mine;

    use super::*;

    #[derive(Default)]
    struct Script {
        connect_fails: bool,
        // Sessions are numbered from 1 in the order they are opened.
        opened: usize,
        // What `events` answers, in the order of asking; then an empty calendar.
        answers: VecDeque<depesha_core::Result<Vec<Event>>>,
        // The session each `events` was asked over.
        asked: Vec<usize>,
    }

    #[derive(Clone)]
    struct Fake {
        id: &'static str,
        script: Arc<Mutex<Script>>,
    }

    impl Mailbox for Fake {
        type Session = usize;

        fn id(&self) -> &str {
            self.id
        }

        async fn connect(&self) -> depesha_core::Result<usize> {
            // Long enough for a second call to come while this one connects.
            tokio::time::sleep(Duration::from_millis(20)).await;
            let mut script = lock(&self.script);
            if script.connect_fails {
                return Err(Error::Timeout("connect"));
            }
            script.opened += 1;
            Ok(script.opened)
        }

        async fn events(
            &self,
            session: &mut usize,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
        ) -> depesha_core::Result<Vec<Event>> {
            let mut script = lock(&self.script);
            script.asked.push(*session);
            script.answers.pop_front().unwrap_or_else(|| Ok(Vec::new()))
        }
    }

    fn fake(id: &'static str, answers: Vec<depesha_core::Result<Vec<Event>>>) -> Fake {
        Fake {
            id,
            script: Arc::new(Mutex::new(Script {
                answers: answers.into(),
                ..Script::default()
            })),
        }
    }

    fn unreachable(id: &'static str) -> Fake {
        let mailbox = fake(id, Vec::new());
        lock(&mailbox.script).connect_fails = true;
        mailbox
    }

    fn meeting(account_id: &str, id: &str, hour: u32) -> Event {
        let wall = |hour| Wall {
            year: 2026,
            month: 12,
            day: 9,
            hour,
            minute: 0,
            all_day: false,
            zone: Some("UTC".into()),
            offset: Some(0),
        };
        Event {
            account_id: account_id.into(),
            id: id.into(),
            change_key: None,
            uid: None,
            title: String::new(),
            start: wall(hour),
            end: wall(hour + 1),
            all_day: false,
            location: None,
            organizer: None,
            mine: Mine::Unknown,
            cancelled: false,
            calendar: None,
        }
    }

    fn busy() -> Error {
        Error::Ews {
            code: "ErrorServerBusy".into(),
            message: "busy".into(),
            back_off: None,
        }
    }

    async fn ask_once(service: &Service<usize>, mailboxes: &[&Fake]) -> Span {
        ask_only(service, mailboxes, |_| true).await
    }

    async fn ask_only(service: &Service<usize>, mailboxes: &[&Fake], asked: impl Fn(&str) -> bool) -> Span {
        let from = Utc.with_ymd_and_hms(2026, 12, 6, 21, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 13, 21, 0, 0).unwrap();
        let mailboxes = mailboxes.iter().map(|&m| m.clone()).collect();
        ask_all(service, mailboxes, from, to, asked).await
    }

    fn ids(span: &Span) -> Vec<&str> {
        span.events.iter().map(|e| e.id.as_str()).collect()
    }

    fn failed(span: &Span) -> Vec<&str> {
        span.failed.iter().map(|f| f.account_id.as_str()).collect()
    }

    fn opened_and_asked(mailbox: &Fake) -> (usize, Vec<usize>) {
        let script = lock(&mailbox.script);
        (script.opened, script.asked.clone())
    }

    #[tokio::test]
    async fn a_failing_mailbox_does_not_hide_the_others_and_the_meetings_come_in_time_order() {
        let a = fake("a", vec![Ok(vec![meeting("a", "late", 15)])]);
        let b = unreachable("b");
        let c = fake("c", vec![Ok(vec![meeting("c", "noon", 12), meeting("c", "early", 9)])]);
        let d = unreachable("d");
        let span = ask_once(&Service::default(), &[&a, &b, &c, &d]).await;
        assert_eq!(ids(&span), ["early", "noon", "late"]);
        assert_eq!(failed(&span), ["b", "d"]);
        assert_eq!(span.failed[0].error.kind, ErrorKind::Network);
    }

    async fn background(service: &Service<usize>, mailboxes: &[&Fake]) -> Span {
        let from = Utc.with_ymd_and_hms(2026, 12, 9, 15, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 9, 17, 0, 0).unwrap();
        let mailboxes = mailboxes.iter().map(|&m| m.clone()).collect();
        ask_background(service, mailboxes, from, to, |_| true).await
    }

    // A wrong password tried again and again locks an AD account.
    #[tokio::test]
    async fn a_mailbox_refused_in_the_background_is_held_from_it_until_forgotten() {
        let service = Service::default();
        let refused = Error::Auth("wrong password".into());
        let a = fake(
            "a",
            vec![
                Err(refused),
                Ok(vec![meeting("a", "m", 9)]),
                Ok(vec![meeting("a", "m", 9)]),
            ],
        );
        let b = unreachable("b");
        let first = background(&service, &[&a, &b]).await;
        assert_eq!(failed(&first), ["a", "b"]);
        let second = background(&service, &[&a, &b]).await;
        assert_eq!(failed(&second), ["b"], "a network failure is not held");
        assert_eq!(opened_and_asked(&a), (1, vec![1]));
        // The user's own look at the calendar asks it all the same.
        assert_eq!(ids(&ask_once(&service, &[&a]).await), ["m"]);
        assert_eq!(opened_and_asked(&a), (2, vec![1, 2]));
        assert!(background(&service, &[&a]).await.events.is_empty());
        service.forget("a");
        assert_eq!(ids(&background(&service, &[&a]).await), ["m"]);
        assert_eq!(opened_and_asked(&a), (3, vec![1, 2, 3]));
    }

    // The background passes over a paused mailbox: a wrong password tried there locks an AD account.
    #[tokio::test]
    async fn a_mailbox_left_out_is_neither_asked_nor_failed() {
        let a = fake("a", vec![Ok(vec![meeting("a", "m", 9)])]);
        let paused = fake("b", vec![Ok(vec![meeting("b", "n", 10)])]);
        let span = ask_only(&Service::default(), &[&a, &paused], |id| id != "b").await;
        assert_eq!(ids(&span), ["m"]);
        assert!(span.failed.is_empty());
        assert_eq!(opened_and_asked(&paused), (0, Vec::new()));
    }

    #[tokio::test]
    async fn a_kept_session_that_lost_its_connection_or_login_is_replaced_once() {
        for lost in [Error::Closed, Error::Auth("the token has expired".into())] {
            let service = Service::default();
            let a = fake("a", vec![Ok(Vec::new()), Err(lost), Ok(vec![meeting("a", "m", 9)])]);
            ask_once(&service, &[&a]).await;
            let span = ask_once(&service, &[&a]).await;
            assert!(span.failed.is_empty());
            assert_eq!(ids(&span), ["m"]);
            assert_eq!(opened_and_asked(&a), (2, vec![1, 1, 2]));
        }
    }

    #[tokio::test]
    async fn a_session_opened_for_the_call_is_not_retried_nor_kept() {
        let service = Service::default();
        let a = fake("a", vec![Err(Error::Closed)]);
        let span = ask_once(&service, &[&a]).await;
        assert_eq!(failed(&span), ["a"]);
        assert_eq!(opened_and_asked(&a), (1, vec![1]));

        ask_once(&service, &[&a]).await;
        assert_eq!(opened_and_asked(&a), (2, vec![1, 2]));
    }

    #[tokio::test]
    async fn an_answer_of_exchange_keeps_the_session() {
        let service = Service::default();
        let a = fake("a", vec![Err(busy()), Err(busy()), Ok(vec![meeting("a", "m", 9)])]);
        assert_eq!(failed(&ask_once(&service, &[&a]).await), ["a"]);
        assert_eq!(failed(&ask_once(&service, &[&a]).await), ["a"]);
        assert_eq!(ids(&ask_once(&service, &[&a]).await), ["m"]);
        assert_eq!(opened_and_asked(&a), (1, vec![1, 1, 1]));
    }

    #[tokio::test]
    async fn two_calls_at_once_share_the_session_of_a_mailbox() {
        let service = Service::default();
        let a = fake(
            "a",
            vec![Ok(vec![meeting("a", "m", 9)]), Ok(vec![meeting("a", "m", 9)])],
        );
        let both = [&a];
        let (one, two) = tokio::join!(ask_once(&service, &both), ask_once(&service, &both));
        assert_eq!((ids(&one), ids(&two)), (vec!["m"], vec!["m"]));
        assert_eq!(opened_and_asked(&a), (1, vec![1, 1]));
    }

    #[tokio::test]
    async fn a_forgotten_mailbox_opens_a_new_session() {
        let service = Service::default();
        let a = fake("a", Vec::new());
        ask_once(&service, &[&a]).await;
        service.forget("a");
        ask_once(&service, &[&a]).await;
        assert_eq!(opened_and_asked(&a), (2, vec![1, 2]));
    }

    #[test]
    fn a_window_over_two_years_or_beyond_the_years_of_ews_is_refused() {
        let day = 86_400;
        // 2026-12-06T21:00Z; 24 months on is 2028-12-06.
        let from = 1_796_590_800;
        // 0001-01-01T00:00Z and 10000-01-01T00:00Z.
        let year_one = -62_135_596_800;
        let year_10000 = 253_402_300_800;
        for (start, end) in [
            (from, from + 7 * day),
            (from, from + 730 * day),
            (year_one, year_one + day),
            (year_10000 - day, year_10000 - 60),
        ] {
            assert!(window(start, end).is_ok(), "{start}..{end}");
        }
        for (start, end) in [
            (from, from),
            (from + day, from),
            (from, from + 732 * day),
            (year_one - day, year_one + day),
            (year_10000 - day, year_10000 + day),
            (i64::MAX, i64::MAX),
        ] {
            let refused = window(start, end).err().map(|e| e.kind);
            assert_eq!(refused, Some(ErrorKind::BadRequest), "{start}..{end}");
        }
    }
}
