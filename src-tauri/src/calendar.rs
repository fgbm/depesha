//! The meetings of the mailboxes with a calendar for the calendar plugin: Exchange over EWS, and
//! Yandex over CalDAV with an app password the user gives once.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, Local, Months, TimeZone, Utc};
use depesha_calendar::Event;
use depesha_calendar::caldav::{self, Auth, CalDav, Calendar};
use depesha_core::account::Account;
use depesha_core::calendar::Wall;
use depesha_core::ews::Session;
use depesha_core::mail::Conn;
use depesha_core::{Error, ErrorKind, Say, mailbox_tag};
use serde::Serialize;
use serde_json::Value;

use crate::config::Settings;
use crate::error::{CmdError, CmdResult};
use crate::secrets::{self, calendar_key};
use crate::state::{AppState, lock};
use crate::tr;
use crate::worker::kind_needs_user;

const PLUGIN: &str = "calendar";
// The mailboxes of Yandex 360 domains use these hosts too.
const YANDEX_IMAP: [&str; 2] = ["imap.yandex.ru", "imap.yandex.com"];

type Slot<S> = Arc<tokio::sync::Mutex<Option<S>>>;

/// A session per account id, kept between calls. The map's lock only finds a mailbox's
/// slot; a call waits on the slot, so a mailbox never has two sessions at once.
pub struct Service<S = Live> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Exchange,
    Yandex,
}

// The one rule that tells the mailboxes with a calendar apart; another kind (Google) starts here.
fn kind(account: &Account) -> Option<Kind> {
    if account.ews.is_some() {
        Some(Kind::Exchange)
    } else if YANDEX_IMAP
        .iter()
        .any(|host| account.imap.host.eq_ignore_ascii_case(host))
    {
        Some(Kind::Yandex)
    } else {
        None
    }
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub account_id: String,
    pub kind: Kind,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    NeedsPassword,
    // The background met a refused login: the app password was revoked.
    Refused,
}

