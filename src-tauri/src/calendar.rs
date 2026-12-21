//! The meetings of the mailboxes with a calendar for the calendar plugin: Exchange over EWS, Yandex
//! over CalDAV with an app password the user gives once, and Google over CalDAV with a grant of
//! its own the user allows once.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, Local, MappedLocalTime, Months, NaiveDate, TimeDelta, TimeZone, Utc};
use depesha_calendar::caldav::{self, Auth, CalDav, Calendar};
use depesha_calendar::ews::{self, Bodies};
use depesha_calendar::{Event, cancelled_by, letters_may_cancel};
use depesha_core::account::{Account, OAuthProvider};
use depesha_core::calendar::Wall;
use depesha_core::ews::Session;
use depesha_core::mail::Conn;
use depesha_core::oauth::{self, Access, OAuthClient};
use depesha_core::store::Store;
use depesha_core::{Error, ErrorKind, Say, mailbox_tag};
use serde::{Deserialize, Serialize};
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
// Seconds a mailbox's list of calendars is used as read. A calendar added on the server shows
// within this time.
const LISTED_FOR: i64 = 15 * 60;

type Slot<S> = Arc<tokio::sync::Mutex<Option<S>>>;

// By account id; a mailbox not in it is at the first generation.
type Generations = HashMap<String, u64>;

/// A session per account id, kept between calls. The map's lock only finds a mailbox's
/// slot; a call waits on the slot, so a mailbox never has two sessions at once.
pub struct Service<S = Live> {
    sessions: Mutex<HashMap<String, Slot<S>>>,
    marks: Mutex<Marks>,
}

// What the asks told of the logins of the mailboxes.
#[derive(Default)]
struct Marks {
    // Raised by `forget`. An ask begun before it may have used the password the user has just
    // replaced, so what that ask tells is dropped.
    generations: Generations,
    // Mailboxes the background does not ask: an ask of theirs was refused for a reason only the
    // user can fix (a wrong password). NTLM authorises the connection, not the request, so the
    // worker may not be paused yet while a new connect of ours is refused.
    held: HashSet<String>,
    // Mailboxes whose last ask, from any path, was refused the login as a whole.
    refused: HashSet<String>,
    // Mailboxes whose calendar's secret the keyring did not give at its last read, from any path.
    unread: HashSet<String>,
}

impl<S> Default for Service<S> {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            marks: Mutex::default(),
        }
    }
}

impl<S> Service<S> {
    /// Drops the mailbox's session and lets the background ask it again: its settings changed,
    /// or the mailbox is gone. True when it cleared a mark the status is told by, for
    /// [`tell_changed`].
    pub fn forget(&self, account_id: &str) -> bool {
        lock(&self.sessions).remove(account_id);
        let mut marks = lock(&self.marks);
        *marks.generations.entry(account_id.to_owned()).or_default() += 1;
        marks.held.remove(account_id);
        let unread = marks.unread.remove(account_id);
        marks.refused.remove(account_id) || unread
    }

    fn slot(&self, account_id: &str) -> Slot<S> {
        lock(&self.sessions).entry(account_id.to_owned()).or_default().clone()
    }

    // Taken before an ask reads the credentials.
    fn generations(&self) -> Generations {
        lock(&self.marks).generations.clone()
    }

    fn held(&self, account_id: &str) -> bool {
        lock(&self.marks).held.contains(account_id)
    }

    fn refused(&self, account_id: &str) -> bool {
        lock(&self.marks).refused.contains(account_id)
    }

    // `failed` is the kind of the failure of the whole mailbox, none when it answered. An NTLM
    // connection or a bearer may answer while a new login of the mailbox would be refused, so
    // only a fixed password that answered lets the background ask again. True when the mailbox's
    // mark of a refused login was set or cleared.
    fn note_login(&self, account_id: &str, begun: &Generations, failed: Option<ErrorKind>, renews_login: bool) -> bool {
        let mut changed = false;
        self.mark(account_id, begun, |marks| match failed {
            None => {
                changed = marks.refused.remove(account_id);
                if !renews_login {
                    marks.held.remove(account_id);
                }
            }
            Some(ErrorKind::Auth) => changed = marks.refused.insert(account_id.to_owned()),
            Some(_) => {}
        });
        changed
    }

    // `read`: the keyring answered, with a secret or without one. True when the mark changed.
    fn note_secret(&self, account_id: &str, begun: &Generations, read: bool) -> bool {
        let mut changed = false;
        self.mark(account_id, begun, |marks| {
            changed = if read {
                marks.unread.remove(account_id)
            } else {
                marks.unread.insert(account_id.to_owned())
            };
        });
        changed
    }

    fn hold(&self, account_id: &str, begun: &Generations) {
        self.mark(account_id, begun, |marks| {
            marks.held.insert(account_id.to_owned());
        });
    }

