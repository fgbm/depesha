//! Work in the background (#4): what closing the main window does, the way back to it,
//! starting at login and quitting for real. The window hides instead of closing: the
//! mail rules and plugins live in its page and keep running.

use depesha_core::best_effort;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::tr;
use depesha_core::store::OutboxItem;
use serde_json::json;
use tauri::{AppHandle, Manager};
use tokio::sync::Notify;

use crate::config::Settings;
use crate::desktop_notify::Target;
use crate::place::{self, Place};
use crate::state::{AppState, lock};

/// Whether the system shows tray icons. Known only after the icon was tried: a panel
/// may come up after the app at login, so a failure is tried again for a minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tray {
    Checking,
    Present,
    Absent,
}

/// What a click on the window's close button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnClose {
    Hide,
    Quit,
    /// The main window asks; `no_tray`: there is no icon to come back by (#4, frame 3).
    Ask {
        no_tray: bool,
    },
}

pub fn on_close(settings: &Settings, tray: Tray) -> OnClose {
    let no_tray = tray != Tray::Present;
    match settings.close_action.as_str() {
        "quit" => OnClose::Quit,
        "background" if !no_tray || settings.background_without_tray => OnClose::Hide,
        _ => OnClose::Ask { no_tray },
    }
}

/// What a left click on the tray icon does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnTrayClick {
    Show,
    Hide,
}

/// A click took the focus from the window just now: the window was in front.
pub const CLICK_TOOK_FOCUS: Duration = Duration::from_millis(400);

/// As in Telegram: a window in front hides, any other comes forward. `blurred` is how long
/// ago the window lost the focus: on Windows the click on the taskbar takes it first.
pub fn on_tray_click(visible: bool, minimized: bool, focused: bool, blurred: Option<Duration>) -> OnTrayClick {
    let in_front = focused || blurred.is_some_and(|ago| ago < CLICK_TOOK_FOCUS);
    if visible && !minimized && in_front {
        OnTrayClick::Hide
    } else {
        OnTrayClick::Show
    }
}

/// The argument of the login entry (tauri-plugin-autostart).
pub const BACKGROUND_ARG: &str = "--background";

/// Started at login with only the icon: the window stays hidden, unless the user asked
/// to start with the window.
pub fn starts_hidden(args: &[String], settings: &Settings) -> bool {
    args.iter().any(|a| a == BACKGROUND_ARG) && settings.autostart != "window"
}

/// The tray icon is tried again this often, this many times (a minute), then given up.
pub const TRAY_RETRY: Duration = Duration::from_secs(5);
pub const TRAY_TRIES: u32 = 12;

/// Failed attempts to build the tray icon.
#[derive(Debug, Default)]
pub struct TrayProbe {
    failures: u32,
}

impl TrayProbe {
    /// One more attempt failed: when to try again, or `None` when there is no tray.
    pub fn failed(&mut self) -> Option<Duration> {
        self.failures += 1;
        (self.failures < TRAY_TRIES).then_some(TRAY_RETRY)
    }
}

/// Scheduled letters the app would not send if it quit now: due within a day.
pub const QUIT_ASKS_WITHIN: i64 = 24 * 3600;

pub fn due_soon(items: &[OutboxItem], now: i64) -> Vec<&OutboxItem> {
    items
        .iter()
        .filter(|i| !i.failed && i.next_attempt <= now + QUIT_ASKS_WITHIN)
        .collect()
}

/// What the background keeps between events: when the window lost the focus, letters
/// held back because they missed their time, a round of sending under way, and the
/// message windows holding letters nobody saved yet.
#[derive(Default)]
pub struct Background {
    blurred: Mutex<Option<Instant>>,
    missed: Mutex<Vec<i64>>,
    /// Rounds of sending and answers to invitations under way: a quit waits for them to end.
    sending: AtomicUsize,
    /// Notified when a round of sending ends.
    sent_idle: Notify,
    /// Message windows with letters being written that are saved nowhere.
    unsaved: Mutex<HashSet<String>>,
    /// A quit is waiting for those windows to close.
    quit_pending: AtomicBool,
    /// The quit under way ends in a restart.
    restarting: AtomicBool,
    place: Place,
}

impl Background {
    /// A round of sending has begun.
    pub fn outbox_begin(&self) {
        self.sending.fetch_add(1, Ordering::AcqRel);
    }