// Exchange logs in as the mailbox does, so its calendar is always ready.
fn state_of(kind: Kind, has_secret: bool, held: bool) -> State {
    match kind {
        Kind::Exchange => State::Ready,
        Kind::Yandex if !has_secret => State::NeedsPassword,
        Kind::Yandex if held => State::Refused,
        Kind::Yandex => State::Ready,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CalendarOf {
    pub account_id: String,
    // The path on the mailbox's CalDAV server, as `Event::calendar` gives it.
    pub href: String,
    pub name: String,
}

fn calendars_of(account_id: &str, calendars: Vec<Calendar>) -> Vec<CalendarOf> {
    calendars
        .into_iter()
        .map(|c| CalendarOf {
            account_id: account_id.to_owned(),
            href: c.href,
            name: c.name,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct Span {
    pub events: Vec<Event>,
    /// Mailboxes and calendars that did not answer: one does not hide the meetings of the others.
    pub failed: Vec<Failed>,
    // Every calendar of the CalDAV mailboxes asked, hidden ones too, in the server's order: a
    // calendar keeps its place among its mailbox's, and so its shade, whatever is ticked.
    pub calendars: Vec<CalendarOf>,
}

#[derive(Debug, Serialize)]
pub struct Failed {
    pub account_id: String,
    // The name of the calendar that did not answer; none when the whole mailbox did not.
    pub calendar: Option<String>,
    pub error: CmdError,
}

/// The meetings between `from` and `to` (unix seconds) of every mailbox with a calendar.
pub async fn events(state: &Arc<AppState>, from: i64, to: i64) -> CmdResult<Span> {
    let (from, to) = window(from, to)?;
    Ok(ask_all(&state.calendar, sources(state).await, from, to, |_| true).await)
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
    Ok(ask_background(&state.calendar, sources(state).await, from, to, running).await)
}

pub async fn status(state: &Arc<AppState>) -> CmdResult<Vec<Status>> {
    let mut all = Vec::new();
    for account in state.accounts() {
        let Some(kind) = kind(&account) else {
            continue;
        };
        let has_secret = kind == Kind::Yandex && secrets::get(&calendar_key(&account.id)).await?.is_some();
        let held = lock(&state.calendar.held).contains(&account.id);
        all.push(Status {
            state: state_of(kind, has_secret, held),
            account_id: account.id,
            kind,
        });
    }
    Ok(all)
}

// The app password is kept only once Yandex lists the calendars with it. A refused one comes
// back as the error of a refused login.
pub async fn connect(state: &Arc<AppState>, account_id: &str, password: &str) -> CmdResult<Vec<CalendarOf>> {
    let account = state.account(account_id)?;
    if kind(&account) != Some(Kind::Yandex) {
        return Err(no_password());
    }
    let password = password.trim();
    let calendars = client(&account, password)?.calendars().await?;
    secrets::set(&calendar_key(account_id), password.to_owned()).await?;
    state.calendar.forget(account_id);
    state.emit("calendar-changed", serde_json::json!({}));
    Ok(calendars_of(account_id, calendars))
}

// Reads the calendars again over the mailbox's session, which keeps them for its next asks.
pub async fn list(state: &Arc<AppState>, account_id: &str) -> CmdResult<Vec<CalendarOf>> {
    let account = state.account(account_id)?;
    match kind(&account) {
        Some(Kind::Exchange) => Ok(Vec::new()),
        Some(Kind::Yandex) => {
            let settings = state.settings();
            let mailbox = Yandex::of(account, &settings).await?.ok_or_else(not_connected)?;
            let slot = state.calendar.slot(account_id);
            let answer = ask(&slot, &Source::Yandex(mailbox), Ask::Calendars).await?;
            Ok(calendars_of(account_id, answer.calendars))
        }
        None => Err(no_password()),
    }
}

fn no_password() -> CmdError {
    CmdError::new(
        ErrorKind::BadRequest,
        tr!(
            "the calendar of this mailbox does not connect with a password",
            "календарь этого ящика не подключается паролем"
        ),
    )
}

fn not_connected() -> CmdError {
    CmdError::new(
        ErrorKind::BadRequest,
        tr!(
            "the calendar of this mailbox is not connected",
            "календарь этого ящика не подключён"
        ),
    )
}

// The mailboxes to ask, in the order of the settings: every Exchange one, and every Yandex one
// whose app password is kept. The sessions of the mailboxes not among them go.
async fn sources(state: &Arc<AppState>) -> Vec<Source> {
    let settings = state.settings();
    let mut sources = Vec::new();
    for account in state.accounts() {
        match kind(&account) {
            Some(Kind::Exchange) => sources.push(Source::Exchange(Exchange {
                state: state.clone(),
                account,
            })),
            Some(Kind::Yandex) => {
                let tag = mailbox_tag(&account.id);
                match Yandex::of(account, &settings).await {
                    Ok(Some(mailbox)) => sources.push(Source::Yandex(mailbox)),
                    Ok(None) => {}
                    Err(e) => tracing::warn!(
                        account = %tag,
                        kind = e.kind.as_str(),
                        tag = e.tag,
                        "calendar: the app password was not read"
                    ),
                }
            }
            None => {}
        }
    }
    lock(&state.calendar.sessions).retain(|id, _| sources.iter().any(|s| s.id() == id));
    sources
}

// The hrefs of the mailbox's calendars the user unticked. The plugin keeps them under `hidden`
// in its settings, a list by account id; anything else there hides nothing.
fn hidden(settings: &Settings, account_id: &str) -> HashSet<String> {
    settings
        .plugin_settings
        .get(PLUGIN)
        .and_then(|own| own.get("hidden"))
        .and_then(|hidden| hidden.get(account_id))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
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

/// The moment of a wall clock, unix seconds. A wall without an offset is read in the reader's own
/// zone, as the interface reads a zone it cannot resolve. None for a date that does not exist or
/// a time the zone skips.
pub fn instant(w: &Wall) -> Option<i64> {
    match w.offset {
        Some(offset) => Utc
            .with_ymd_and_hms(w.year, w.month, w.day, w.hour, w.minute, 0)
            .single()
            .map(|t| t.timestamp() - i64::from(offset)),
        None => Local
            .with_ymd_and_hms(w.year, w.month, w.day, w.hour, w.minute, 0)
            .earliest()
            .map(|t| t.timestamp()),
    }
}

#[derive(Clone, Copy)]
enum Ask {
    Events { from: DateTime<Utc>, to: DateTime<Utc> },
    // The calendars read again from the server.
    Calendars,
}

// A calendar that failed on its own leaves the rest of the mailbox's answer.
#[derive(Default)]
struct Answer {
    events: Vec<Event>,
    // By the name of the calendar.
    failed: Vec<(String, Error)>,
    // Of a CalDAV mailbox, hidden ones too, in the server's order.
    calendars: Vec<Calendar>,
}

impl Answer {
    // A failure of the network or of the login fails the whole mailbox; any other (a 403, a 404)
    // is the calendar's own.
    fn took(&mut self, calendar: &Calendar, result: depesha_core::Result<Vec<Event>>) -> depesha_core::Result<()> {
        match result {
            Ok(events) => self.events.extend(events),
            Err(e) if fails_mailbox(&e) => return Err(e),
            Err(e) => self.failed.push((calendar.name.clone(), e)),
        }
        Ok(())
    }
}

// A certificate or a TLS fault is the server's, not one calendar's.
fn fails_mailbox(e: &Error) -> bool {
    let kind = e.kind();
    kind == ErrorKind::Network || kind_needs_user(kind)
}

// A mailbox apart from the app, so that the tests need neither the app nor a server.
trait Mailbox: Send + Sync + 'static {
    type Session: Send + 'static;

    fn id(&self) -> &str;

    fn connect(&self) -> impl Future<Output = depesha_core::Result<Self::Session>> + Send;

    fn answer(
        &self,
        session: &mut Self::Session,
        ask: Ask,
    ) -> impl Future<Output = depesha_core::Result<Answer>> + Send;
}

enum Source {
    Exchange(Exchange),
    Yandex(Yandex),
}

pub enum Live {
    Exchange(Session),
    Yandex(Dav),
}

impl Mailbox for Source {
    type Session = Live;

    fn id(&self) -> &str {
        match self {
            Self::Exchange(m) => m.id(),
            Self::Yandex(m) => m.id(),
        }
    }

    async fn connect(&self) -> depesha_core::Result<Live> {
        match self {
            Self::Exchange(m) => m.connect().await.map(Live::Exchange),
            Self::Yandex(m) => m.connect().await.map(Live::Yandex),
        }
    }

    async fn answer(&self, session: &mut Live, ask: Ask) -> depesha_core::Result<Answer> {
        match (self, session) {
            (Self::Exchange(m), Live::Exchange(s)) => m.answer(s, ask).await,
            (Self::Yandex(m), Live::Yandex(s)) => m.answer(s, ask).await,
            // A kept session of another kind of server. Not an answer of a server, so `ask`
            // opens another.
            _ => Err(Error::Closed),
        }
    }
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

    // The mailbox has the one calendar, with nothing to list.
    async fn answer(&self, session: &mut Session, ask: Ask) -> depesha_core::Result<Answer> {
        let Ask::Events { from, to } = ask else {
            return Ok(Answer::default());
        };
        let events = depesha_calendar::ews::events(session, &self.account.id, from, to).await?;
        Ok(Answer {
            events,
            ..Answer::default()
        })
    }
}

struct Yandex {
    account: Account,
    password: String,
    hidden: HashSet<String>,
}

// The calendars are read at the session's first ask.
pub struct Dav {
    client: CalDav,
    calendars: Option<Vec<Calendar>>,
}

impl Yandex {
    // None until the user gives the app password.
    async fn of(account: Account, settings: &Settings) -> CmdResult<Option<Self>> {
        let Some(password) = secrets::get(&calendar_key(&account.id)).await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            hidden: hidden(settings, &account.id),
            account,
            password,
        }))
    }
}

fn client(account: &Account, password: &str) -> depesha_core::Result<CalDav> {
    let auth = Auth::Basic {
        user: account.email.trim().to_owned(),
        password: password.to_owned(),
    };
    CalDav::new(caldav::YANDEX, &auth, None)
}

impl Mailbox for Yandex {
    type Session = Dav;

    fn id(&self) -> &str {
        &self.account.id
    }

    async fn connect(&self) -> depesha_core::Result<Dav> {
        Ok(Dav {
            client: client(&self.account, &self.password)?,
            calendars: None,
        })
    }

    async fn answer(&self, dav: &mut Dav, ask: Ask) -> depesha_core::Result<Answer> {
        let kept = dav.calendars.clone().filter(|_| matches!(ask, Ask::Events { .. }));
        let calendars = match kept {
            Some(kept) => kept,
            None => {
                let found = dav.client.calendars().await?;
                dav.calendars = Some(found.clone());
                found
            }
        };
        let mut answer = Answer::default();
        if let Ask::Events { from, to } = ask {
            let me = self.account.own_addresses();
            // One after another: the session has one connection.
            for calendar in calendars.iter().filter(|c| !self.hidden.contains(&c.href)) {
                let result = dav.client.events(&calendar.href, from, to, &self.account.id, &me).await;
                answer.took(calendar, result)?;
            }
        }
        answer.calendars = calendars;
        Ok(answer)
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
    let refused = span
        .failed
        .iter()
        .filter(|f| f.calendar.is_none() && kind_needs_user(f.error.kind));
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
        set.spawn(async move { (i, ask(&slot, &mailbox, Ask::Events { from, to }).await) });
    }
    let mut results: Vec<Option<depesha_core::Result<Answer>>> = ids.iter().map(|_| None).collect();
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
        calendars: Vec::new(),
    };
    for (account_id, result) in ids.into_iter().zip(results) {
        match result.unwrap_or(Err(Error::Closed)) {
            Ok(answer) => {
                span.events.extend(answer.events);
                span.failed.extend(answer.failed.into_iter().map(|(name, e)| Failed {
                    account_id: account_id.clone(),
                    calendar: Some(name),
                    error: e.into(),
                }));
                span.calendars.extend(calendars_of(&account_id, answer.calendars));
            }
            Err(e) => span.failed.push(Failed {
                account_id,
                calendar: None,
                error: e.into(),
            }),
        }
    }
    // A meeting whose moment cannot be told comes last.
    let at = |e: &Event| instant(&e.start).map_or((true, 0), |t| (false, t));
    span.events.sort_by(|a, b| {
        at(a)
            .cmp(&at(b))
            .then_with(|| a.account_id.cmp(&b.account_id))
            .then_with(|| a.id.cmp(&b.id))
    });
    span
}

// A kept session may carry an OAuth bearer that ran out after it was opened (the bearer is fixed
// at connect, and only a new connect refreshes it) or a connection the server forgot. So a kept
// session that fails other than with an answer of the server is replaced once. A session opened
// for this call is not retried.
async fn ask<M: Mailbox>(slot: &Slot<M::Session>, mailbox: &M, what: Ask) -> depesha_core::Result<Answer> {
    let mut slot = slot.lock().await;
    // Out of the slot while in use: a call dropped halfway leaves behind no session with a
    // request sent and its answer unread.
    if let Some(mut session) = slot.take() {
        let result = mailbox.answer(&mut session, what).await;
        match result {
            // Kind and tag only: the error's words may quote the server's answer (#191).
            Err(e) if !serves(&e) => tracing::debug!(
                account = %mailbox_tag(mailbox.id()),
                kind = e.kind().as_str(),
                tag = e.tag(),
                "calendar: the kept session failed, opening another"
            ),
            result => {
                *slot = Some(session);
                return result;
            }
        }
    }
    let mut session = mailbox.connect().await?;
    let result = mailbox.answer(&mut session, what).await;
    if result.as_ref().err().is_none_or(serves) {
        *slot = Some(session);
    }
    result
}

// An answer of the server itself (ErrorServerBusy, a range Exchange refuses, an HTTP status of
// CalDAV) says nothing against the session.
fn serves(e: &Error) -> bool {
    matches!(
        e,
        Error::Ews { .. } | Error::Said(Say::CalendarHttp { .. } | Say::CalendarUnavailable { .. })
    )
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use depesha_calendar::Mine;
    use depesha_core::account::EwsConfig;
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Script {
        connect_fails: bool,
        // Sessions are numbered from 1 in the order they are opened.
        opened: usize,
        // What the mailbox answers, in the order of asking: one for each calendar it asks when it
        // has `calendars`. Then an empty calendar.
        answers: VecDeque<depesha_core::Result<Vec<Event>>>,
        // The session each ask went over.
        asked: Vec<usize>,
        calendars: Vec<Calendar>,
        hidden: HashSet<String>,
        // The hrefs of the calendars asked.
        asked_calendars: Vec<String>,
    }

    impl Script {
        fn next(&mut self) -> depesha_core::Result<Vec<Event>> {
            self.answers.pop_front().unwrap_or_else(|| Ok(Vec::new()))
        }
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

        // A mailbox with calendars asks them as `Yandex` does.
        async fn answer(&self, session: &mut usize, _: Ask) -> depesha_core::Result<Answer> {
            let mut script = lock(&self.script);
            script.asked.push(*session);
            let mut answer = Answer::default();
            if script.calendars.is_empty() {
                answer.events = script.next()?;
                return Ok(answer);
            }
            let calendars = script.calendars.clone();
            let shown: Vec<&Calendar> = calendars.iter().filter(|c| !script.hidden.contains(&c.href)).collect();
            for calendar in shown {
                script.asked_calendars.push(calendar.href.clone());
                let result = script.next();
                answer.took(calendar, result)?;
            }
            answer.calendars = calendars;
            Ok(answer)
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

    // A CalDAV mailbox with calendars of `(href, name)`; `answers` go to those not hidden.
    fn caldav(
        id: &'static str,
        calendars: &[(&str, &str)],
        hidden: &[&str],
        answers: Vec<depesha_core::Result<Vec<Event>>>,
    ) -> Fake {
        let mailbox = fake(id, answers);
        {
            let mut script = lock(&mailbox.script);
            script.calendars = calendars
                .iter()
                .map(|&(href, name)| Calendar {
                    href: href.into(),
                    name: name.into(),
                    color: None,
                    ctag: None,
                })
                .collect();
            script.hidden = hidden.iter().map(|&h| h.to_owned()).collect();
        }
        mailbox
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

    fn failed_calendars(span: &Span) -> Vec<(&str, Option<&str>)> {
        span.failed
            .iter()
            .map(|f| (f.account_id.as_str(), f.calendar.as_deref()))
            .collect()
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

    #[tokio::test]
    async fn a_calendar_that_failed_on_its_own_does_not_hide_the_rest_of_its_mailbox() {
        let closed = Error::Said(Say::CalendarHttp { status: 403 });
        let a = caldav(
            "a",
            &[("/home/", "Дом"), ("/work/", "Работа")],
            &[],
            vec![Err(closed), Ok(vec![meeting("a", "m", 9)])],
        );
        let span = ask_once(&Service::default(), &[&a]).await;
        assert_eq!(ids(&span), ["m"]);
        assert_eq!(failed_calendars(&span), [("a", Some("Дом"))]);
        assert_eq!(span.failed[0].error.kind, ErrorKind::Other);
    }

    #[tokio::test]
    async fn a_calendar_cut_off_by_the_network_or_the_login_fails_its_whole_mailbox() {
        for whole in [Error::Timeout("HTTP answer"), Error::Auth("CalDAV: HTTP 401".into())] {
            let kind = whole.kind();
            let a = caldav(
                "a",
                &[("/home/", "Дом"), ("/work/", "Работа")],
                &[],
                vec![Ok(vec![meeting("a", "m", 9)]), Err(whole)],
            );
            let span = ask_once(&Service::default(), &[&a]).await;
            assert!(span.events.is_empty());
            assert_eq!(failed_calendars(&span), [("a", None)]);
            assert_eq!(span.failed[0].error.kind, kind);
        }
    }

    #[tokio::test]
    async fn the_calendars_keep_the_servers_order_with_the_hidden_ones() {
        let a = caldav(
            "a",
            &[("/c/", "Ц"), ("/a/", "А"), ("/b/", "Б")],
            &["/a/"],
            vec![Ok(vec![meeting("a", "c", 9)]), Ok(vec![meeting("a", "b", 10)])],
        );
        let exchange = fake("x", vec![Ok(vec![meeting("x", "x", 11)])]);
        let span = ask_once(&Service::default(), &[&a, &exchange]).await;
        let listed: Vec<(&str, &str, &str)> = span
            .calendars
            .iter()
            .map(|c| (c.account_id.as_str(), c.href.as_str(), c.name.as_str()))
            .collect();
        assert_eq!(listed, [("a", "/c/", "Ц"), ("a", "/a/", "А"), ("a", "/b/", "Б")]);
        assert_eq!(ids(&span), ["c", "b", "x"]);
        assert_eq!(lock(&a.script).asked_calendars, ["/c/", "/b/"]);
    }

    #[tokio::test]
    async fn the_meetings_come_in_the_order_of_their_moments() {
        let mut moscow = meeting("a", "moscow", 10);
        moscow.start.offset = Some(3 * 3600);
        let mut unknown = meeting("a", "unknown", 0);
        unknown.start.month = 13;
        let a = fake("a", vec![Ok(vec![unknown, meeting("a", "utc", 8), moscow])]);
        let span = ask_once(&Service::default(), &[&a]).await;
        assert_eq!(ids(&span), ["moscow", "utc", "unknown"]);
    }

    fn settings(own: Value) -> Settings {
        let mut settings = Settings::default();
        settings.plugin_settings.insert("calendar".into(), own);
        settings
    }

    #[test]
    fn a_calendar_is_hidden_only_in_its_own_mailbox() {
        let both = settings(json!({ "hidden": { "a": ["/work/", 7], "b": ["/home/"] } }));
        assert_eq!(hidden(&both, "a"), HashSet::from(["/work/".to_owned()]));
        assert_eq!(hidden(&both, "b"), HashSet::from(["/home/".to_owned()]));
        assert!(hidden(&both, "c").is_empty());
        for malformed in [
            json!({}),
            json!({ "hidden": null }),
            json!({ "hidden": ["/work/"] }),
            json!({ "hidden": { "a": "/work/" } }),
            json!({ "hidden": { "a": { "/work/": true } } }),
            json!(["/work/"]),
        ] {
            assert!(hidden(&settings(malformed.clone()), "a").is_empty(), "{malformed}");
        }
        assert!(hidden(&Settings::default(), "a").is_empty());
    }

    fn account(imap: &str, ews: bool) -> Account {
        let mut account: Account = serde_json::from_value(json!({
            "id": "a",
            "display_name": "",
            "email": "me@x.test",
            "username": "me",
            "imap": { "host": imap, "port": 993, "security": "tls" },
            "smtp": { "host": "smtp.x.test", "port": 465, "security": "tls" },
        }))
        .unwrap();
        if ews {
            account.ews = Some(EwsConfig {
                url: "https://mail.x.test/EWS/Exchange.asmx".into(),
                trusted_cert: None,
            });
        }
        account
    }

    #[test]
    fn a_mailbox_has_a_calendar_on_exchange_and_on_yandex_only() {
        assert_eq!(kind(&account("mail.x.test", true)), Some(Kind::Exchange));
        assert_eq!(kind(&account("imap.yandex.ru", true)), Some(Kind::Exchange));
        assert_eq!(kind(&account("imap.yandex.ru", false)), Some(Kind::Yandex));
        assert_eq!(kind(&account("IMAP.Yandex.COM", false)), Some(Kind::Yandex));
        assert_eq!(kind(&account("imap.mail.ru", false)), None);
        assert_eq!(kind(&account("imap.yandex.ru.x.test", false)), None);
    }

    #[test]
    fn a_yandex_calendar_is_ready_with_its_password_until_it_is_refused() {
        for (kind, has_secret, held, state) in [
            (Kind::Exchange, false, false, State::Ready),
            (Kind::Exchange, false, true, State::Ready),
            (Kind::Exchange, true, false, State::Ready),
            (Kind::Exchange, true, true, State::Ready),
            (Kind::Yandex, false, false, State::NeedsPassword),
            (Kind::Yandex, false, true, State::NeedsPassword),
            (Kind::Yandex, true, false, State::Ready),
            (Kind::Yandex, true, true, State::Refused),
        ] {
            assert_eq!(state_of(kind, has_secret, held), state, "{kind:?} {has_secret} {held}");
        }
    }

    #[test]
    fn a_wall_is_read_by_its_offset_or_else_in_the_readers_zone() {
        let wall = |offset| Wall {
            year: 2026,
            month: 12,
            day: 9,
            hour: 12,
            minute: 30,
            all_day: false,
            zone: None,
            offset,
        };
        let as_utc = Utc.with_ymd_and_hms(2026, 12, 9, 12, 30, 0).unwrap().timestamp();
        assert_eq!(instant(&wall(Some(10_800))), Some(as_utc - 3 * 3600));
        assert_eq!(instant(&wall(Some(0))), Some(as_utc));
        let local = Local
            .with_ymd_and_hms(2026, 12, 9, 12, 30, 0)
            .earliest()
            .map(|t| t.timestamp());
        assert_eq!(instant(&wall(None)), local);
    }
}