    // Under one lock with the generation check, so a `forget` cannot come between the check and
    // the mark.
    fn mark(&self, account_id: &str, begun: &Generations, mark: impl FnOnce(&mut Marks)) {
        let mut marks = lock(&self.marks);
        if marks.generations.get(account_id) == begun.get(account_id) {
            mark(&mut marks);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Exchange,
    Yandex,
    Google,
}

// The one rule that tells the mailboxes with a calendar apart. Gmail on a password has none:
// Google's CalDAV takes OAuth only.
fn kind(account: &Account) -> Option<Kind> {
    if account.ews.is_some() {
        Some(Kind::Exchange)
    } else if account.auth.oauth_provider() == Some(OAuthProvider::Google) {
        Some(Kind::Google)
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
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Status {
    pub account_id: String,
    pub kind: Kind,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    NeedsPassword,
    /// A Google mailbox whose calendar the user has not allowed yet.
    NeedsAccess,
    /// The last ask of the mailbox, from any path, met a refused login: the app password or the
    /// grant was revoked.
    Refused,
}

// Exchange logs in as the mailbox does, so its calendar is always ready.
fn state_of(kind: Kind, has_secret: bool, refused: bool) -> State {
    match kind {
        Kind::Exchange => State::Ready,
        Kind::Yandex if !has_secret => State::NeedsPassword,
        Kind::Google if !has_secret => State::NeedsAccess,
        Kind::Yandex | Kind::Google if refused => State::Refused,
        Kind::Yandex | Kind::Google => State::Ready,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CalendarOf {
    pub account_id: String,
    /// The path on the mailbox's CalDAV server or the EWS folder id, as `Event::calendar` gives it.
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
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Span {
    pub events: Vec<Event>,
    /// Mailboxes and calendars that did not answer: one does not hide the meetings of the others.
    pub failed: Vec<Failed>,
    /// Every calendar of the mailboxes asked, hidden ones too, in the server's order: a calendar
    /// keeps its place among its mailbox's, and so its shade, whatever is ticked.
    pub calendars: Vec<CalendarOf>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Failed {
    pub account_id: String,
    /// The name of the calendar that did not answer; null when the whole mailbox did not.
    pub calendar: Option<String>,
    /// That calendar's href, as `Event::calendar` gives it.
    pub href: Option<String>,
    pub error: CmdError,
}

/// The meetings between `from` and `to` (unix seconds) of every mailbox with a calendar. With
/// `keep`, the asks of the grid, the cache stands in for what did not answer and keeps what did.
pub async fn events(state: &Arc<AppState>, from: i64, to: i64, keep: bool) -> CmdResult<Span> {
    let (from, to) = window(from, to)?;
    let sources = sources(state).await;
    let asked: Vec<String> = sources.ids().map(str::to_owned).collect();
    let (mut span, changed) = ask_all(&state.calendar, sources, from, to, |_| true).await;
    tell_changed(state, changed);
    if keep {
        span = with_saved(state, span, asked, (from.timestamp(), to.timestamp())).await?;
    }
    cancel_by_letters(&state.store, &mut span.events).await;
    Ok(span)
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
    let sources = sources(state).await;
    let (mut span, changed) = ask_background(&state.calendar, sources, from, to, running).await;
    tell_changed(state, changed);
    cancel_by_letters(&state.store, &mut span.events).await;
    Ok(span)
}

// A meeting is cancelled when its server says so, else when the newest letter about its UID in
// its mailbox is a cancellation: Exchange may leave a cancelled meeting unmarked. When the cache
// cannot be read, the meetings stay as their servers gave them.
async fn cancel_by_letters(store: &Arc<Store>, events: &mut [Event]) {
    let open = open_uids(events);
    if open.is_empty() {
        return;
    }
    let cancelled = cancellations(store, open).await;
    mark_cancelled(events, &cancelled);
}

// The `SEQUENCE` of the newest letter about the UID of the meeting `e` in its mailbox, when that
// letter is a cancellation. It is read even when the letters may not cancel `e` itself: the other
// `VEVENT`s of its object are held by it as the listing holds them, and `cancelled_by` decides
// for each.
async fn letter_about(store: &Arc<Store>, e: &Event) -> Option<u32> {
    let uid = e.uid.clone()?;
    let open = HashMap::from([(e.account_id.clone(), HashSet::from([uid]))]);
    let cancelled = cancellations(store, open).await;
    letter_of(e, &cancelled)
}

// By mailbox id, the UIDs of `open` whose newest letter there is a cancellation, with that
// letter's `SEQUENCE`. The cache is read off the runtime; a mailbox whose read fails has none.
async fn cancellations(
    store: &Arc<Store>,
    open: HashMap<String, HashSet<String>>,
) -> HashMap<String, HashMap<String, u32>> {
    let store = store.clone();
    let found = tokio::task::spawn_blocking(move || {
        open.into_iter()
            .filter_map(|(account_id, uids)| {
                let uids: Vec<&str> = uids.iter().map(String::as_str).collect();
                match store.cancelled_meetings(&account_id, &uids) {
                    Ok(cancelled) => Some((account_id, cancelled)),
                    Err(e) => {
                        tracing::debug!(
                            account = %mailbox_tag(&account_id),
                            kind = e.kind().as_str(),
                            tag = e.tag(),
                            "calendar: the cancellations by letter were not read"
                        );
                        None
                    }
                }
            })
            .collect::<HashMap<_, _>>()
    })
    .await;
    match found {
        Ok(cancelled) => cancelled,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        // Nothing aborts the task: one that went away went with the runtime.
        Err(_) => HashMap::new(),
    }
}

// The UIDs of the meetings the letters of their mailbox may cancel, by mailbox id.
fn open_uids(events: &[Event]) -> HashMap<String, HashSet<String>> {
    let mut open: HashMap<String, HashSet<String>> = HashMap::new();
    for e in events.iter().filter(|e| letters_may_cancel(e)) {
        if let Some(uid) = &e.uid {
            open.entry(e.account_id.clone()).or_default().insert(uid.clone());
        }
    }
    open
}

// `cancelled` is as `cancellations` gives it. The UIDs are asked for some meetings of the
// mailbox, and `cancelled_by` keeps the organizer's with the same UID out.
fn mark_cancelled(events: &mut [Event], cancelled: &HashMap<String, HashMap<String, u32>>) {
    for e in events.iter_mut() {
        let letter = letter_of(e, cancelled);
        e.cancelled = cancelled_by(e, letter).is_some();
    }
}

fn letter_of(e: &Event, cancelled: &HashMap<String, HashMap<String, u32>>) -> Option<u32> {
    cancelled.get(&e.account_id)?.get(e.uid.as_ref()?).copied()
}

// A meeting whose moment cannot be told comes last.
fn sort(events: &mut [Event]) {
    events.sort_by_cached_key(|e| {
        let at = instant(&e.start).map_or((true, 0), |t| (false, t));
        (at, e.account_id.clone(), e.id.clone())
    });
}

/// The meetings between `from` and `to` (unix seconds) as the servers of the mailboxes last gave
/// them, for the page to show before they answer; none when no mailbox has the period saved.
pub async fn saved(state: &Arc<AppState>, from: i64, to: i64) -> CmdResult<Option<Span>> {
    let (from, to) = window(from, to)?;
    let period = (from.timestamp(), to.timestamp());
    // `sources` is not used: it reads the keyring, too slow for a page shown at once.
    let ids: Vec<String> = state
        .accounts()
        .into_iter()
        .filter(|a| kind(a).is_some())
        .map(|a| a.id)
        .collect();
    let store = state.store.clone();
    let asked = ids.clone();
    let joined = tokio::task::spawn_blocking(move || saved_rows(&store, &asked, period)).await;
    let mut rows = match joined {
        Ok(Some(rows)) if !rows.is_empty() => rows,
        Ok(_) => return Ok(None),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        // Nothing aborts the task: one that went away went with the runtime.
        Err(_) => return Ok(None),
    };
    let settings = state.settings();
    let mut span = Span {
        events: Vec::new(),
        failed: Vec::new(),
        calendars: Vec::new(),
    };
    for id in &ids {
        let Some(row) = rows.remove(id) else {
            continue;
        };
        let hides = hidden(&settings, id);
        span.events
            .extend(row.events.into_iter().filter(|e| shown(e, period, Some(&hides))));
        span.calendars.extend(row.calendars);
    }
    sort(&mut span.events);
    cancel_by_letters(&state.store, &mut span.events).await;
    Ok(Some(span))
}

// A mailbox's window as the cache keeps it: its meetings as its server gave them, before any
// letter cancels one, and its calendars, hidden ones too.
#[derive(Debug, Clone, Default, PartialEq)]
struct Saved {
    events: Vec<Event>,
    calendars: Vec<CalendarOf>,
}

// The text of a saved window. `Event` leaves `sequence` out of serde, as the plugin is not sent
// it, so it is kept beside the meeting.
#[derive(Serialize, Deserialize)]
struct Body {
    events: Vec<Kept>,
    calendars: Vec<Listed>,
}

#[derive(Serialize, Deserialize)]
struct Kept {
    event: Event,
    sequence: Option<u32>,
}

#[derive(Serialize, Deserialize)]
struct Listed {
    href: String,
    name: String,
}

fn body_of(row: Saved) -> serde_json::Result<String> {
    let body = Body {
        events: row
            .events
            .into_iter()
            .map(|event| Kept {
                sequence: event.sequence,
                event,
            })
            .collect(),
        calendars: row
            .calendars
            .into_iter()
            .map(|c| Listed {
                href: c.href,
                name: c.name,
            })
            .collect(),
    };
    serde_json::to_string(&body)
}

fn saved_of(account_id: &str, text: &str) -> serde_json::Result<Saved> {
    let body: Body = serde_json::from_str(text)?;
    Ok(Saved {
        events: body
            .events
            .into_iter()
            .map(|kept| Event {
                sequence: kept.sequence,
                ..kept.event
            })
            .collect(),
        calendars: body
            .calendars
            .into_iter()
            .map(|c| CalendarOf {
                account_id: account_id.to_owned(),
                href: c.href,
                name: c.name,
            })
            .collect(),
    })
}

// The newest saved window of each mailbox of `ids` that covers `period`. A body that does not
// parse is no window. None when the cache could not be read.
fn saved_rows(store: &Store, ids: &[String], (from, to): (i64, i64)) -> Option<HashMap<String, Saved>> {
    let mut rows = HashMap::new();
    for id in ids {
        let text = match store.calendar_window(id, from, to) {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(e) => {
                tracing::debug!(
                    account = %mailbox_tag(id),
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "calendar: the saved meetings were not read"
                );
                return None;
            }
        };
        match saved_of(id, &text) {
            Ok(row) => {
                rows.insert(id.clone(), row);
            }
            Err(_) => tracing::debug!(account = %mailbox_tag(id), "calendar: the saved meetings do not parse"),
        }
    }
    Some(rows)
}

// A saved meeting shows in the periods it touches. One whose moment cannot be told shows: its
// server gave it for the period saved.
fn within(e: &Event, (from, to): (i64, i64)) -> bool {
    instant(&e.end).is_none_or(|end| end > from) && instant(&e.start).is_none_or(|start| start < to)
}

fn shown(e: &Event, period: (i64, i64), hidden: Option<&HashSet<String>>) -> bool {
    let hides = |href: &String| hidden.is_some_and(|h| h.contains(href));
    within(e, period) && !e.calendar.as_ref().is_some_and(hides)
}

// What the cache keeps stands in for what did not answer: a mailbox that failed as a whole shows
// its saved window, and a calendar that failed in a mailbox that answered keeps its saved
// meetings. `saved` and `hidden`, the hrefs hidden now, are by account id. Returns the windows to
// save of the mailboxes of `asked` that answered.
fn merge(
    span: &mut Span,
    asked: &[String],
    saved: &HashMap<String, Saved>,
    period: (i64, i64),
    hidden: &HashMap<String, HashSet<String>>,
) -> Vec<(String, Saved)> {
    let mut answered = Vec::new();
    for id in asked {
        let row = saved.get(id);
        if span.failed.iter().any(|f| f.account_id == *id && f.href.is_none()) {
            if let Some(row) = row {
                let hides = hidden.get(id);
                span.events
                    .extend(row.events.iter().filter(|e| shown(e, period, hides)).cloned());
                span.calendars.extend(row.calendars.iter().cloned());
            }
            continue;
        }
        let failed: HashSet<&str> = span
            .failed
            .iter()
            .filter(|f| f.account_id == *id)
            .filter_map(|f| f.href.as_deref())
            .collect();
        // Saved, such a window would claim the failed calendars empty and, being the newest,
        // hide the older windows that hold them.
        if row.is_none() && !failed.is_empty() {
            continue;
        }
        let kept: Vec<Event> = row
            .into_iter()
            .flat_map(|r| &r.events)
            .filter(|e| within(e, period) && e.calendar.as_deref().is_some_and(|c| failed.contains(c)))
            .cloned()
            .collect();
        let mut events: Vec<Event> = span.events.iter().filter(|e| e.account_id == *id).cloned().collect();
        events.extend(kept.iter().cloned());
        let calendars = span.calendars.iter().filter(|c| c.account_id == *id).cloned().collect();
        span.events.extend(kept);
        answered.push((id.clone(), Saved { events, calendars }));
    }
    answered
}

// Read and written before any letter cancels a meeting: the cache keeps the servers' own flags.
// A failure of the cache leaves `span` as the servers gave it.
async fn with_saved(state: &Arc<AppState>, span: Span, asked: Vec<String>, period: (i64, i64)) -> CmdResult<Span> {
    let settings = state.settings();
    let hidden_now: HashMap<String, HashSet<String>> =
        asked.iter().map(|id| (id.clone(), hidden(&settings, id))).collect();
    let state = state.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let mut span = span;
        let Some(rows) = saved_rows(&state.store, &asked, period) else {
            return span;
        };
        let answered = merge(&mut span, &asked, &rows, period, &hidden_now);
        sort(&mut span.events);
        let now = Utc::now().timestamp();
        for (account_id, row) in answered {
            keep(&state.store, &account_id, period, now, row);
        }
        // A mailbox removed while it was asked: its removal cleared the cache before the settings.
        let ids: Vec<String> = state.accounts().into_iter().map(|a| a.id).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        if let Err(e) = state.store.keep_calendar_windows_of(&ids) {
            tracing::debug!(
                kind = e.kind().as_str(),
                tag = e.tag(),
                "calendar: the saved meetings of removed mailboxes were not dropped"
            );
        }
        span
    })
    .await;
    match joined {
        Ok(span) => Ok(span),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        // Nothing aborts the task: one that went away went with the runtime.
        Err(_) => Err(Error::Closed.into()),
    }
}

fn keep(store: &Store, account_id: &str, (from, to): (i64, i64), now: i64, row: Saved) {
    let Ok(body) = body_of(row) else {
        tracing::debug!(account = %mailbox_tag(account_id), "calendar: the meetings were not written out");
        return;
    };
    if let Err(e) = store.save_calendar_window(account_id, from, to, now, &body) {
        tracing::debug!(
            account = %mailbox_tag(account_id),
            kind = e.kind().as_str(),
            tag = e.tag(),
            "calendar: the meetings were not saved"
        );
    }
}

// The meeting a removal took off its server, with the `SEQUENCE` of the letter that cancels it,
// as `cancelled_by` takes it.
#[derive(Debug, Clone, PartialEq)]
struct Cut {
    event: Event,
    letter: Option<u32>,
}

// The saved meetings a removal took with it, as its server cut them: the meeting `id`, and the
// meetings of its UID in its calendar that the rule of the listing holds cancelled. A series
// keeps its live occurrences, and a copy in another calendar stays. `cut` is none when the
// meeting was gone already. True when `row` changed.
fn drop_meeting(row: &mut Saved, id: &str, cut: Option<&Cut>) -> bool {
    let with_it = |e: &Event| {
        cut.is_some_and(|cut| {
            cut.event.uid.is_some()
                && e.uid == cut.event.uid
                && e.calendar == cut.event.calendar
                && cancelled_by(e, cut.letter).is_some()
        })
    };
    let before = row.events.len();
    row.events.retain(|e| e.id != id && !with_it(e));
    row.events.len() < before
}

// A removed meeting leaves every saved window of its mailbox, so a page shown from the cache does
// not bring it back. The windows keep their time.
async fn forget_saved(store: &Arc<Store>, account_id: &str, id: &str, cut: Option<Cut>) {
    let store = store.clone();
    let (account_id, id) = (account_id.to_owned(), id.to_owned());
    let joined = tokio::task::spawn_blocking(move || {
        let tag = mailbox_tag(&account_id);
        // A body that does not parse is never shown, so it is left as it is.
        let rewritten = store.rewrite_calendar_windows(&account_id, |text| {
            let mut row = saved_of(&account_id, text).ok()?;
            if !drop_meeting(&mut row, &id, cut.as_ref()) {
                return None;
            }
            let body = body_of(row);
            if body.is_err() {
                tracing::debug!(account = %tag, "calendar: the meetings were not written out");
            }
            body.ok()
        });
        if let Err(e) = rewritten {
            tracing::debug!(
                account = %tag,
                kind = e.kind().as_str(),
                tag = e.tag(),
                "calendar: the removed meeting stays saved"
            );
        }
    })
    .await;
    if let Err(e) = joined
        && e.is_panic()
    {
        std::panic::resume_unwind(e.into_panic());
    }
}

// The plugin asks `status` again when a mark of a refused login or of an unread secret changed. It
// hears of that here, once the lock of the marks is released. A mark that changed nothing tells
// nothing, so the plugin's asks that follow cannot loop.
pub fn tell_changed(state: &AppState, changed: bool) {
    if changed {
        state.emit("calendar-changed", serde_json::json!({}));
    }
}

pub async fn status(state: &Arc<AppState>) -> Vec<Status> {
    let begun = state.calendar.generations();
    let mut found = Vec::new();
    for account in state.accounts() {
        let Some(kind) = kind(&account) else {
            continue;
        };
        let has_secret = match kind {
            Kind::Exchange => Ok(false),
            Kind::Yandex | Kind::Google => secrets::get(&calendar_key(&account.id)).await.map(|s| s.is_some()),
        };
        found.push((account.id, kind, has_secret));
    }
    let (all, changed) = statuses(&state.calendar, &begun, found);
    tell_changed(state, changed);
    all
}

// By mailbox, whether its calendar's secret is kept. A secret the keyring did not give may well be
// there: such a mailbox is ready, and the grid tells of the failure and offers to ask again. The
// flag is true when a mark of an unread secret changed.
fn statuses<S>(
    service: &Service<S>,
    begun: &Generations,
    found: Vec<(String, Kind, CmdResult<bool>)>,
) -> (Vec<Status>, bool) {
    let mut changed = false;
    let all = found
        .into_iter()
        .map(|(account_id, kind, has_secret)| {
            changed |= service.note_secret(&account_id, begun, has_secret.is_ok());
            Status {
                state: state_of(kind, has_secret.unwrap_or(true), service.refused(&account_id)),
                account_id,
                kind,
            }
        })
        .collect();
    (all, changed)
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
    let Some(kind) = kind(&account) else {
        return Err(no_password());
    };
    let begun = state.calendar.generations();
    let source = source(state, &begun, kind, account).await?;
    let slot = state.calendar.slot(account_id);
    let answer = ask(&slot, &source, Ask::Calendars).await;
    let failed = answer.as_ref().err().map(Error::kind);
    let changed = state
        .calendar
        .note_login(account_id, &begun, failed, source.renews_login());
    tell_changed(state, changed);
    Ok(calendars_of(account_id, answer?.calendars))
}

/// Takes the meeting `id`, an [`Event::id`], off its calendar on the server: the plugin asks so
/// of a cancelled meeting. The meeting is read first and removed only when it is cancelled by
/// the rule of the listing, in the scope of that cancellation. `version` is its
/// [`Event::change_key`], which a CalDAV removal checks. Every window hears `calendar-removed`
/// once the meeting is off.
pub async fn remove(state: &Arc<AppState>, account_id: &str, id: &str, version: Option<&str>) -> CmdResult<()> {
    let account = state.account(account_id)?;
    let kind = kind(&account).ok_or_else(not_connected)?;
    removable(kind)?;
    let begun = state.calendar.generations();
    let source = source(state, &begun, kind, account).await?;
    let slot = state.calendar.slot(account_id);
    let removal = Ask::Remove {
        id,
        version,
        store: &state.store,
    };
    let answer = ask(&slot, &source, removal).await;
    let failed = answer.as_ref().err().map(Error::kind);
    let changed = state
        .calendar
        .note_login(account_id, &begun, failed, source.renews_login());
    tell_changed(state, changed);
    let cut = answer?.removed;
    forget_saved(&state.store, account_id, id, cut).await;
    // To every window: a removal from a letter's window refreshes the grid of the main one. A
    // meeting found gone already is told too, as the grid still shows it.
    state.emit("calendar-removed", serde_json::json!({}));
    Ok(())
}

// The grant of Google's calendar reads only; the one that writes is for later.
fn removable(kind: Kind) -> CmdResult<()> {
    if kind != Kind::Google {
        return Ok(());
    }
    Err(CmdError::new(
        ErrorKind::Unsupported,
        tr!(
            "removing Google meetings is not supported yet",
            "удаление встреч Google пока не поддерживается"
        ),
    ))
}

// The calendar gets a refresh token of its own: a consent given for it cannot break the mail's.
// The token is kept once the mailbox's own address answered, and a list that fails after that
// shows in the grid.
pub async fn allow(
    state: &Arc<AppState>,
    account_id: &str,
    open: impl FnOnce(&str) -> depesha_core::Result<()>,
    cancel: impl Future<Output = ()>,
) -> CmdResult<Vec<CalendarOf>> {
    let account = state.account(account_id)?;
    if kind(&account) != Some(Kind::Google) {
        return Err(not_google());
    }
    let google = OAuthProvider::Google;
    let settings = state.settings();
    let client = settings
        .oauth_client(google)
        .ok_or_else(|| oauth::not_configured(google))?;
    let access = Access {
        scope: caldav::GOOGLE_SCOPE,
        needed: caldav::GOOGLE_NEEDED,
    };
    let words = crate::localize::sign_in_pages();
    let hint = Some(account.email.as_str());
    let grant = oauth::sign_in_for(google, access, &client, hint, open, cancel, &words).await?;
    granted_to(&account.email, &grant.email)?;
    let account = still_google(state.account(account_id), &account.email)?;
    let refresh = grant.tokens.refresh_token;
    secrets::set(&calendar_key(account_id), refresh.clone()).await?;
    state.calendar.forget(account_id);
    state.emit("calendar-changed", serde_json::json!({}));
    let source = Source::Google(Google {
        state: state.clone(),
        hidden: hidden(&settings, account_id),
        client: Some(client),
        account,
        refresh,
    });
    let answer = ask(&state.calendar.slot(account_id), &source, Ask::Calendars).await?;
    Ok(calendars_of(account_id, answer.calendars))
}

// The consent page waits up to ten minutes, and a token is refreshed long after the mailbox was
// read. Meanwhile the mailbox may be removed, switched to a password or given another address,
// and a token kept then would outlive it. `now` is the mailbox read again, `email` the address
// the token is for.
fn still_google(now: CmdResult<Account>, email: &str) -> CmdResult<Account> {
    let now = now?;
    if kind(&now) != Some(Kind::Google) {
        return Err(not_google());
    }
    granted_to(&now.email, email)?;
    Ok(now)
}

fn not_google() -> CmdError {
    CmdError::new(
        ErrorKind::BadRequest,
        tr!(
            "the calendar of this mailbox does not connect through Google",
            "календарь этого ящика не подключается через Google"
        ),
    )
}

// Google lets the user pick any of their accounts on the consent page.
fn granted_to(email: &str, granted: &str) -> CmdResult<()> {
    if email.trim().eq_ignore_ascii_case(granted.trim()) {
        return Ok(());
    }
    Err(CmdError::new(
        ErrorKind::BadRequest,
        tr!(
            "another Google account allowed the access: choose the account of this mailbox in the browser",
            "доступ разрешил другой аккаунт Google: выберите в браузере аккаунт этого ящика"
        ),
    ))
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

// The mailbox a person asked about.
async fn source(state: &Arc<AppState>, begun: &Generations, kind: Kind, account: Account) -> CmdResult<Source> {
    let id = account.id.clone();
    let found = Source::of(state, kind, account, &state.settings()).await;
    tell_changed(state, state.calendar.note_secret(&id, begun, found.is_ok()));
    found?.ok_or_else(not_connected)
}

struct Sources<M> {
    // In the order of the settings: every Exchange mailbox, and every CalDAV one whose app password
    // or grant is kept.
    mailboxes: Vec<M>,
    // The mailboxes whose secret the keyring did not give: each failed as a whole, without an ask.
    unread: Vec<Failed>,
    // Taken before a secret is read.
    begun: Generations,
}

async fn sources(state: &Arc<AppState>) -> Sources<Source> {
    let begun = state.calendar.generations();
    let settings = state.settings();
    let mut found = Vec::new();
    for account in state.accounts() {
        let Some(kind) = kind(&account) else {
            continue;
        };
        let id = account.id.clone();
        found.push((id, Source::of(state, kind, account, &settings).await));
    }
    let (sources, changed) = Sources::of(&state.calendar, begun, found);
    tell_changed(state, changed);
    sources
}

impl<M: Mailbox> Sources<M> {
    // The sessions of the mailboxes not among them go. The flag is true when a mark of an unread
    // secret changed.
    fn of(
        service: &Service<M::Session>,
        begun: Generations,
        found: Vec<(String, CmdResult<Option<M>>)>,
    ) -> (Self, bool) {
        let mut sources = Self {
            mailboxes: Vec::new(),
            unread: Vec::new(),
            begun,
        };
        let mut changed = false;
        for (account_id, mailbox) in found {
            changed |= service.note_secret(&account_id, &sources.begun, mailbox.is_ok());
            match mailbox {
                Ok(Some(mailbox)) => sources.mailboxes.push(mailbox),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        account = %mailbox_tag(&account_id),
                        kind = error.kind.as_str(),
                        tag = error.tag,
                        "calendar: the secret of the calendar was not read"
                    );
                    sources.unread.push(Failed {
                        account_id,
                        calendar: None,
                        href: None,
                        error,
                    });
                }
            }
        }
        lock(&service.sessions).retain(|id, _| sources.ids().any(|s| s == id));
        (sources, changed)
    }

    fn ids(&self) -> impl Iterator<Item = &str> {
        let unread = self.unread.iter().map(|f| f.account_id.as_str());
        self.mailboxes.iter().map(Mailbox::id).chain(unread)
    }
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
/// zone, as the interface reads a zone it cannot resolve. None for a date that does not exist.
pub fn instant(w: &Wall) -> Option<i64> {
    instant_in(w, &Local)
}

// A wall without an offset is read in `zone`. One in the gap of a clock set forward is read an
// hour later, as JS `Date` reads it.
fn instant_in<Tz: TimeZone>(w: &Wall, zone: &Tz) -> Option<i64> {
    if let Some(offset) = w.offset {
        return Utc
            .with_ymd_and_hms(w.year, w.month, w.day, w.hour, w.minute, 0)
            .single()
            .map(|t| t.timestamp() - i64::from(offset));
    }
    let wall = NaiveDate::from_ymd_opt(w.year, w.month, w.day)?.and_hms_opt(w.hour, w.minute, 0)?;
    let moment = match zone.from_local_datetime(&wall) {
        MappedLocalTime::None => zone
            .from_local_datetime(&wall.checked_add_signed(TimeDelta::hours(1))?)
            .earliest(),
        moment => moment.earliest(),
    };
    moment.map(|t| t.timestamp())
}

#[derive(Clone, Copy)]
enum Ask<'a> {
    Events {
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    },
    // The calendars read again from the server.
    Calendars,
    // The meeting `id` taken off the server; `version` is its `change_key`, and `store` holds the
    // letters that may cancel it.
    Remove {
        id: &'a str,
        version: Option<&'a str>,
        store: &'a Arc<Store>,
    },
}

#[derive(Default)]
struct Answer {
    events: Vec<Event>,
    // The calendars that failed on their own, while the rest of the mailbox answered.
    failed: Vec<(Calendar, Error)>,
    // Hidden ones too, in the server's order.
    calendars: Vec<Calendar>,
    removed: Option<Cut>,
}

// A failure of the network, a server that asks to wait, or a failure only the user can fix (a
// refused login, a certificate) stops the asks of the mailbox: its other calendars would fail
// alike. Any other failure (a 403, a 404, a TLS fault) is the calendar's own.
fn fails_mailbox(e: &Error) -> bool {
    let kind = e.kind();
    matches!(kind, ErrorKind::Network | ErrorKind::RateLimited) || kind_needs_user(kind)
}

// A mailbox apart from the app, so that the tests need neither the app nor a server.
trait Mailbox: Send + Sync + 'static {
    type Session: Send + 'static;

    fn id(&self) -> &str;

    // Whether a new session may log in with other credentials than a kept one.
    fn renews_login(&self) -> bool;

    fn connect(&self) -> impl Future<Output = depesha_core::Result<Self::Session>> + Send;

    fn answer(
        &self,
        session: &mut Self::Session,
        ask: Ask<'_>,
    ) -> impl Future<Output = depesha_core::Result<Answer>> + Send;
}

enum Source {
    Exchange(Exchange),
    Yandex(Yandex),
    Google(Google),
}

impl Source {
    // None for a CalDAV mailbox until the user gives its secret.
    async fn of(state: &Arc<AppState>, kind: Kind, account: Account, settings: &Settings) -> CmdResult<Option<Self>> {
        let key = calendar_key(&account.id);
        Ok(match kind {
            Kind::Exchange => Some(Self::Exchange(Exchange {
                state: state.clone(),
                hidden: hidden(settings, &account.id),
                account,
            })),
            Kind::Yandex => secrets::get(&key).await?.map(|password| {
                Self::Yandex(Yandex {
                    hidden: hidden(settings, &account.id),
                    account,
                    password,
                })
            }),
            Kind::Google => secrets::get(&key).await?.map(|refresh| {
                Self::Google(Google {
                    state: state.clone(),
                    client: settings.oauth_client(OAuthProvider::Google),
                    hidden: hidden(settings, &account.id),
                    account,
                    refresh,
                })
            }),
        })
    }
}

pub enum Live {
    Exchange(Box<Listing<Ews>>),
    Yandex(Listing),
    Google(Listing),
}

impl Mailbox for Source {
    type Session = Live;

    fn id(&self) -> &str {
        match self {
            Self::Exchange(m) => m.id(),
            Self::Yandex(m) => m.id(),
            Self::Google(m) => m.id(),
        }
    }

    fn renews_login(&self) -> bool {
        match self {
            Self::Exchange(m) => m.renews_login(),
            Self::Yandex(m) => m.renews_login(),
            Self::Google(m) => m.renews_login(),
        }
    }

    async fn connect(&self) -> depesha_core::Result<Live> {
        match self {
            Self::Exchange(m) => m.connect().await.map(|listing| Live::Exchange(Box::new(listing))),
            Self::Yandex(m) => m.connect().await.map(Live::Yandex),
            Self::Google(m) => m.connect().await.map(Live::Google),
        }
    }

    async fn answer(&self, session: &mut Live, ask: Ask<'_>) -> depesha_core::Result<Answer> {
        match (self, session) {
            (Self::Exchange(m), Live::Exchange(s)) => m.answer(s, ask).await,
            (Self::Yandex(m), Live::Yandex(s)) => m.answer(s, ask).await,
            (Self::Google(m), Live::Google(s)) => m.answer(s, ask).await,
            // A kept session of another kind of server. Not an answer of a server, so `ask`
            // opens another.
            _ => Err(Error::Closed),
        }
    }
}

struct Exchange {
    state: Arc<AppState>,
    account: Account,
    hidden: HashSet<String>,
}

impl Mailbox for Exchange {
    type Session = Listing<Ews>;

    fn id(&self) -> &str {
        &self.account.id
    }

    // An OAuth bearer is fixed at connect, and a new connect refreshes it.
    fn renews_login(&self) -> bool {
        true
    }

    async fn connect(&self) -> depesha_core::Result<Listing<Ews>> {
        match self.state.connect(&self.account).await? {
            Conn::Ews(session) => Ok(Listing {
                server: Ews {
                    session,
                    bodies: Bodies::default(),
                },
                calendars: None,
            }),
            // Only a mailbox with `ews` set is asked, and it always connects over EWS.
            Conn::Imap(_) => Err(Error::Protocol("the mailbox is not on Exchange".into())),
        }
    }

    async fn answer(&self, listing: &mut Listing<Ews>, ask: Ask<'_>) -> depesha_core::Result<Answer> {
        let now = Utc::now().timestamp();
        listing.answer(ask, &self.hidden, &self.account.id, &[], now).await
    }
}

struct Yandex {
    account: Account,
    password: String,
    hidden: HashSet<String>,
}

// A session with the calendars it listed. They are read at its first ask, and again once the list
// is old or after a calendar failed: a deleted calendar fails on its own.
pub struct Listing<S = CalDav> {
    server: S,
    // With the moment they were read, unix seconds.
    calendars: Option<(Vec<Calendar>, i64)>,
}

// The asks of a calendar server, CalDAV or EWS, apart from the server so that the tests need none.
trait Server: Send {
    // A meeting read for its removal, with what the removal writes by.
    type Found: Send;

    fn list(&mut self) -> impl Future<Output = depesha_core::Result<Vec<Calendar>>> + Send;

    fn read(
        &mut self,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        account_id: &str,
        me: &[String],
    ) -> impl Future<Output = depesha_core::Result<Vec<Event>>> + Send;

    // The meeting `id` of one of `calendars`, those the session listed; none when it is gone.
    fn find(
        &mut self,
        calendars: &[Calendar],
        id: &str,
        version: Option<&str>,
        account_id: &str,
        me: &[String],
    ) -> impl Future<Output = depesha_core::Result<Option<Self::Found>>> + Send;

    fn event(found: &Self::Found) -> &Event;

    // `letter` is as `depesha_calendar::cancelled_by` takes it.
    fn remove(
        &mut self,
        found: Self::Found,
        letter: Option<u32>,
    ) -> impl Future<Output = depesha_core::Result<()>> + Send;
}

impl Server for CalDav {
    type Found = caldav::Found;

    async fn list(&mut self) -> depesha_core::Result<Vec<Calendar>> {
        self.calendars().await
    }

    async fn read(
        &mut self,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        account_id: &str,
        me: &[String],
    ) -> depesha_core::Result<Vec<Event>> {
        self.events(calendar, from, to, account_id, me).await
    }

    async fn find(
        &mut self,
        calendars: &[Calendar],
        id: &str,
        version: Option<&str>,
        account_id: &str,
        me: &[String],
    ) -> depesha_core::Result<Option<caldav::Found>> {
        CalDav::find(self, calendars, id, version, account_id, me).await
    }

    fn event(found: &caldav::Found) -> &Event {
        &found.event
    }

    async fn remove(&mut self, found: caldav::Found, letter: Option<u32>) -> depesha_core::Result<()> {
        CalDav::remove(self, found, letter).await
    }
}

// An Exchange session with what the bodies of its meetings gave. They live as long as the
// session, so a refresh reads only the bodies of the meetings new or changed since.
pub struct Ews {
    session: Session,
    bodies: Bodies,
}

impl Server for Ews {
    type Found = ews::Found;

    async fn list(&mut self) -> depesha_core::Result<Vec<Calendar>> {
        ews::calendars(&mut self.session).await
    }

    // `MyResponseType` tells what the user answered, so their addresses are not needed.
    async fn read(
        &mut self,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        account_id: &str,
        _: &[String],
    ) -> depesha_core::Result<Vec<Event>> {
        ews::events(
            &mut self.session,
            &mut self.bodies,
            account_id,
            calendar,
            from,
            to,
            Utc::now(),
        )
        .await
    }

    // The meeting's own flags and kind decide what goes, not the version the plugin read.
    async fn find(
        &mut self,
        calendars: &[Calendar],
        id: &str,
        _: Option<&str>,
        account_id: &str,
        _: &[String],
    ) -> depesha_core::Result<Option<ews::Found>> {
        ews::find(&mut self.session, account_id, calendars, id).await
    }

    fn event(found: &ews::Found) -> &Event {
        &found.event
    }

    async fn remove(&mut self, found: ews::Found, letter: Option<u32>) -> depesha_core::Result<()> {
        ews::remove(&mut self.session, &mut self.bodies, found, letter).await
    }
}

// The bounds are on the methods: on the impl, the private trait would bound a public type.
impl<S> Listing<S> {
    async fn listed(&mut self, fresh: bool, now: i64) -> depesha_core::Result<Vec<Calendar>>
    where
        S: Server,
    {
        if !fresh
            && let Some((calendars, at)) = &self.calendars
            // A clock set back reads them again too.
            && (*at..at.saturating_add(LISTED_FOR)).contains(&now)
        {
            return Ok(calendars.clone());
        }
        let found = self.server.list().await?;
        self.calendars = Some((found.clone(), now));
        Ok(found)
    }

    // The calendars not in `hidden` are asked, and one that fails on its own leaves the rest of
    // the answer. When not one of them answered, the first failure is the whole mailbox's: the
    // server is down for all of them.
    async fn answer(
        &mut self,
        ask: Ask<'_>,
        hidden: &HashSet<String>,
        account_id: &str,
        me: &[String],
        now: i64,
    ) -> depesha_core::Result<Answer>
    where
        S: Server,
    {
        let calendars = self.listed(matches!(ask, Ask::Calendars), now).await?;
        let mut answer = Answer::default();
        if let Ask::Remove { id, version, store } = ask
            && let Some(found) = self.server.find(&calendars, id, version, account_id, me).await?
        {
            let event = S::event(&found).clone();
            let letter = letter_about(store, &event).await;
            self.server.remove(found, letter).await?;
            answer.removed = Some(Cut { event, letter });
        }
        if let Ask::Events { from, to } = ask {
            let mut answered = 0_usize;
            // One after another: the session has one connection.
            for calendar in calendars.iter().filter(|c| !hidden.contains(&c.href)) {
                match self.server.read(&calendar.href, from, to, account_id, me).await {
                    Ok(events) => {
                        answered += 1;
                        answer.events.extend(events);
                    }
                    Err(e) if fails_mailbox(&e) => return Err(e),
                    Err(e) => answer.failed.push((calendar.clone(), e)),
                }
            }
            if !answer.failed.is_empty() {
                self.calendars = None;
            }
            if answered == 0
                && let Some((_, e)) = answer.failed.drain(..).next()
            {
                return Err(e);
            }
        }
        answer.calendars = calendars;
        Ok(answer)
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
    type Session = Listing;

    fn id(&self) -> &str {
        &self.account.id
    }

    // The app password is fixed, and a new session would only send it again.
    fn renews_login(&self) -> bool {
        false
    }

    async fn connect(&self) -> depesha_core::Result<Listing> {
        Ok(Listing {
            server: client(&self.account, &self.password)?,
            calendars: None,
        })
    }

    async fn answer(&self, listing: &mut Listing, ask: Ask<'_>) -> depesha_core::Result<Answer> {
        let me = self.account.own_addresses();
        let now = Utc::now().timestamp();
        listing.answer(ask, &self.hidden, &self.account.id, &me, now).await
    }
}

struct Google {
    state: Arc<AppState>,
    account: Account,
    // The calendar's own, kept under the calendar's key: the mail's token is never used here.
    refresh: String,
    // None in a build without Google's client and without one in the settings.
    client: Option<OAuthClient>,
    hidden: HashSet<String>,
}

impl Mailbox for Google {
    type Session = Listing;

    fn id(&self) -> &str {
        &self.account.id
    }

    // The bearer lives an hour and is fixed at connect; a new connect refreshes it.
    fn renews_login(&self) -> bool {
        true
    }

    async fn connect(&self) -> depesha_core::Result<Listing> {
        let google = OAuthProvider::Google;
        let client = self.client.as_ref().ok_or_else(|| oauth::not_configured(google))?;
        let tokens = oauth::refresh(google, client, &self.refresh).await?;
        if !tokens.refresh_token.is_empty()
            && tokens.refresh_token != self.refresh
            && still_google(self.state.account(&self.account.id), &self.account.email).is_ok()
            && let Err(e) = secrets::set(&calendar_key(&self.account.id), tokens.refresh_token).await
        {
            tracing::warn!(
                account = %mailbox_tag(&self.account.id),
                kind = e.kind.as_str(),
                "calendar: the rotated refresh token was not saved"
            );
        }
        let auth = Auth::Bearer(tokens.access_token);
        Ok(Listing {
            server: CalDav::at_principal(&caldav::google(&self.account.email), &auth, None)?,
            calendars: None,
        })
    }

    async fn answer(&self, listing: &mut Listing, ask: Ask<'_>) -> depesha_core::Result<Answer> {
        let me = self.account.own_addresses();
        let now = Utc::now().timestamp();
        listing.answer(ask, &self.hidden, &self.account.id, &me, now).await
    }
}

async fn ask_background<M: Mailbox>(
    service: &Service<M::Session>,
    sources: Sources<M>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    running: impl Fn(&str) -> bool,
) -> (Span, bool) {
    let begun = sources.begun.clone();
    let asked = |id: &str| running(id) && !service.held(id);
    let (span, changed) = ask_all(service, sources, from, to, asked).await;
    for f in &span.failed {
        if f.href.is_none() && kind_needs_user(f.error.kind) {
            service.hold(&f.account_id, &begun);
        }
    }
    (span, changed)
}

// The mailboxes are asked at once, so a slow one does not hold the others up. The order of the
// answer does not depend on which mailbox answers first. The flag is true when a mark of a refused
// login changed.
async fn ask_all<M: Mailbox>(
    service: &Service<M::Session>,
    sources: Sources<M>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    asked: impl Fn(&str) -> bool,
) -> (Span, bool) {
    let Sources {
        mailboxes,
        unread,
        begun,
    } = sources;
    let mailboxes: Vec<M> = mailboxes.into_iter().filter(|m| asked(m.id())).collect();
    let ids: Vec<(String, bool)> = mailboxes
        .iter()
        .map(|m| (m.id().to_owned(), m.renews_login()))
        .collect();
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
        failed: unread.into_iter().filter(|f| asked(&f.account_id)).collect(),
        calendars: Vec::new(),
    };
    let mut changed = false;
    for ((account_id, renews_login), result) in ids.into_iter().zip(results) {
        let result = result.unwrap_or(Err(Error::Closed));
        let failed = result.as_ref().err().map(Error::kind);
        changed |= service.note_login(&account_id, &begun, failed, renews_login);
        match result {
            Ok(answer) => {
                span.events.extend(answer.events);
                span.failed
                    .extend(answer.failed.into_iter().map(|(calendar, e)| Failed {
                        account_id: account_id.clone(),
                        calendar: Some(calendar.name),
                        href: Some(calendar.href),
                        error: e.into(),
                    }));
                span.calendars.extend(calendars_of(&account_id, answer.calendars));
            }
            Err(e) => span.failed.push(Failed {
                account_id,
                calendar: None,
                href: None,
                error: e.into(),
            }),
        }
    }
    sort(&mut span.events);
    (span, changed)
}

// A kept session may carry an OAuth bearer that ran out after it was opened (the bearer is fixed
// at connect, and only a new connect refreshes it) or a connection the server forgot. So a kept
// session that fails other than with an answer of the server is replaced once. A refused login is
// not, when the new session would log in the same way: each look at the grid would cost two
// refusals. Such a session is dropped all the same, so the next ask logs in with the password
// kept by then. A removal whose write the server may have made (`CalendarUnconfirmed`) is not run
// again either: its read could meet what that write did (a CalDAV object put at a new version, an
// Exchange meeting moved into Deleted Items, out of the calendars) and fail a removal that may be
// done. A removal that failed otherwise runs again from its read. A session opened for this call
// is not retried.
async fn ask<M: Mailbox>(slot: &Slot<M::Session>, mailbox: &M, what: Ask<'_>) -> depesha_core::Result<Answer> {
    let mut slot = slot.lock().await;
    // Out of the slot while in use: a call dropped halfway leaves behind no session with a
    // request sent and its answer unread.
    if let Some(mut session) = slot.take() {
        let result = mailbox.answer(&mut session, what).await;
        match result {
            // Kind and tag only: the error's words may quote the server's answer (#191).
            Err(e) if !serves(&e) && !unconfirmed(&e) && (e.kind() != ErrorKind::Auth || mailbox.renews_login()) => {
                tracing::debug!(
                    account = %mailbox_tag(mailbox.id()),
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "calendar: the kept session failed, opening another"
                );
            }
            Err(e) if e.kind() == ErrorKind::Auth && !mailbox.renews_login() => return Err(e),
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
        Error::Ews { .. }
            | Error::Said(Say::CalendarHttp { .. } | Say::CalendarUnavailable { .. } | Say::CalendarChanged)
    )
}

fn unconfirmed(e: &Error) -> bool {
    matches!(e, Error::Said(Say::CalendarUnconfirmed))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use chrono::{FixedOffset, NaiveDateTime};
    use depesha_calendar::Mine;
    use depesha_core::account::{AuthMethod, Credentials, EwsConfig};
    use depesha_core::tls::CertProblem;
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Script {
        connect_fails: bool,
        // The password is fixed for the session, as for Yandex.
        fixed_login: bool,
        // Sessions are numbered from 1 in the order they are opened.
        opened: usize,
        // What the mailbox answers, in the order of asking: one for each calendar it asks. Then an
        // empty calendar.
        answers: VecDeque<depesha_core::Result<Vec<Event>>>,
        // The session each ask went over.
        asked: Vec<usize>,
        // As the server lists them.
        calendars: Vec<Calendar>,
        hidden: HashSet<String>,
        // The hrefs of the calendars asked.
        asked_calendars: Vec<String>,
        // How many times the calendars were listed.
        listed: usize,
        // Unix seconds.
        now: i64,
        // The meetings the reads for a removal find, in order; then a meeting its server cancelled.
        found: VecDeque<Option<Event>>,
        // Each read for a removal: the id, the version and how many calendars came with it.
        finds: Vec<(String, Option<String>, usize)>,
        // What the removals answer, in order; then a removal is done.
        removals: VecDeque<depesha_core::Result<()>>,
        // Each removal sent: the id and the letter that came with it.
        removes: Vec<(String, Option<u32>)>,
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

    struct Seat {
        number: usize,
        listing: Listing<Scripted>,
    }

    struct Scripted(Arc<Mutex<Script>>);

    impl Server for Scripted {
        type Found = Event;

        async fn list(&mut self) -> depesha_core::Result<Vec<Calendar>> {
            let mut script = lock(&self.0);
            script.listed += 1;
            Ok(script.calendars.clone())
        }

        async fn read(
            &mut self,
            calendar: &str,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
            _: &str,
            _: &[String],
        ) -> depesha_core::Result<Vec<Event>> {
            let mut script = lock(&self.0);
            script.asked_calendars.push(calendar.to_owned());
            script.next()
        }

        async fn find(
            &mut self,
            calendars: &[Calendar],
            id: &str,
            version: Option<&str>,
            account_id: &str,
            _: &[String],
        ) -> depesha_core::Result<Option<Event>> {
            let mut script = lock(&self.0);
            let read = (id.to_owned(), version.map(str::to_owned), calendars.len());
            script.finds.push(read);
            let flagged = || Some(with_uid(account_id, id, Some("m@x"), true));
            Ok(script.found.pop_front().unwrap_or_else(flagged))
        }

        fn event(found: &Event) -> &Event {
            found
        }

        async fn remove(&mut self, found: Event, letter: Option<u32>) -> depesha_core::Result<()> {
            let mut script = lock(&self.0);
            script.removes.push((found.id, letter));
            script.removals.pop_front().unwrap_or(Ok(()))
        }
    }

    impl Mailbox for Fake {
        type Session = Seat;

        fn id(&self) -> &str {
            self.id
        }

        fn renews_login(&self) -> bool {
            !lock(&self.script).fixed_login
        }

        async fn connect(&self) -> depesha_core::Result<Seat> {
            // Long enough for a second call to come while this one connects.
            tokio::time::sleep(Duration::from_millis(20)).await;
            let mut script = lock(&self.script);
            if script.connect_fails {
                return Err(Error::Timeout("connect"));
            }
            script.opened += 1;
            Ok(Seat {
                number: script.opened,
                listing: Listing {
                    server: Scripted(self.script.clone()),
                    calendars: None,
                },
            })
        }

        // Through a `Listing`, as `Exchange`, `Yandex` and `Google` do.
        async fn answer(&self, seat: &mut Seat, ask: Ask<'_>) -> depesha_core::Result<Answer> {
            let (hidden, now) = {
                let mut script = lock(&self.script);
                script.asked.push(seat.number);
                (script.hidden.clone(), script.now)
            };
            seat.listing.answer(ask, &hidden, self.id, &[], now).await
        }
    }

    // A mailbox with its one calendar `cal`, which `answers` go to.
    fn fake(id: &'static str, answers: Vec<depesha_core::Result<Vec<Event>>>) -> Fake {
        Fake {
            id,
            script: Arc::new(Mutex::new(Script {
                answers: answers.into(),
                calendars: listing(&[("cal", "Календарь")]),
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
            script.calendars = listing(calendars);
            script.hidden = hidden.iter().map(|&h| h.to_owned()).collect();
        }
        mailbox
    }

    fn listing(calendars: &[(&str, &str)]) -> Vec<Calendar> {
        calendars
            .iter()
            .map(|&(href, name)| Calendar {
                href: href.into(),
                name: name.into(),
                color: None,
                ctag: None,
            })
            .collect()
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
            link: None,
            description: None,
            organizer: None,
            mine: Mine::Unknown,
            cancelled: false,
            calendar: None,
            sequence: None,
        }
    }

    fn with_uid(account_id: &str, id: &str, uid: Option<&str>, cancelled: bool) -> Event {
        Event {
            uid: uid.map(str::to_owned),
            cancelled,
            ..meeting(account_id, id, 9)
        }
    }

    fn uids(list: &[&str]) -> HashSet<String> {
        list.iter().map(|&uid| uid.to_owned()).collect()
    }

    fn in_calendar(e: Event, href: &str) -> Event {
        Event {
            calendar: Some(href.into()),
            ..e
        }
    }

    fn on_day(mut e: Event, day: u32) -> Event {
        e.start.day = day;
        e.end.day = day;
        e
    }

    fn calendar_of(account_id: &str, href: &str) -> CalendarOf {
        CalendarOf {
            account_id: account_id.into(),
            href: href.into(),
            name: href.into(),
        }
    }

    // The mailbox as a whole did not answer when `href` is none.
    fn down(account_id: &str, href: Option<&str>) -> Failed {
        Failed {
            account_id: account_id.into(),
            calendar: href.map(str::to_owned),
            href: href.map(str::to_owned),
            error: CmdError::new(ErrorKind::Network, "down"),
        }
    }

    fn fresh(events: Vec<Event>, failed: Vec<Failed>, calendars: Vec<CalendarOf>) -> Span {
        Span {
            events,
            failed,
            calendars,
        }
    }

    // From midnight of December `first`, 2026 to midnight of December `second`, UTC.
    fn days(first: u32, second: u32) -> (i64, i64) {
        let midnight = |day| Utc.with_ymd_and_hms(2026, 12, day, 0, 0, 0).unwrap().timestamp();
        (midnight(first), midnight(second))
    }

    fn ids_of(events: &[Event]) -> Vec<&str> {
        events.iter().map(|e| e.id.as_str()).collect()
    }

    fn asked(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|&id| id.to_owned()).collect()
    }

    fn saved_by(rows: Vec<(&str, Saved)>) -> HashMap<String, Saved> {
        rows.into_iter().map(|(id, row)| (id.to_owned(), row)).collect()
    }

    #[test]
    fn a_mailbox_that_answered_replaces_its_saved_meetings() {
        let saved = saved_by(vec![(
            "a",
            Saved {
                events: vec![
                    in_calendar(meeting("a", "kept", 9), "cal"),
                    in_calendar(meeting("a", "gone", 11), "cal"),
                ],
                calendars: vec![calendar_of("a", "cal")],
            },
        )]);
        let mut span = fresh(
            vec![in_calendar(meeting("a", "kept", 9), "cal")],
            Vec::new(),
            vec![calendar_of("a", "cal")],
        );
        let rows = merge(&mut span, &asked(&["a"]), &saved, days(9, 10), &HashMap::new());
        assert_eq!(ids_of(&span.events), ["kept"], "a meeting gone on the server is gone");
        assert_eq!(
            rows,
            [(
                "a".to_owned(),
                Saved {
                    events: span.events.clone(),
                    calendars: span.calendars.clone(),
                }
            )]
        );
    }

    #[test]
    fn a_mailbox_failed_as_a_whole_shows_its_saved_meetings_and_stays_failed() {
        let saved = saved_by(vec![(
            "a",
            Saved {
                events: vec![in_calendar(meeting("a", "old", 9), "cal")],
                calendars: vec![calendar_of("a", "cal")],
            },
        )]);
        let mut span = fresh(
            vec![meeting("b", "new", 10)],
            vec![down("a", None)],
            vec![calendar_of("b", "other")],
        );
        let rows = merge(&mut span, &asked(&["a", "b"]), &saved, days(9, 10), &HashMap::new());
        assert_eq!(ids_of(&span.events), ["new", "old"]);
        assert_eq!(span.calendars, [calendar_of("b", "other"), calendar_of("a", "cal")]);
        assert_eq!(
            span.failed.iter().map(|f| f.account_id.as_str()).collect::<Vec<_>>(),
            ["a"],
            "the mailbox still did not answer"
        );
        assert_eq!(
            rows.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["b"],
            "nothing is saved for a mailbox that did not answer"
        );
    }

    #[test]
    fn a_failed_calendar_keeps_its_saved_meetings_while_the_others_are_fresh() {
        let calendars = vec![calendar_of("a", "/work/"), calendar_of("a", "/home/")];
        let saved = saved_by(vec![(
            "a",
            Saved {
                events: vec![
                    in_calendar(meeting("a", "old-work", 9), "/work/"),
                    in_calendar(meeting("a", "old-home", 10), "/home/"),
                ],
                calendars: calendars.clone(),
            },
        )]);
        let mut span = fresh(
            vec![in_calendar(meeting("a", "new-work", 11), "/work/")],
            vec![down("a", Some("/home/"))],
            calendars,
        );
        let rows = merge(&mut span, &asked(&["a"]), &saved, days(9, 10), &HashMap::new());
        assert_eq!(ids_of(&span.events), ["new-work", "old-home"]);
        assert_eq!(span.failed.len(), 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(ids_of(&rows[0].1.events), ["new-work", "old-home"]);
    }

    #[test]
    fn saved_meetings_outside_the_period_are_not_shown() {
        let week = |account_id: &str| Saved {
            events: vec![
                in_calendar(meeting(account_id, "ninth", 9), "cal"),
                in_calendar(on_day(meeting(account_id, "tenth", 9), 10), "cal"),
            ],
            calendars: vec![calendar_of(account_id, "cal")],
        };
        let saved = saved_by(vec![("a", week("a")), ("b", week("b"))]);
        let mut span = fresh(
            Vec::new(),
            vec![down("a", None), down("b", Some("cal"))],
            vec![calendar_of("b", "cal")],
        );
        let rows = merge(&mut span, &asked(&["a", "b"]), &saved, days(9, 10), &HashMap::new());
        assert_eq!(ids_of(&span.events), ["ninth", "ninth"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            ids_of(&rows[0].1.events),
            ["ninth"],
            "the day saved holds its own meetings"
        );
    }

    #[test]
    fn saved_meetings_of_a_calendar_hidden_now_are_not_shown() {
        let saved = saved_by(vec![(
            "a",
            Saved {
                events: vec![
                    in_calendar(meeting("a", "work", 9), "/work/"),
                    in_calendar(meeting("a", "home", 10), "/home/"),
                    meeting("a", "nowhere", 11),
                ],
                calendars: vec![calendar_of("a", "/work/"), calendar_of("a", "/home/")],
            },
        )]);
        let mut span = fresh(Vec::new(), vec![down("a", None)], Vec::new());
        let hidden = HashMap::from([("a".to_owned(), HashSet::from(["/home/".to_owned()]))]);
        merge(&mut span, &asked(&["a"]), &saved, days(9, 10), &hidden);
        assert_eq!(ids_of(&span.events), ["work", "nowhere"]);
        assert_eq!(span.calendars.len(), 2, "a hidden calendar keeps its place");
    }

    #[test]
    fn a_mailbox_not_asked_brings_nothing_saved() {
        let saved = saved_by(vec![
            (
                "a",
                Saved {
                    events: vec![meeting("a", "a-old", 9)],
                    calendars: vec![calendar_of("a", "cal")],
                },
            ),
            (
                "b",
                Saved {
                    events: vec![meeting("b", "b-old", 9)],
                    calendars: vec![calendar_of("b", "cal")],
                },
            ),
        ]);
        let mut span = fresh(Vec::new(), vec![down("a", None)], Vec::new());
        let rows = merge(&mut span, &asked(&["a"]), &saved, days(9, 10), &HashMap::new());
        assert_eq!(ids_of(&span.events), ["a-old"]);
        assert_eq!(span.calendars, [calendar_of("a", "cal")]);
        assert!(rows.is_empty());
    }

    #[test]
    fn a_saved_body_keeps_the_sequence() {
        let saved = Saved {
            events: vec![Event {
                uid: Some("m@x".into()),
                sequence: Some(3),
                mine: Mine::Tentative,
                cancelled: true,
                ..in_calendar(meeting("a", "1", 9), "cal")
            }],
            calendars: vec![calendar_of("a", "cal")],
        };
        let body = body_of(saved.clone()).unwrap();
        assert_eq!(saved_of("a", &body).unwrap(), saved);
        assert!(saved_of("a", "{").is_err());
    }

    #[test]
    fn an_answered_mailbox_with_a_failed_calendar_and_nothing_saved_saves_nothing() {
        let calendars = vec![calendar_of("a", "/work/"), calendar_of("a", "/home/")];
        let mut span = fresh(
            vec![in_calendar(meeting("a", "work", 9), "/work/")],
            vec![down("a", Some("/home/"))],
            calendars,
        );
        let rows = merge(&mut span, &asked(&["a"]), &HashMap::new(), days(9, 10), &HashMap::new());
        assert_eq!(ids_of(&span.events), ["work"], "the fresh meetings show");
        assert!(
            rows.is_empty(),
            "a window without the failed calendar would claim it empty"
        );
    }

    #[test]
    fn a_meeting_touching_the_period_only_at_its_bound_is_out_of_it() {
        let nine = meeting("a", "m", 9);
        let hour = |h| Utc.with_ymd_and_hms(2026, 12, 9, h, 0, 0).unwrap().timestamp();
        assert!(within(&nine, (hour(9), hour(10))));
        assert!(!within(&nine, (hour(10), hour(11))), "it ends at the period's start");
        assert!(!within(&nine, (hour(8), hour(9))), "it starts at the period's end");
        let mut nowhen = meeting("a", "m", 9);
        nowhen.start.day = 31;
        nowhen.start.month = 2;
        nowhen.end = nowhen.start.clone();
        assert_eq!(instant(&nowhen.start), None);
        assert!(within(&nowhen, (hour(10), hour(11))), "a moment not told is kept");
    }

    // The occurrence `n` of a series in `cal`, as the server flags it.
    fn occurrence(n: u32, cancelled: bool) -> Event {
        Event {
            uid: Some("series@x".into()),
            cancelled,
            ..in_calendar(on_day(meeting("a", &format!("s#{n}"), 9), 8 + n), "cal")
        }
    }

    fn row_of(events: Vec<Event>) -> Saved {
        Saved {
            events,
            calendars: Vec::new(),
        }
    }

    #[test]
    fn a_removed_occurrence_leaves_the_live_ones_of_its_series() {
        let cut = Cut {
            event: occurrence(1, true),
            letter: None,
        };
        let mut row = row_of(vec![occurrence(1, true), occurrence(2, false), occurrence(3, false)]);
        assert!(drop_meeting(&mut row, "s#1", Some(&cut)));
        assert_eq!(ids_of(&row.events), ["s#2", "s#3"]);
    }

    #[test]
    fn a_meeting_with_the_same_uid_in_another_calendar_stays() {
        let cut = Cut {
            event: occurrence(1, true),
            letter: Some(1),
        };
        let elsewhere = Event {
            id: "copy".into(),
            ..in_calendar(occurrence(1, true), "other")
        };
        let mut row = row_of(vec![occurrence(1, true), elsewhere]);
        assert!(drop_meeting(&mut row, "s#1", Some(&cut)));
        assert_eq!(ids_of(&row.events), ["copy"]);
    }

    #[test]
    fn a_series_a_letter_cancelled_leaves_every_saved_window() {
        let cut = Cut {
            event: occurrence(1, false),
            letter: Some(1),
        };
        let other = Event {
            uid: Some("other@x".into()),
            ..in_calendar(meeting("a", "other", 10), "cal")
        };
        let mut week = row_of(vec![occurrence(1, false), occurrence(2, false), other]);
        let mut day = row_of(vec![occurrence(1, false)]);
        let mut untouched = row_of(vec![occurrence(3, false)]);
        untouched.events[0].uid = Some("another@x".into());
        assert!(drop_meeting(&mut week, "s#1", Some(&cut)));
        assert!(drop_meeting(&mut day, "s#1", Some(&cut)));
        assert!(!drop_meeting(&mut untouched, "s#1", Some(&cut)));
        assert_eq!(ids_of(&week.events), ["other"]);
        assert!(day.events.is_empty());
        assert_eq!(untouched.events.len(), 1);
    }

    #[test]
    fn a_removed_meeting_without_a_uid_or_gone_already_leaves_by_its_id() {
        let cut = Cut {
            event: meeting("a", "1", 9),
            letter: Some(1),
        };
        let mut row = row_of(vec![meeting("a", "1", 9), meeting("a", "2", 10)]);
        assert!(drop_meeting(&mut row, "1", Some(&cut)));
        assert_eq!(ids_of(&row.events), ["2"]);
        let mut row = row_of(vec![occurrence(1, false), occurrence(2, false)]);
        assert!(drop_meeting(&mut row, "s#1", None), "the server had it gone already");
        assert_eq!(ids_of(&row.events), ["s#2"]);
        assert!(
            !drop_meeting(&mut row, "none", None),
            "a meeting not saved changes nothing"
        );
    }

    #[test]
    fn the_letters_are_asked_of_the_meetings_not_cancelled_by_their_mailbox() {
        let events = [
            with_uid("a", "1", Some("held@x"), false),
            with_uid("a", "2", Some("held@x"), false),
            with_uid("a", "3", Some("gone@x"), false),
            with_uid("b", "4", Some("gone@x"), false),
            with_uid("a", "5", None, false),
            with_uid("a", "6", Some("said@x"), true),
        ];
        assert_eq!(
            open_uids(&events),
            HashMap::from([
                ("a".to_owned(), uids(&["held@x", "gone@x"])),
                ("b".to_owned(), uids(&["gone@x"])),
            ])
        );
    }

    /// Removing one attendee sends them a cancellation of the meeting's `UID`, and its copy lands
    /// in the organizer's Sent.
    #[test]
    fn the_letters_are_not_asked_of_the_organizer_s_own_meeting() {
        let mine = Event {
            mine: Mine::Organizer,
            ..with_uid("a", "1", Some("mine@x"), false)
        };
        let events = [mine, with_uid("a", "2", Some("theirs@x"), false)];
        assert_eq!(
            open_uids(&events),
            HashMap::from([("a".to_owned(), uids(&["theirs@x"]))])
        );
    }

    fn marks(events: &[Event]) -> Vec<(&str, bool)> {
        events.iter().map(|e| (e.id.as_str(), e.cancelled)).collect()
    }

    /// The letters of one mailbox say nothing of another's meeting with the same `UID`.
    #[test]
    fn a_meeting_is_cancelled_by_the_letters_of_its_own_mailbox() {
        let mut events = [
            with_uid("a", "held", Some("held@x"), false),
            with_uid("a", "gone", Some("gone@x"), false),
            with_uid("b", "theirs", Some("gone@x"), false),
            with_uid("a", "bare", None, false),
            with_uid("a", "said", Some("said@x"), true),
        ];
        let cancelled = HashMap::from([("a".to_owned(), HashMap::from([("gone@x".to_owned(), 0)]))]);
        mark_cancelled(&mut events, &cancelled);
        assert_eq!(
            marks(&events),
            [
                ("held", false),
                ("gone", true),
                ("theirs", false),
                ("bare", false),
                ("said", true)
            ]
        );
    }

    /// A cancellation asked by the `UID` of one meeting of the mailbox leaves the organizer's own
    /// with that `UID` as its server says.
    #[test]
    fn a_cancellation_by_letter_leaves_the_organizer_s_meeting_alone() {
        let mut events = [
            Event {
                mine: Mine::Organizer,
                ..with_uid("a", "mine", Some("one@x"), false)
            },
            Event {
                mine: Mine::Unanswered,
                ..with_uid("a", "theirs", Some("one@x"), false)
            },
        ];
        let cancelled = HashMap::from([("a".to_owned(), HashMap::from([("one@x".to_owned(), 0)]))]);
        mark_cancelled(&mut events, &cancelled);
        assert_eq!(marks(&events), [("mine", false), ("theirs", true)]);
    }

    /// A re-invitation after the cancellation may have gone to Trash with its body.
    #[test]
    fn a_cancellation_of_an_older_version_leaves_the_meeting_held() {
        let of = |id: &str, uid: &str, sequence: Option<u32>| Event {
            sequence,
            ..with_uid("a", id, Some(uid), false)
        };
        let mut events = [
            of("newer", "one@x", Some(2)),
            of("same", "two@x", Some(2)),
            of("unknown", "three@x", None),
        ];
        let versions = HashMap::from([
            ("one@x".to_owned(), 1),
            ("two@x".to_owned(), 2),
            ("three@x".to_owned(), 1),
        ]);
        mark_cancelled(&mut events, &HashMap::from([("a".to_owned(), versions)]));
        assert_eq!(marks(&events), [("newer", false), ("same", true), ("unknown", true)]);
    }

    /// A letter of `account` in its inbox with a calendar of `method` about the meeting `uid`.
    fn cached(store: &Store, account: &str, n: u32, method: &str, uid: &str) {
        use depesha_core::domain::{Flags, Folder, FolderRole};
        use depesha_core::message::Summary;
        use depesha_core::store::NewMessage;

        let inbox = Folder {
            name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: Some(FolderRole::Inbox),
            selectable: true,
            hidden: false,
        };
        store.replace_folders(account, &[inbox]).unwrap();
        let summary = Summary {
            message_id: Some(format!("m{n}@x")),
            subject: "Встреча".into(),
            date: Some(1_000 * i64::from(n)),
            ..Summary::default()
        };
        let id = store
            .insert_message(
                account,
                "INBOX",
                &NewMessage {
                    uid: n,
                    summary: &summary,
                    fallback_date: 1_000,
                    size: 1,
                    flags: Flags::default(),
                    keywords: Vec::new(),
                },
            )
            .unwrap();
        let raw = format!(
            "From: boss@example.org\r\nTo: me@example.org\r\nSubject: Встреча\r\nMIME-Version: 1.0\r\n\
             Content-Type: text/calendar; charset=utf-8; method={method}\r\n\r\n\
             BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
             SEQUENCE:1\r\nSUMMARY:Встреча\r\nDTSTART:20261209T090000Z\r\nDTEND:20261209T100000Z\r\n\
             END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        store.save_body(id, raw.as_bytes(), "").unwrap();
    }

    #[tokio::test]
    async fn a_cancelling_letter_in_the_cache_cancels_the_meeting() {
        let store = Store::open_in_memory().unwrap();
        cached(&store, "a", 1, "REQUEST", "gone@x");
        cached(&store, "a", 2, "CANCEL", "gone@x");
        cached(&store, "a", 3, "REQUEST", "held@x");
        let mut events = [
            with_uid("a", "gone", Some("gone@x"), false),
            with_uid("a", "held", Some("held@x"), false),
            Event {
                sequence: Some(2),
                ..with_uid("a", "again", Some("gone@x"), false)
            },
        ];
        cancel_by_letters(&Arc::new(store), &mut events).await;
        assert_eq!(marks(&events), [("gone", true), ("held", false), ("again", false)]);
    }

    fn busy() -> Error {
        Error::Ews {
            code: "ErrorServerBusy".into(),
            message: "busy".into(),
            back_off: None,
        }
    }

    async fn ask_once(service: &Service<Seat>, mailboxes: &[&Fake]) -> Span {
        ask_only(service, mailboxes, |_| true).await
    }

    async fn ask_only(service: &Service<Seat>, mailboxes: &[&Fake], asked: impl Fn(&str) -> bool) -> Span {
        ask_marking(service, mailboxes, asked).await.0
    }

    // The keyring gave the secrets of these mailboxes.
    fn sources_of(service: &Service<Seat>, mailboxes: &[&Fake]) -> Sources<Fake> {
        Sources {
            mailboxes: mailboxes.iter().map(|&m| m.clone()).collect(),
            unread: Vec::new(),
            begun: service.generations(),
        }
    }

    // With whether a mark of a refused login changed.
    async fn ask_marking(service: &Service<Seat>, mailboxes: &[&Fake], asked: impl Fn(&str) -> bool) -> (Span, bool) {
        let from = Utc.with_ymd_and_hms(2026, 12, 6, 21, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 13, 21, 0, 0).unwrap();
        ask_all(service, sources_of(service, mailboxes), from, to, asked).await
    }

    fn ids(span: &Span) -> Vec<&str> {
        span.events.iter().map(|e| e.id.as_str()).collect()
    }

    fn failed(span: &Span) -> Vec<&str> {
        span.failed.iter().map(|f| f.account_id.as_str()).collect()
    }

    fn failed_calendars(span: &Span) -> Vec<(&str, Option<&str>, Option<&str>)> {
        span.failed
            .iter()
            .map(|f| (f.account_id.as_str(), f.calendar.as_deref(), f.href.as_deref()))
            .collect()
    }

    fn refused() -> depesha_core::Result<Vec<Event>> {
        Err(Error::Auth("CalDAV: HTTP 401".into()))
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

    async fn background(service: &Service<Seat>, mailboxes: &[&Fake]) -> Span {
        let from = Utc.with_ymd_and_hms(2026, 12, 9, 15, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 9, 17, 0, 0).unwrap();
        ask_background(service, sources_of(service, mailboxes), from, to, |_| true)
            .await
            .0
    }

    fn locked() -> CmdError {
        CmdError::new(ErrorKind::Keyring, "the keyring is locked")
    }

    // The mailbox `a`, whose secret the keyring gives or not, beside `b`.
    fn with_secret(service: &Service<Seat>, a: CmdResult<Option<Fake>>, b: &Fake) -> (Sources<Fake>, bool) {
        let found = vec![("a".to_owned(), a), ("b".to_owned(), Ok(Some(b.clone())))];
        Sources::of(service, service.generations(), found)
    }

    #[tokio::test]
    async fn a_mailbox_whose_secret_is_not_read_fails_as_a_whole_and_keeps_its_session_and_saved_meetings() {
        let service = Service::default();
        let a = fake(
            "a",
            vec![Ok(vec![meeting("a", "m", 9)]), Ok(vec![meeting("a", "m", 9)])],
        );
        let b = fake("b", vec![Ok(Vec::new()), Ok(vec![meeting("b", "n", 10)])]);
        ask_once(&service, &[&a, &b]).await;
        let (from, to) = days(9, 10);
        let window = |t| DateTime::from_timestamp(t, 0).unwrap();
        for background in [false, true] {
            let (sources, _) = with_secret(&service, Err(locked()), &b);
            let ids: Vec<String> = sources.ids().map(str::to_owned).collect();
            assert_eq!(ids, ["b", "a"], "the saved meetings are looked up for both");
            let (mut span, _) = if background {
                ask_background(&service, sources, window(from), window(to), |_| true).await
            } else {
                ask_all(&service, sources, window(from), window(to), |_| true).await
            };
            assert_eq!(failed_calendars(&span), [("a", None, None)]);
            assert_eq!(span.failed[0].error.kind, ErrorKind::Keyring);
            let saved = saved_by(vec![(
                "a",
                Saved {
                    events: vec![meeting("a", "old", 9)],
                    calendars: Vec::new(),
                },
            )]);
            merge(&mut span, &ids, &saved, (from, to), &HashMap::new());
            assert!(ids_of(&span.events).contains(&"old"));
        }
        assert!(!service.held("a"), "the background asks it again");
        let (sources, _) = with_secret(&service, Ok(Some(a.clone())), &b);
        let (span, _) = ask_all(&service, sources, window(from), window(to), |_| true).await;
        assert_eq!((ids(&span), failed(&span)), (vec!["m"], Vec::new()));
        assert_eq!(opened_and_asked(&a), (1, vec![1, 1]), "over the session kept");
    }

    // A paused mailbox is left out of the background with its secret unread too.
    #[tokio::test]
    async fn an_unread_secret_of_a_mailbox_left_out_is_no_failure() {
        let service = Service::default();
        let (sources, _) = with_secret(&service, Err(locked()), &fake("b", Vec::new()));
        let (from, to) = days(9, 10);
        let window = |t| DateTime::from_timestamp(t, 0).unwrap();
        let (span, _) = ask_background(&service, sources, window(from), window(to), |id| id != "a").await;
        assert!(span.failed.is_empty());
    }

    // The plugin asks the statuses again on each `calendar-changed` this change brings.
    #[test]
    fn a_secret_is_told_of_when_it_stops_or_starts_to_be_read() {
        let service = Service::default();
        let b = fake("b", Vec::new());
        let mut told = Vec::new();
        for secret in [Ok(None), Err(locked()), Err(locked()), Ok(None), Ok(None)] {
            told.push(with_secret(&service, secret, &b).1);
        }
        assert_eq!(told, [false, true, false, true, false]);
        assert!(with_secret(&service, Err(locked()), &b).1);
        let begun = service.generations();
        assert!(service.forget("a"), "the mark goes with the settings it was of");
        assert!(
            !service.note_secret("a", &begun, false),
            "a read begun before `forget` changes no mark"
        );
    }

    #[test]
    fn a_secret_not_read_is_ready_and_leaves_the_other_statuses() {
        let service: Service<Seat> = Service::default();
        let status = |a: CmdResult<bool>| {
            let found = vec![
                ("a".to_owned(), Kind::Yandex, a),
                ("b".to_owned(), Kind::Exchange, Ok(false)),
                ("c".to_owned(), Kind::Google, Ok(false)),
            ];
            let (all, changed) = statuses(&service, &service.generations(), found);
            (all.iter().map(|s| s.state).collect::<Vec<_>>(), changed)
        };
        let ready = [State::Ready, State::Ready, State::NeedsAccess];
        assert_eq!(status(Err(locked())), (ready.to_vec(), true));
        assert_eq!(status(Err(locked())), (ready.to_vec(), false));
        assert_eq!(
            status(Ok(false)),
            (vec![State::NeedsPassword, State::Ready, State::NeedsAccess], true)
        );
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
            assert!(!service.refused("a"));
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

    async fn remove_once(service: &Service<Seat>, mailbox: &Fake, id: &str) -> depesha_core::Result<()> {
        remove_with(service, mailbox, id, &Arc::new(Store::open_in_memory().unwrap())).await
    }

    async fn remove_with(
        service: &Service<Seat>,
        mailbox: &Fake,
        id: &str,
        store: &Arc<Store>,
    ) -> depesha_core::Result<()> {
        let removal = Ask::Remove {
            id,
            version: Some("\"7\""),
            store,
        };
        ask(&service.slot(mailbox.id()), mailbox, removal).await.map(drop)
    }

    // The session the grid's reads keep, with the calendars it listed, hidden ones too.
    #[tokio::test]
    async fn a_meeting_is_removed_over_the_kept_session_with_its_calendars() {
        let service = Service::default();
        let a = caldav("a", &[("one", "Один"), ("two", "Два")], &["two"], Vec::new());
        ask_once(&service, &[&a]).await;
        remove_once(&service, &a, "one/m.ics").await.unwrap();
        assert_eq!(opened_and_asked(&a), (1, vec![1, 1]));
        let script = lock(&a.script);
        assert_eq!(script.finds, [("one/m.ics".to_owned(), Some("\"7\"".to_owned()), 2)]);
        assert_eq!(script.removes, [("one/m.ics".to_owned(), None)]);
        assert_eq!(script.listed, 1);
    }

    /// The removal is given the letter about the UID of the meeting it read, whatever the server
    /// says of that meeting: the other `VEVENT`s of its object are held by the letter as the
    /// listing holds them.
    #[tokio::test]
    async fn a_removal_is_given_the_letter_that_cancels_the_meeting_it_read() {
        let store = Store::open_in_memory().unwrap();
        cached(&store, "a", 1, "REQUEST", "gone@x");
        cached(&store, "a", 2, "CANCEL", "gone@x");
        let store = Arc::new(store);
        let organizer = Event {
            mine: Mine::Organizer,
            ..with_uid("a", "mine", Some("gone@x"), false)
        };
        let found = [
            with_uid("a", "live", Some("gone@x"), false),
            with_uid("a", "held", Some("held@x"), false),
            with_uid("a", "flagged", Some("gone@x"), true),
            organizer,
        ];
        let service = Service::default();
        let a = fake("a", Vec::new());
        lock(&a.script).found = found.into_iter().map(Some).collect();
        for id in ["live", "held", "flagged", "mine"] {
            remove_with(&service, &a, id, &store).await.unwrap();
        }
        let script = lock(&a.script);
        let removes: Vec<(&str, Option<u32>)> = script.removes.iter().map(|(id, l)| (id.as_str(), *l)).collect();
        assert_eq!(
            removes,
            [
                ("live", Some(1)),
                ("held", None),
                ("flagged", Some(1)),
                ("mine", Some(1))
            ]
        );
    }

    /// A meeting gone already leaves nothing to write.
    #[tokio::test]
    async fn a_meeting_gone_before_its_removal_is_removed() {
        let service = Service::default();
        let a = fake("a", Vec::new());
        lock(&a.script).found = VecDeque::from([None]);
        remove_once(&service, &a, "m").await.unwrap();
        let script = lock(&a.script);
        assert_eq!(script.finds.len(), 1);
        assert!(script.removes.is_empty());
    }

    /// The removal tells which meeting it took and the letter it took it by, for the cache to
    /// follow the server's cut.
    #[tokio::test]
    async fn a_removal_tells_the_meeting_it_took_and_the_letter() {
        let store = Store::open_in_memory().unwrap();
        cached(&store, "a", 1, "CANCEL", "gone@x");
        let store = Arc::new(store);
        let live = in_calendar(with_uid("a", "live", Some("gone@x"), false), "cal");
        let service = Service::default();
        let a = fake("a", Vec::new());
        lock(&a.script).found = VecDeque::from([Some(live.clone()), None]);
        let mut removed = Vec::new();
        for _ in 0..2 {
            let removal = Ask::Remove {
                id: "live",
                version: None,
                store: &store,
            };
            removed.push(ask(&service.slot(a.id()), &a, removal).await.unwrap().removed);
        }
        let cut = Cut {
            event: live,
            letter: Some(1),
        };
        assert_eq!(removed, [Some(cut), None]);
    }

    // Run again, a removal the server may have made would meet its own change. A connection lost
    // before the request went out is no such failure, and the removal runs again from its read.
    #[tokio::test]
    async fn a_removal_the_server_may_have_made_is_not_sent_again() {
        let failures = [
            ("unconfirmed", Error::Said(Say::CalendarUnconfirmed), 1, 1),
            ("changed", Error::Said(Say::CalendarChanged), 1, 1),
            ("closed", Error::Closed, 2, 2),
        ];
        for (name, failure, sent, opened) in failures {
            let service = Service::default();
            let a = fake("a", Vec::new());
            lock(&a.script).removals = VecDeque::from([Err(failure)]);
            ask_once(&service, &[&a]).await;
            let removed = remove_once(&service, &a, "m").await;
            assert_eq!(removed.is_ok(), sent == 2, "{name}");
            assert_eq!(lock(&a.script).removes.len(), sent, "{name}");
            assert_eq!(lock(&a.script).finds.len(), sent, "{name}: each run reads first");
            assert_eq!(opened_and_asked(&a).0, opened, "{name}");
            ask_once(&service, &[&a]).await;
            assert_eq!(opened_and_asked(&a).0, opened, "{name}: the session is kept");
        }
    }

    #[test]
    fn a_google_meeting_is_not_removed_yet() {
        assert!(removable(Kind::Exchange).is_ok());
        assert!(removable(Kind::Yandex).is_ok());
        assert_eq!(removable(Kind::Google).unwrap_err().kind, ErrorKind::Unsupported);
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
        let closed = Error::Said(Say::CalendarHttp {
            status: 403,
            reason: None,
        });
        let a = caldav(
            "a",
            &[("/home/", "Дом"), ("/work/", "Работа")],
            &[],
            vec![Err(closed), Ok(vec![meeting("a", "m", 9)])],
        );
        let span = ask_once(&Service::default(), &[&a]).await;
        assert_eq!(ids(&span), ["m"]);
        assert_eq!(failed_calendars(&span), [("a", Some("Дом"), Some("/home/"))]);
        assert_eq!(span.failed[0].error.kind, ErrorKind::Other);
    }

    #[tokio::test]
    async fn a_calendar_cut_off_by_the_network_the_login_or_a_wait_fails_its_whole_mailbox() {
        for whole in [
            Error::Timeout("HTTP answer"),
            Error::Auth("CalDAV: HTTP 401".into()),
            Error::Said(Say::CalendarUnavailable { status: 429 }),
        ] {
            let kind = whole.kind();
            let a = caldav(
                "a",
                &[("/home/", "Дом"), ("/work/", "Работа"), ("/team/", "Команда")],
                &[],
                vec![Ok(vec![meeting("a", "m", 9)]), Err(whole)],
            );
            let span = ask_once(&Service::default(), &[&a]).await;
            assert!(span.events.is_empty());
            assert_eq!(failed_calendars(&span), [("a", None, None)]);
            assert_eq!(span.failed[0].error.kind, kind);
            assert_eq!(lock(&a.script).asked_calendars, ["/home/", "/work/"], "{kind:?}");
        }
    }

    // One dead server is one failure, and the reminders keep the mailbox's meetings.
    #[tokio::test]
    async fn a_mailbox_whose_calendars_all_failed_fails_once_as_a_whole() {
        let tls = Error::Tls(tokio_rustls::rustls::Error::DecryptError);
        let a = caldav(
            "a",
            &[("/home/", "Дом"), ("/hidden/", "Скрытый"), ("/work/", "Работа")],
            &["/hidden/"],
            vec![
                Err(tls),
                Err(Error::Said(Say::CalendarHttp {
                    status: 404,
                    reason: None,
                })),
            ],
        );
        let span = ask_once(&Service::default(), &[&a]).await;
        assert!(span.events.is_empty() && span.calendars.is_empty());
        assert_eq!(failed_calendars(&span), [("a", None, None)]);
        assert_eq!(span.failed[0].error.tag, "tls");

        let none_shown = caldav("b", &[("/home/", "Дом")], &["/home/"], Vec::new());
        assert!(ask_once(&Service::default(), &[&none_shown]).await.failed.is_empty());
    }

    #[tokio::test]
    async fn the_calendars_are_listed_again_once_the_list_is_old() {
        let service = Service::default();
        let a = caldav("a", &[("/home/", "Дом")], &[], Vec::new());
        lock(&a.script).now = 1_796_590_800;
        ask_once(&service, &[&a]).await;
        lock(&a.script).calendars = listing(&[("/home/", "Дом"), ("/work/", "Работа")]);
        lock(&a.script).now += LISTED_FOR - 1;
        assert_eq!(ask_once(&service, &[&a]).await.calendars.len(), 1);
        lock(&a.script).now += 1;
        let span = ask_once(&service, &[&a]).await;
        let hrefs: Vec<&str> = span.calendars.iter().map(|c| c.href.as_str()).collect();
        assert_eq!(hrefs, ["/home/", "/work/"]);
        let script = lock(&a.script);
        assert_eq!(script.listed, 2);
        assert_eq!(script.asked_calendars, ["/home/", "/home/", "/home/", "/work/"]);
        assert_eq!(script.opened, 1);
    }

    // A calendar deleted on the server answers 404 and must drop out of the list.
    #[tokio::test]
    async fn a_calendar_that_failed_has_the_calendars_listed_again() {
        let service = Service::default();
        let gone = Error::Said(Say::CalendarHttp {
            status: 404,
            reason: None,
        });
        let a = caldav(
            "a",
            &[("/home/", "Дом"), ("/work/", "Работа")],
            &[],
            vec![
                Err(gone),
                Ok(vec![meeting("a", "m", 9)]),
                Ok(vec![meeting("a", "m", 9)]),
            ],
        );
        let first = ask_once(&service, &[&a]).await;
        assert_eq!(failed_calendars(&first), [("a", Some("Дом"), Some("/home/"))]);
        lock(&a.script).calendars = listing(&[("/work/", "Работа")]);
        let second = ask_once(&service, &[&a]).await;
        assert!(second.failed.is_empty());
        assert_eq!(ids(&second), ["m"]);
        assert_eq!(second.calendars.len(), 1);
        let script = lock(&a.script);
        assert_eq!(script.listed, 2);
        assert_eq!(script.asked_calendars, ["/home/", "/work/", "/work/"]);
        assert_eq!(script.opened, 1);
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
        assert_eq!(
            listed,
            [
                ("a", "/c/", "Ц"),
                ("a", "/a/", "А"),
                ("a", "/b/", "Б"),
                ("x", "cal", "Календарь")
            ]
        );
        assert_eq!(ids(&span), ["c", "b", "x"]);
        assert_eq!(lock(&a.script).asked_calendars, ["/c/", "/b/"]);
    }

    #[tokio::test]
    async fn the_meetings_come_in_the_order_of_their_moments() {
        let mut moscow = meeting("a", "moscow", 10);
        moscow.start.offset = Some(3 * 3600);
        // Its fields alone would put it first.
        let mut unknown = meeting("a", "unknown", 0);
        (unknown.start.year, unknown.start.month, unknown.start.day) = (2025, 2, 30);
        let a = fake("a", vec![Ok(vec![unknown, meeting("a", "utc", 8), moscow])]);
        let span = ask_once(&Service::default(), &[&a]).await;
        assert_eq!(ids(&span), ["moscow", "utc", "unknown"]);
    }

    // The settings show the password refused, whoever asked.
    #[tokio::test]
    async fn a_refused_login_marks_the_mailbox_until_it_answers_or_is_forgotten() {
        let service = Service::default();
        let certificate = Error::Certificate(Box::new(CertProblem {
            host: "caldav.yandex.ru".into(),
            reason: "expired".into(),
            why: Default::default(),
            sha256: String::new(),
            subject: String::new(),
            issuer: String::new(),
            not_after: None,
        }));
        let a = fake("a", vec![refused(), Ok(Vec::new()), refused(), Err(certificate)]);
        lock(&a.script).fixed_login = true;
        ask_once(&service, &[&a]).await;
        assert!(service.refused("a"));
        assert!(!service.held("a"), "only the background holds a mailbox");
        ask_once(&service, &[&a]).await;
        assert!(!service.refused("a"));
        ask_once(&service, &[&a]).await;
        assert!(service.refused("a"));
        service.forget("a");
        assert!(!service.refused("a"));
        assert_eq!(failed(&ask_once(&service, &[&a]).await), ["a"]);
        assert!(!service.refused("a"), "a certificate is not a refused password");
    }

    // The plugin asks the statuses again on each `calendar-changed` this change brings.
    #[tokio::test]
    async fn an_ask_reports_the_mark_of_a_refused_login_only_when_it_changes() {
        let service = Service::default();
        let a = fake("a", vec![refused(), refused(), Ok(Vec::new()), Ok(Vec::new())]);
        lock(&a.script).fixed_login = true;
        let mut told = Vec::new();
        for _ in 0..4 {
            told.push(ask_marking(&service, &[&a], |_| true).await.1);
        }
        assert_eq!(told, [true, false, true, false]);
        let (_, told) = ask_marking(&service, &[&unreachable("b")], |_| true).await;
        assert!(!told, "a mailbox out of reach is not refused");
        let begun = service.generations();
        service.forget("a");
        assert!(
            !service.note_login("a", &begun, Some(ErrorKind::Auth), false),
            "an ask begun before `forget` changes no mark"
        );
    }

    // Saving a refused mailbox clears its mark, and the plugin hears of it from `account_save`:
    // the next ask that answers finds no mark to clear.
    #[tokio::test]
    async fn forgetting_a_mailbox_reports_only_a_mark_of_a_refused_login_it_cleared() {
        let service = Service::default();
        assert!(!service.forget("a"), "a mailbox never asked");
        let a = fake("a", vec![refused(), Err(Error::Closed)]);
        lock(&a.script).fixed_login = true;
        ask_once(&service, &[&a]).await;
        assert!(service.forget("a"));
        assert!(!service.refused("a"));
        assert!(!service.forget("a"), "the mark is gone already");
        ask_once(&service, &[&a]).await;
        assert!(!service.forget("a"), "a failure other than a refused login");
    }

    // The background may ask with the old password while the user saves a new one.
    #[tokio::test]
    async fn a_refusal_that_comes_after_the_mailbox_was_forgotten_marks_nothing() {
        let service = Service::default();
        let a = fake("a", vec![refused()]);
        let mailboxes = [&a];
        let (span, ()) = tokio::join!(biased; background(&service, &mailboxes), async {
            service.forget("a");
        });
        assert_eq!(failed(&span), ["a"]);
        assert!(!service.refused("a"));
        assert!(!service.held("a"));
        assert_eq!(failed(&background(&service, &[&a]).await), Vec::<&str>::new());
    }

    // Each look at the grid would cost two refused logins.
    #[tokio::test]
    async fn a_refused_password_is_not_sent_again_over_a_new_session() {
        let service = Service::default();
        let a = fake("a", vec![Ok(Vec::new()), refused(), refused()]);
        lock(&a.script).fixed_login = true;
        ask_once(&service, &[&a]).await;
        for _ in 0..2 {
            assert_eq!(failed(&ask_once(&service, &[&a]).await), ["a"]);
        }
        assert_eq!(opened_and_asked(&a), (2, vec![1, 1, 2]), "one login for each ask");
    }

    // The user may have saved a new password while the refused session was in use.
    #[tokio::test]
    async fn a_session_whose_password_was_refused_is_not_kept() {
        let service = Service::default();
        let a = fake("a", vec![Ok(Vec::new()), refused(), Ok(vec![meeting("a", "m", 9)])]);
        lock(&a.script).fixed_login = true;
        ask_once(&service, &[&a]).await;
        assert_eq!(failed(&ask_once(&service, &[&a]).await), ["a"]);
        assert_eq!(ids(&ask_once(&service, &[&a]).await), ["m"]);
        assert_eq!(opened_and_asked(&a), (2, vec![1, 1, 2]));
    }

    // An NTLM connection or a bearer may answer while a new login with the same mailbox would be
    // refused; a fixed password that answered is not wrong.
    #[tokio::test]
    async fn an_answer_lets_the_background_ask_again_only_a_mailbox_with_a_fixed_password() {
        let service = Service::default();
        let yandex = fake("y", vec![refused(), Ok(vec![meeting("y", "m", 9)])]);
        lock(&yandex.script).fixed_login = true;
        let exchange = fake("x", vec![refused(), Ok(vec![meeting("x", "n", 10)])]);
        background(&service, &[&yandex, &exchange]).await;
        assert!(service.held("y") && service.held("x"));
        assert_eq!(ids(&ask_once(&service, &[&yandex, &exchange]).await), ["m", "n"]);
        assert!(!service.held("y"));
        assert!(service.held("x"));
    }

    // `calendar_list` reads the list again however fresh the session's list is.
    #[tokio::test]
    async fn the_calendars_asked_for_are_read_again_within_their_time() {
        let service = Service::default();
        let a = caldav("a", &[("/home/", "Дом")], &[], Vec::new());
        lock(&a.script).now = 1_796_590_800;
        ask_once(&service, &[&a]).await;
        lock(&a.script).calendars = listing(&[("/home/", "Дом"), ("/work/", "Работа")]);
        let answer = ask(&service.slot("a"), &a, Ask::Calendars).await.unwrap();
        let hrefs: Vec<&str> = answer.calendars.iter().map(|c| c.href.as_str()).collect();
        assert_eq!(hrefs, ["/home/", "/work/"]);
        let script = lock(&a.script);
        assert_eq!((script.listed, script.opened), (2, 1));
    }

    // A fake Exchange on a local socket whose calendar folders are `cal` (the default), `work`
    // and `home`. Each `FindItem` is kept by its folder id and answers one meeting, whose body is
    // «Повестка».
    async fn exchange(asked: Arc<Mutex<Vec<String>>>) -> Session {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/EWS/Exchange.asmx", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_exchange(stream, asked.clone()));
            }
        });
        let config = EwsConfig {
            url,
            trusted_cert: None,
        };
        let creds = Credentials::new("me", "secret");
        depesha_core::ews::connect(&config, &creds, "me@x.test").await.unwrap()
    }

    async fn serve_exchange(stream: tokio::net::TcpStream, asked: Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::io::BufReader::new(stream);
        loop {
            let mut len = 0;
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let line = line.trim_end().to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(n) = line.strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            stream.read_exact(&mut body).await.unwrap();
            let reply = exchange_reply(&String::from_utf8(body).unwrap(), &asked);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/xml; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
                reply.len()
            );
            if stream
                .get_mut()
                .write_all(format!("{head}{reply}").as_bytes())
                .await
                .is_err()
            {
                return;
            }
        }
    }

    fn exchange_reply(request: &str, asked: &Mutex<Vec<String>>) -> String {
        let message = |op: &str, inner: &str| {
            format!(
                r#"<m:{op}ResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode>{inner}</m:{op}ResponseMessage>"#
            )
        };
        let (op, messages) = if request.contains("<m:GetFolder>") {
            // The login reads the inbox; the list reads the top of the mail, the calendar and
            // Deleted Items.
            let found: String = request
                .split(r#"<t:DistinguishedFolderId Id=""#)
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .map(|name| {
                    let id = match name {
                        "msgfolderroot" => "top",
                        "calendar" => "cal",
                        "deleteditems" => "bin",
                        other => other,
                    };
                    message(
                        "GetFolder",
                        &format!(r#"<m:Folders><t:Folder><t:FolderId Id="{id}"/></t:Folder></m:Folders>"#),
                    )
                })
                .collect();
            ("GetFolder", found)
        } else if request.contains("<m:FindFolder ") {
            let found: String = ["work", "cal", "home"]
                .iter()
                .map(|id| {
                    format!(
                        r#"<t:CalendarFolder><t:FolderId Id="{id}"/><t:ParentFolderId Id="top"/><t:FolderClass>IPF.Appointment</t:FolderClass><t:DisplayName>{id}</t:DisplayName></t:CalendarFolder>"#
                    )
                })
                .collect();
            let root = format!(
                r#"<m:RootFolder IncludesLastItemInRange="true"><t:Folders>{found}</t:Folders></m:RootFolder>"#
            );
            ("FindFolder", message("FindFolder", &root))
        } else if request.contains("<m:GetItem>") {
            let bodies: String = request
                .split(r#"<t:ItemId Id=""#)
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .map(|id| {
                    let item = format!(
                        r#"<m:Items><t:CalendarItem><t:ItemId Id="{id}"/><t:Body BodyType="Text">Повестка</t:Body></t:CalendarItem></m:Items>"#
                    );
                    message("GetItem", &item)
                })
                .collect();
            ("GetItem", bodies)
        } else {
            let folder = request
                .split(r#"<t:FolderId Id=""#)
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap();
            lock(asked).push(folder.to_owned());
            let item = format!(
                r#"<t:CalendarItem><t:ItemId Id="in-{folder}"/><t:Start>2026-12-09T09:00:00Z</t:Start><t:End>2026-12-09T10:00:00Z</t:End></t:CalendarItem>"#
            );
            let root =
                format!(r#"<m:RootFolder IncludesLastItemInRange="true"><t:Items>{item}</t:Items></m:RootFolder>"#);
            ("FindItem", message("FindItem", &root))
        };
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:{op}Response xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types"><m:ResponseMessages>{messages}</m:ResponseMessages></m:{op}Response></s:Body></s:Envelope>"#
        )
    }

    #[tokio::test]
    async fn an_exchange_mailbox_asks_each_calendar_folder_but_the_hidden_ones() {
        let asked = Arc::default();
        let mut listing = Listing {
            server: Ews {
                session: exchange(Arc::clone(&asked)).await,
                bodies: Bodies::default(),
            },
            calendars: None,
        };
        let from = Utc.with_ymd_and_hms(2026, 12, 6, 21, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 13, 21, 0, 0).unwrap();
        let hidden = HashSet::from(["work".to_owned()]);
        let answer = listing
            .answer(Ask::Events { from, to }, &hidden, "a", &[], 1_796_590_800)
            .await
            .unwrap();
        let listed: Vec<&str> = answer.calendars.iter().map(|c| c.href.as_str()).collect();
        assert_eq!(listed, ["cal", "work", "home"]);
        assert_eq!(*lock(&asked), ["cal", "home"]);
        let carried: Vec<_> = answer
            .events
            .iter()
            .map(|e| (e.id.as_str(), e.calendar.as_deref()))
            .collect();
        assert_eq!(carried, [("in-cal", Some("cal")), ("in-home", Some("home"))]);
        assert!(
            answer
                .events
                .iter()
                .all(|e| e.description.as_deref() == Some("Повестка"))
        );
    }

    #[test]
    fn the_calendar_is_allowed_only_by_the_mailboxs_own_google_account() {
        assert!(granted_to("Me.Name@Gmail.com", "me.name@gmail.com").is_ok());
        assert!(granted_to(" me@gmail.com", "me@gmail.com").is_ok());
        let other = granted_to("me@gmail.com", "someone@gmail.com").err().map(|e| e.kind);
        assert_eq!(other, Some(ErrorKind::BadRequest));
    }

    #[test]
    fn a_grant_is_kept_only_while_its_mailbox_is_on_google_at_the_same_address() {
        let google = signed_in(account("imap.gmail.com", false), OAuthProvider::Google);
        let kept = still_google(Ok(google.clone()), " Me@X.test").map(|a| a.id);
        assert_eq!(kept.ok().as_deref(), Some("a"));
        let mut moved = google;
        moved.email = "you@x.test".into();
        for (now, kind) in [
            (Err(CmdError::new(ErrorKind::NotFound, "removed")), ErrorKind::NotFound),
            (Ok(account("imap.gmail.com", false)), ErrorKind::BadRequest),
            (Ok(moved), ErrorKind::BadRequest),
        ] {
            assert_eq!(still_google(now, "me@x.test").err().map(|e| e.kind), Some(kind));
        }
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

    fn signed_in(mut account: Account, provider: OAuthProvider) -> Account {
        account.auth = AuthMethod::OAuth { provider };
        account
    }

    #[test]
    fn a_mailbox_has_a_calendar_on_exchange_on_yandex_and_on_google_by_oauth_only() {
        assert_eq!(kind(&account("mail.x.test", true)), Some(Kind::Exchange));
        assert_eq!(kind(&account("imap.yandex.ru", true)), Some(Kind::Exchange));
        assert_eq!(kind(&account("imap.yandex.ru", false)), Some(Kind::Yandex));
        assert_eq!(kind(&account("IMAP.Yandex.COM", false)), Some(Kind::Yandex));
        assert_eq!(kind(&account("imap.mail.ru", false)), None);
        assert_eq!(kind(&account("imap.yandex.ru.x.test", false)), None);
        let google = OAuthProvider::Google;
        assert_eq!(
            kind(&signed_in(account("imap.gmail.com", false), google)),
            Some(Kind::Google)
        );
        assert_eq!(kind(&account("imap.gmail.com", false)), None, "Google refuses Basic");
        assert_eq!(
            kind(&signed_in(account("mail.x.test", true), google)),
            Some(Kind::Exchange)
        );
        let yandex = signed_in(account("imap.yandex.ru", false), OAuthProvider::Yandex);
        assert_eq!(kind(&yandex), Some(Kind::Yandex));
    }

    #[test]
    fn a_calendar_is_ready_with_its_secret_until_it_is_refused() {
        for (kind, has_secret, refused, state) in [
            (Kind::Exchange, false, false, State::Ready),
            (Kind::Exchange, false, true, State::Ready),
            (Kind::Exchange, true, false, State::Ready),
            (Kind::Exchange, true, true, State::Ready),
            (Kind::Yandex, false, false, State::NeedsPassword),
            (Kind::Yandex, false, true, State::NeedsPassword),
            (Kind::Yandex, true, false, State::Ready),
            (Kind::Yandex, true, true, State::Refused),
            (Kind::Google, false, false, State::NeedsAccess),
            (Kind::Google, false, true, State::NeedsAccess),
            (Kind::Google, true, false, State::Ready),
            (Kind::Google, true, true, State::Refused),
        ] {
            assert_eq!(
                state_of(kind, has_secret, refused),
                state,
                "{kind:?} {has_secret} {refused}"
            );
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

    fn wall_at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Wall {
        Wall {
            year,
            month,
            day,
            hour,
            minute,
            all_day: false,
            zone: None,
            offset: None,
        }
    }

    // The runners of CI are in UTC, where the reader's own zone tells nothing.
    #[test]
    fn a_wall_without_an_offset_is_read_in_the_zone_given() {
        let msk = FixedOffset::east_opt(3 * 3600).unwrap();
        let as_utc = Utc.with_ymd_and_hms(2026, 12, 9, 12, 30, 0).unwrap().timestamp();
        assert_eq!(instant_in(&wall_at(2026, 12, 9, 12, 30), &msk), Some(as_utc - 3 * 3600));
    }

    // UTC+2 until 2026-03-29T00:00Z and UTC+3 after: the walls from 02:00 to 03:00 of that day
    // do not exist.
    #[derive(Clone)]
    struct Spring;

    impl Spring {
        fn change() -> NaiveDateTime {
            NaiveDate::from_ymd_opt(2026, 3, 29)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
        }

        fn hours(hours: i32) -> FixedOffset {
            FixedOffset::east_opt(hours * 3600).unwrap()
        }
    }

    impl TimeZone for Spring {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Spring
        }

        fn offset_from_local_date(&self, local: &NaiveDate) -> MappedLocalTime<FixedOffset> {
            self.offset_from_local_datetime(&local.and_hms_opt(12, 0, 0).unwrap())
        }

        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
            let gap = Spring::change() + TimeDelta::hours(2);
            if *local < gap {
                MappedLocalTime::Single(Spring::hours(2))
            } else if *local < gap + TimeDelta::hours(1) {
                MappedLocalTime::None
            } else {
                MappedLocalTime::Single(Spring::hours(3))
            }
        }

        fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).unwrap())
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            Spring::hours(if *utc < Spring::change() { 2 } else { 3 })
        }
    }

    #[test]
    fn a_wall_in_the_gap_of_a_clock_set_forward_is_read_an_hour_later() {
        let utc = |day, hour, minute| Utc.with_ymd_and_hms(2026, 3, day, hour, minute, 0).unwrap().timestamp();
        assert_eq!(instant_in(&wall_at(2026, 3, 29, 1, 30), &Spring), Some(utc(28, 23, 30)));
        assert_eq!(instant_in(&wall_at(2026, 3, 29, 2, 30), &Spring), Some(utc(29, 0, 30)));
        assert_eq!(instant_in(&wall_at(2026, 3, 29, 3, 30), &Spring), Some(utc(29, 0, 30)));
    }
}