    /// A round of sending has ended: a quit waiting for the last one goes on.
    pub fn outbox_end(&self) {
        let before = self
            .sending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
        if before == Ok(1) {
            self.sent_idle.notify_waiters();
        }
    }

    /// Waits for every round of sending to end, at most `limit`.
    pub async fn wait_sending(&self, limit: Duration) {
        best_effort(
            "the wait for sending to end",
            tokio::time::timeout(limit, async {
                loop {
                    let notified = self.sent_idle.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self.sending.load(Ordering::Acquire) == 0 {
                        return;
                    }
                    notified.await;
                }
            })
            .await,
        );
    }

    /// The window now holds (or no longer holds) letters being written.
    pub fn set_unsaved(&self, label: &str, unsaved: bool) {
        let mut set = lock(&self.unsaved);
        if unsaved {
            set.insert(label.to_owned());
        } else {
            set.remove(label);
        }
    }

    /// The window is gone: it no longer holds letters being written.
    pub fn forget_unsaved(&self, label: &str) {
        lock(&self.unsaved).remove(label);
    }

    /// The message windows holding letters being written.
    pub fn unsaved_windows(&self) -> Vec<String> {
        lock(&self.unsaved).iter().cloned().collect()
    }

    pub fn quit_pending(&self) -> bool {
        self.quit_pending.load(Ordering::Acquire)
    }

    pub fn set_quit_pending(&self, pending: bool) {
        self.quit_pending.store(pending, Ordering::Release);
    }
}

/// Brings the main window forward: from the tray, a notification, a second launch.
pub fn show_main(app: &AppHandle) {
    let state = app.try_state::<Arc<AppState>>();
    if let Some(w) = app.get_webview_window("main") {
        let at = state.as_ref().and_then(|s| s.background.place.take(&w));
        // Before, for the window not to be seen jumping; after, for a window manager that takes
        // no place from a window not yet on screen.
        place::put(&w, at);
        best_effort("show the window", w.show());
        place::put(&w, at);
        best_effort("unminimize the window", w.unminimize());
        best_effort("focus the window", w.set_focus());
    }
    if let Some(state) = state {
        crate::tray::refresh_soon(&state);
        // What the window could not tell while it was away is told now that it is back.
        report_missed(&state);
        crate::meeting_answers::report(&state);
    }
}

/// The main window is not on screen: a toast in it would not be seen.
pub fn main_hidden(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_none_or(|w| !w.is_visible().unwrap_or(false))
}

/// Hides the main window; the app works on.
pub fn hide_main(app: &AppHandle) {
    let state = app.try_state::<Arc<AppState>>();
    if let Some(w) = app.get_webview_window("main") {
        if let Some(state) = &state {
            state.background.place.keep(&w);
        }
        best_effort("hide the window", w.hide());
    }
    if let Some(state) = state {
        crate::tray::refresh_soon(&state);
    }
}

/// The main window is in front and has the keyboard: the user sees what happens.
pub fn main_in_front(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some_and(|w| {
        w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) && !w.is_minimized().unwrap_or(false)
    })
}

pub fn focused(app: &AppHandle, focused: bool) {
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        *lock(&state.background.blurred) = (!focused).then(Instant::now);
        // Back on screen: letters held back while the window was hidden are told.
        if focused {
            report_missed(&state);
            crate::meeting_answers::report(&state);
        }
    }
}

/// The close button of the main window: hide, quit, or ask the window (#4, frames 1, 3).
pub fn close_requested(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let tray = crate::tray::recheck(app);
    match on_close(&state.settings(), tray) {
        OnClose::Hide => hide_main(app),
        OnClose::Quit => quit(app, false),
        OnClose::Ask { no_tray } => state.emit_main("close-asked", json!({ "no_tray": no_tray })),
    }
}

pub fn tray_click(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else {
        return;
    };
    let blurred = app
        .try_state::<Arc<AppState>>()
        .and_then(|s| *lock(&s.background.blurred))
        .map(|at| at.elapsed());
    let action = on_tray_click(
        w.is_visible().unwrap_or(false),
        w.is_minimized().unwrap_or(false),
        w.is_focused().unwrap_or(false),
        blurred,
    );
    match action {
        OnTrayClick::Show => show_main(app),
        OnTrayClick::Hide => hide_main(app),
    }
}

/// How long a quit waits for the round of sending under way: a letter mid-SMTP is given
/// this long to finish, so it is not sent twice after a restart.
pub const QUIT_WAIT: Duration = Duration::from_secs(5);

/// The real quit, not the close-to-tray: letters due within a day would not leave, so the
/// window asks first (frame 9A), unless `force`. Windows with letters being written are
/// asked too, and the round of sending under way is waited for.
pub fn quit(app: &AppHandle, force: bool) {
    if !force && let Some(state) = app.try_state::<Arc<AppState>>() {
        let items = state.store.outbox().unwrap_or_default();
        let due = due_soon(&items, chrono::Utc::now().timestamp());
        let answers = state.store.unsent_meeting_answers().unwrap_or_default();
        if !due.is_empty() || !answers.is_empty() {
            let letters: Vec<_> = due
                .iter()
                .map(|i| json!({ "subject": i.draft.subject, "at": i.next_attempt }))
                .collect();
            let answers: Vec<_> = answers
                .iter()
                .map(|p| crate::meeting_answers::subject(&state.store, p))
                .collect();
            show_main(app);
            state.emit_main("quit-asked", json!({ "letters": letters, "answers": answers }));
            return;
        }
    }
    quit_windows(app, false);
}

/// Into a downloaded update: the letters being written are kept first, as on a quit.
pub fn restart(app: &AppHandle) {
    quit_windows(app, true);
}

/// Asks the windows with letters being written to save and close before quitting: a letter's
/// window as its own close button does, the main window by an event (it saves its drafts and
/// reports back). With none, the quit goes on at once.
fn quit_windows(app: &AppHandle, restart: bool) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        exit_now(app);
        return;
    };
    state.background.restarting.store(restart, Ordering::Release);
    let labels = state.background.unsaved_windows();
    if labels.is_empty() {
        exit_now(app);
        return;
    }
    state.background.set_quit_pending(true);
    for label in &labels {
        // The main window is not closed: it saves its own drafts and says so, and only
        // then does the quit go on (`window_gone`).
        if label == "main" {
            state.emit_main("save-drafts", json!({}));
            continue;
        }
        if let Some(w) = app.get_webview_window(label) {
            best_effort("show the window", w.show());
            best_effort("focus the window", w.set_focus());
            best_effort("close the window", w.close());
        }
    }
}

/// Waits for the round of sending under way, then quits or restarts.
fn exit_now(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(state) = app.try_state::<Arc<AppState>>() {
            state.background.wait_sending(QUIT_WAIT).await;
            if state.background.restarting.load(Ordering::Acquire) {
                let state = state.inner().clone();
                // Off the main thread a restart blocks its thread for good.
                best_effort(
                    "restart the app",
                    app.run_on_main_thread(move || crate::updater::restart(&state)),
                );
                return;
            }
        }
        app.exit(0);
    });
}

/// A window says whether it holds letters being written, so a quit can ask it.
pub fn unsaved_changed(app: &AppHandle, label: &str, unsaved: bool) {
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        state.background.set_unsaved(label, unsaved);
    }
}

/// A window no longer holds letters being written (it is gone, or the main window saved its
/// drafts): a quit waiting for it goes on once the last one is through.
pub fn window_gone(app: &AppHandle, label: &str) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    state.background.forget_unsaved(label);
    if state.background.quit_pending() && state.background.unsaved_windows().is_empty() {
        state.background.set_quit_pending(false);
        exit_now(app);
    }
}

/// The user keeps a letter being written: the quit stops.
pub fn quit_cancelled(app: &AppHandle) {
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        state.background.set_quit_pending(false);
        // The main window left the quit's list when it saved; it says again if it still holds drafts.
        state.emit_main("quit-cancelled", json!({}));
    }
}

/// The login entry follows the setting: written when start at login is on (again at
/// every start, so a moved AppImage is found), removed when it is turned off.
pub fn sync_autostart(app: &AppHandle, before: Option<&Settings>, now: &Settings) {
    use tauri_plugin_autostart::ManagerExt;
    let on = now.autostart != "off";
    if before.is_some_and(|b| (b.autostart != "off") == on) || (before.is_none() && !on) {
        return;
    }
    let launcher = app.autolaunch();
    let done = if on { launcher.enable() } else { launcher.disable() };
    if let Err(e) = done {
        tracing::warn!("start at login: {e}");
    }
}

/// Letters that missed their time wait for the user; the main window offers to send them.
/// `awake_since` is when the app last (re)started or woke: only a letter overdue from
/// before that was missed — one held back while the app ran goes its usual way.
pub fn hold_missed(state: &AppState, now: i64, awake_since: i64) -> depesha_core::Result<()> {
    let late = depesha_core::outbox::hold_missed(&state.store, now, awake_since, &crate::localize::Phrases)?;
    if late.is_empty() {
        return Ok(());
    }
    {
        let mut missed = lock(&state.background.missed);
        for id in late {
            if !missed.contains(&id) {
                missed.push(id);
            }
        }
    }
    state.emit("outbox-changed", json!({}));
    report_missed(state);
    Ok(())
}

/// Tells the user about the letters waiting in the Outbox: a toast in the window, or a
/// system notification when the window is hidden (a click on it opens the Outbox). The
/// list is emptied only once the word has been given.
fn report_missed(state: &AppState) {
    if lock(&state.background.missed).is_empty() {
        return;
    }
    if main_hidden(&state.app) {
        // Nothing to show a toast in: the system notification carries the word. With
        // notifications off the letters are held back for when the window is on screen.
        if !state.settings().may_notify(false) {
            return;
        }
        let title = tr!("Letters were not sent on time", "Письма не ушли вовремя");
        let body = tr!(
            "Depesha was closed or the computer slept. Open the Outbox to send them now.",
            "Депеша была закрыта или компьютер спал. Откройте «Исходящие», чтобы отправить их сейчас."
        );
        state.notify_target(
            &title,
            &body,
            false,
            Some(Target {
                outbox: true,
                ..Target::default()
            }),
        );
        lock(&state.background.missed).clear();
    } else {
        state.emit_main("outbox-missed", json!({}));
    }
}

/// The letters held back since the window asked last.
pub fn take_missed(state: &AppState) -> Vec<i64> {
    std::mem::take(&mut *lock(&state.background.missed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use depesha_core::domain::Draft;
    use depesha_core::store::FollowupPlan;

    fn settings(close: &str, without_tray: bool) -> Settings {
        Settings {
            close_action: close.into(),
            background_without_tray: without_tray,
            ..Settings::default()
        }
    }

    #[test]
    fn closing_asks_until_the_user_chose() {
        assert_eq!(
            on_close(&Settings::default(), Tray::Present),
            OnClose::Ask { no_tray: false }
        );
        assert_eq!(
            on_close(&settings("ask", false), Tray::Present),
            OnClose::Ask { no_tray: false }
        );
        // Something unknown (a newer version's value) asks too.
        assert_eq!(
            on_close(&settings("minimize", false), Tray::Present),
            OnClose::Ask { no_tray: false }
        );
    }

    #[test]
    fn closing_without_a_tray_asks_the_other_question() {
        assert_eq!(
            on_close(&settings("ask", false), Tray::Absent),
            OnClose::Ask { no_tray: true }
        );
        // Not known yet counts as none: the window must not vanish without a way back.
        assert_eq!(
            on_close(&settings("ask", false), Tray::Checking),
            OnClose::Ask { no_tray: true }
        );
    }

    #[test]
    fn the_background_hides_the_window() {
        assert_eq!(on_close(&settings("background", false), Tray::Present), OnClose::Hide);
        // Chosen where the icon was, it is not an agreement to work with none.
        assert_eq!(
            on_close(&settings("background", false), Tray::Absent),
            OnClose::Ask { no_tray: true }
        );
        assert_eq!(on_close(&settings("background", true), Tray::Absent), OnClose::Hide);
        assert_eq!(on_close(&settings("background", true), Tray::Checking), OnClose::Hide);
    }

    #[test]
    fn quit_quits_with_or_without_a_tray() {
        for tray in [Tray::Present, Tray::Absent, Tray::Checking] {
            assert_eq!(on_close(&settings("quit", false), tray), OnClose::Quit);
        }
    }

    #[test]
    fn a_click_on_the_icon_brings_the_window_or_hides_it() {
        use OnTrayClick::*;
        // Hidden or minimized: forward.
        assert_eq!(on_tray_click(false, false, false, None), Show);
        assert_eq!(on_tray_click(true, true, false, None), Show);
        // Behind other windows: forward.
        assert_eq!(on_tray_click(true, false, false, None), Show);
        assert_eq!(on_tray_click(true, false, false, Some(Duration::from_secs(3))), Show);
        // In front: hidden, also when the click itself took the focus a moment ago.
        assert_eq!(on_tray_click(true, false, true, None), Hide);
        assert_eq!(on_tray_click(true, false, false, Some(Duration::from_millis(80))), Hide);
    }

    #[test]
    fn started_at_login_the_window_waits_unless_asked_for() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let with = |autostart: &str| Settings {
            autostart: autostart.into(),
            ..Settings::default()
        };
        assert!(!starts_hidden(&args(&["depesha"]), &with("background")));
        assert!(starts_hidden(&args(&["depesha", "--background"]), &with("background")));
        assert!(!starts_hidden(&args(&["depesha", "--background"]), &with("window")));
        // A login entry left from before still starts quietly.
        assert!(starts_hidden(&args(&["depesha", "--background"]), &with("off")));
    }

    #[test]
    fn the_tray_is_tried_for_a_minute() {
        let mut probe = TrayProbe::default();
        for _ in 1..TRAY_TRIES {
            assert_eq!(probe.failed(), Some(TRAY_RETRY));
        }
        assert_eq!(probe.failed(), None);
        assert_eq!(TRAY_RETRY * TRAY_TRIES, Duration::from_secs(60));
    }

    fn item(id: i64, next_attempt: i64, attempts: u32, failed: bool) -> OutboxItem {
        OutboxItem {
            id,
            account_id: "a".into(),
            draft: Draft::default(),
            attempts,
            next_attempt,
            last_error: None,
            failed,
            broken: false,
            possibly_sent: false,
            sending_started: 0,
            created: 0,
            followup_secs: 0,
            followup: FollowupPlan::default(),
            by: None,
        }
    }

    #[test]
    fn quitting_asks_about_letters_due_within_a_day() {
        let now = 1_000_000;
        let items = [
            item(1, now + 60, 0, false),
            item(2, now + QUIT_ASKS_WITHIN, 0, false),
            item(3, now + QUIT_ASKS_WITHIN + 1, 0, false),
            // Refused by the server: it waits for the user anyway.
            item(4, now + 60, 1, true),
            // Due already (the undo window): it goes in a moment.
            item(5, now - 5, 0, false),
        ];
        let ids: Vec<i64> = due_soon(&items, now).iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![1, 2, 5]);
    }

    #[test]
    fn unsaved_windows_are_remembered_until_they_are_gone() {
        let bg = Background::default();
        assert!(!bg.quit_pending());
        bg.set_unsaved("message-1", true);
        bg.set_unsaved("message-2", true);
        assert_eq!(bg.unsaved_windows().len(), 2);
        bg.set_unsaved("message-1", false);
        assert_eq!(bg.unsaved_windows(), vec!["message-2".to_owned()]);
        bg.set_quit_pending(true);
        assert!(bg.quit_pending());
        bg.forget_unsaved("message-2");
        assert!(bg.unsaved_windows().is_empty());
        bg.set_quit_pending(false);
        assert!(!bg.quit_pending());
    }

    #[tokio::test]
    async fn a_quit_waits_for_the_round_of_sending() {
        let bg = Arc::new(Background::default());
        // Nothing under way: the wait returns at once.
        bg.wait_sending(Duration::from_secs(30)).await;
        bg.outbox_begin();
        let ending = bg.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            ending.outbox_end();
        });
        let started = Instant::now();
        bg.wait_sending(Duration::from_secs(30)).await;
        assert!(started.elapsed() >= Duration::from_millis(15), "waited for the round");
    }

    #[tokio::test]
    async fn a_quit_waits_for_the_last_of_several_rounds() {
        let bg = Arc::new(Background::default());
        bg.outbox_begin();
        bg.outbox_begin();
        bg.outbox_end();
        // One is still under way: the wait runs to its limit.
        let started = Instant::now();
        bg.wait_sending(Duration::from_millis(30)).await;
        assert!(started.elapsed() >= Duration::from_millis(25));
        bg.outbox_end();
        let started = Instant::now();
        bg.wait_sending(Duration::from_secs(30)).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        // An end with no begin does not wrap the counter around.
        bg.outbox_end();
        bg.wait_sending(Duration::from_secs(30)).await;
    }

    #[tokio::test]
    async fn a_quit_does_not_wait_forever() {
        let bg = Background::default();
        bg.outbox_begin();
        let started = Instant::now();
        bg.wait_sending(Duration::from_millis(30)).await;
        assert!(
            started.elapsed() >= Duration::from_millis(25),
            "gave up after the limit"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
