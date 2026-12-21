use depesha_core::best_effort;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use depesha_core::account::{Account, AuthMethod, Credentials};
use depesha_core::store::Store;
use depesha_core::{mail, mailbox_tag, oauth};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::{Notify, watch};

use crate::config::{self, Config, Settings};
use crate::error::{CmdError, CmdResult};
use crate::secrets;
use crate::tr;
use crate::worker::Worker;

/// How a mailbox stands: connecting, online, in error, or paused (needs the user: a password,
/// a certificate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum AccountState {
    Connecting,
    Online,
    Error,
    Paused,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AccountStatus {
    pub state: AccountState,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional = nullable))]
    pub error: Option<CmdError>,
}

pub struct AppState {
    pub app: AppHandle,
    pub store: Arc<Store>,
    pub config_path: PathBuf,
    pub config: Mutex<Config>,
    pub workers: Mutex<HashMap<String, Worker>>,
    pub statuses: Mutex<HashMap<String, AccountStatus>>,
    pub outbox_notify: Notify,
    /// Wakes the loop that sends answers to invitations when one is queued.
    pub meeting_notify: Notify,
    /// Answers to invitations that did not go and that the reader was not told of.
    pub unsent_answers: Mutex<Vec<crate::meeting_answers::UnsentAnswer>>,
    /// Copies in «Sent» being filed right now (ids in `sent_copies`): one try at a time.
    pub copying: Mutex<HashSet<i64>>,
    /// Wakes the scheduler (snoozed mail, follow-up reminders) early.
    pub scheduler_notify: Notify,
    pub updates: crate::updater::Updates,
    /// OAuth access tokens by account id, with their expiry; never written to disk.
    pub tokens: Mutex<HashMap<String, (String, i64)>>,
    /// One token refresh at a time, so two connections do not race for it.
    pub refreshing: tokio::sync::Mutex<()>,
    /// Finished browser sign-ins waiting for the account to be checked and saved.
    pub grants: Mutex<HashMap<String, oauth::Grant>>,
    /// Ends a browser sign-in in progress.
    pub oauth_cancel: Notify,
    /// Background work the user sees in the tasks window.
    pub tasks: crate::tasks::Tasks,
    /// Files and folders the user chose, the only ones commands read or write.
    pub paths: crate::paths::Paths,
    /// Desktop notifications, with a click back into the app.
    pub notifier: crate::desktop_notify::Notifier,
    /// The tray icon: the unread count, its menu.
    pub tray: crate::tray::TrayCtl,
    /// Work in the background: the closed window, letters that missed their time.
    pub background: crate::background::Background,
    /// The newest `message_open` sequence per window: an open older than the window's
    /// newest is dropped before its body is fetched (#71).
    pub open_seq: OpenSeqs,
    /// A `depesha://` URL the app was started with (a toast click while it was closed),
    /// taken once by the main window when it listens (`deep_link_take`).
    pub pending_deep_link: Mutex<Option<String>>,
    /// The drafts windows have open and the bounds of «Clear» counts (#74).
    pub clearing: depesha_core::clear::Clearing,
    /// Archivals of answered letters under way, which a wait must not take a conversation out from under (#109).
    pub archivals: Arc<depesha_core::waiting::Archivals>,
    /// Folders a server refused to make: not tried again until another is chosen.
    pub refused: depesha_core::waiting::Refused,
    /// The counts the «Clear» dialogs made, kept for the run that follows.
    pub bounds: depesha_core::clear::Bounds<depesha_core::mail::Bound>,
    /// Labels whose strip is running, and the strips that ended in a retry without progress (#136).
    pub label_strip: Arc<depesha_core::label_strip::Stripping>,
    /// «Send now» landed while the letter was already on the wire: its id, until the attempt in
    /// flight settles and `send_account` honours the request instead of its own backoff (#173).
    /// In memory, not the database: lost on a restart, same as the send it was about.
    pub resend_requested: Mutex<HashSet<i64>>,
    /// Consecutive connect timeouts of a letter still in the queue, by its id: any other kind
    /// of failure, or none at all, resets it. Used to tell the user a network is blocking the
    /// port only once it has actually repeated, not on the first try (#173).
    pub connect_timeout_streak: Mutex<HashMap<i64, u32>>,
    /// The app's own DKIM check of trusted senders, with its DNS answers (#167).
    pub signatures: depesha_core::dkim::Verifier,
    /// The agent server and its journal.
    pub mcp: crate::mcp::Service,
    /// The calendar's sessions with the Exchange mailboxes.
    pub calendar: crate::calendar::Service,
    /// Wakes the meeting reminders after a save of the settings.
    pub calendar_remind: Notify,
}

/// The newest `message_open` sequence per window (its label), for cancelling a body load
/// the user has already moved past, and a signal a load waits on to hear of an open at all.
pub struct OpenSeqs {
    newest: Mutex<HashMap<String, u64>>,
    /// Bumped by every open of every window. A load waits for it instead of the network
    /// answer, then rechecks its own gate: another window's open is not its business (#71).
    epoch: watch::Sender<u64>,
}

impl Default for OpenSeqs {
    fn default() -> Self {
        Self {
            newest: Mutex::new(HashMap::new()),
            epoch: watch::Sender::new(0),
        }
    }
}

impl OpenSeqs {
    /// A receiver that changes whenever an open is recorded; the value itself means nothing.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.epoch.subscribe()
    }
}

/// Records `seq` as the newest open of `window`, and wakes the loads waiting on a body.
pub fn note_open(seqs: &OpenSeqs, window: &str, seq: u64) {
    lock(&seqs.newest).insert(window.to_owned(), seq);
    seqs.epoch.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
}

/// Whether an open with `seq` is still the newest for `window`: a newer open has already
/// made it stale, and its body need not be fetched.
pub fn open_is_current(seqs: &OpenSeqs, window: &str, seq: u64) -> bool {
    match lock(&seqs.newest).get(window) {
        Some(newest) => *newest <= seq,
        None => true,
    }
}

/// Locks a mutex, taking the data of a poisoned one: the one place for it, no copies.
pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A number from a test-build environment variable (a delay the e2e tests set); `None` when it is unset or not a number.
#[cfg(feature = "e2e")]
pub(crate) fn e2e_env<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

/// Applies a patch over the settings of `config` and writes them, all under `config`'s lock:
/// two patches never lose each other's keys. Returns the settings as they are after it.
pub fn patch_locked(config: &Mutex<Config>, path: &std::path::Path, patch: serde_json::Value) -> CmdResult<Settings> {
    update_locked(config, path, |settings| {
        let mut value = serde_json::to_value(&*settings)
            .map_err(|e| CmdError::new(depesha_core::ErrorKind::Other, e.to_string()))?;
        config::merge(&mut value, patch);
        *settings = serde_json::from_value(value)
            .map_err(|e| CmdError::new(depesha_core::ErrorKind::BadRequest, e.to_string()))?;
        Ok(())
    })
}

/// Runs `change` on the settings of `config` and writes them, all under `config`'s lock, so a
/// read-modify-write from one window never rolls back what another wrote meanwhile. Returns
/// the settings as they are after the change. The change goes onto a copy that replaces the
/// settings only once the file is written: a change that fails or is not written is not kept.
pub fn update_locked(
    config: &Mutex<Config>,
    path: &std::path::Path,
    change: impl FnOnce(&mut Settings) -> CmdResult<()>,
) -> CmdResult<Settings> {
    let mut config = lock(config);
    let mut changed = config.settings.clone();
    change(&mut changed)?;
    let before = std::mem::replace(&mut config.settings, changed);
    if let Err(e) = config::save(path, &config) {
        config.settings = before;
        return Err(e.into());
    }
    Ok(config.settings.clone())
}

/// Changes one mailbox of `config` under its lock and writes the config. The change goes onto a
/// copy that replaces the mailbox only once the file is written: a write that fails leaves the
/// memory as the disk has it.
pub fn patch_account_locked(
    config: &Mutex<Config>,
    path: &std::path::Path,
    id: &str,
    change: impl FnOnce(&mut Account),
) -> CmdResult<Account> {
    let mut config = lock(config);
    let at = config.accounts.iter().position(|a| a.id == id).ok_or_else(|| {
        CmdError::new(
            depesha_core::ErrorKind::NotFound,
            tr!("account not found", "учётная запись не найдена"),
        )
    })?;
    let mut changed = config.accounts[at].clone();
    change(&mut changed);
    let before = std::mem::replace(&mut config.accounts[at], changed.clone());
    if let Err(e) = config::save(path, &config) {
        config.accounts[at] = before;
        return Err(e.into());
    }
    Ok(changed)
}

// Takes the mailbox out of `config` and out of every agent's access, and writes the config.
fn remove_account_locked(config: &Mutex<Config>, path: &std::path::Path, id: &str) -> CmdResult<()> {
    let mut config = lock(config);
    config.accounts.retain(|a| a.id != id);
    crate::mcp::forget_account(&mut config, id);
    config::save(path, &config)?;
    Ok(())
}

impl AppState {
    /// Takes the filing of copy `id` for one try; false when a try is already under way.
    pub fn copy_claim(&self, id: i64) -> bool {
        lock(&self.copying).insert(id)
    }

    pub fn copy_release(&self, id: i64) {
        lock(&self.copying).remove(&id);
    }

    pub fn settings(&self) -> Settings {
        lock(&self.config).settings.clone()
    }

    /// Applies the interface language to the core's messages and the window title.
    pub fn apply_language(&self) {
        use tauri::Manager;
        let lang = self.settings().lang();
        crate::lang::set(lang);
        if let Some(w) = self.app.get_webview_window("main") {
            best_effort(
                "set the window title",
                w.set_title(crate::lang::pick("Depesha", "Депеша")),
            );
        }
    }

    /// Changes only the keys a patch names, over the settings in memory and on disk, so a
    /// save from one window's memory does not roll back what another writer changed meanwhile.
    /// Returns the settings as they are after the merge.
    pub fn patch_settings(&self, patch: serde_json::Value) -> CmdResult<Settings> {
        patch_locked(&self.config, &self.config_path, patch)
    }

    /// Changes the settings under the config lock: `change` runs on the settings that are
    /// there now and the result is written once, so two writers never lose each other's edit.
    /// Returns the settings as they are after the change.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings) -> CmdResult<()>) -> CmdResult<Settings> {
        update_locked(&self.config, &self.config_path, change)
    }

    /// Shows a desktop notification unless the settings, a test run or the window in front
    /// say otherwise; a click on it brings the window.
    pub fn notify(&self, title: &str, body: &str, bulk: bool) {
        self.notify_target(title, body, bulk, None);
    }

    /// The same, and a click opens `target` in the main window.
    pub fn notify_target(&self, title: &str, body: &str, bulk: bool, target: Option<crate::desktop_notify::Target>) {
        if !self.settings().may_notify(bulk) {
            return;
        }
        self.notifier.notify(&self.app, title, body, target);
    }

    pub fn accounts(&self) -> Vec<Account> {
        lock(&self.config).accounts.clone()
    }

    pub fn account(&self, id: &str) -> CmdResult<Account> {
        lock(&self.config)
            .accounts
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or_else(|| {
                CmdError::new(
                    depesha_core::ErrorKind::NotFound,
                    tr!("account not found", "учётная запись не найдена"),
                )
            })
    }

    pub fn save_account(&self, account: Account) -> CmdResult<()> {
        let mut config = lock(&self.config);
        match config.accounts.iter_mut().find(|a| a.id == account.id) {
            Some(existing) => *existing = account,
            None => config.accounts.push(account),
        }
        config::save(&self.config_path, &config)?;
        Ok(())
    }

    /// Changes one mailbox in place under the config lock and saves it. The mailbox's worker is
    /// not touched: only fields the worker does not hold may be changed this way.
    pub fn patch_account(&self, id: &str, change: impl FnOnce(&mut Account)) -> CmdResult<Account> {
        patch_account_locked(&self.config, &self.config_path, id, change)
    }

    /// Puts the mailboxes in this order; ones missing from `ids` keep their place after them.
    pub fn arrange_accounts(&self, ids: &[String]) -> CmdResult<()> {
        let mut config = lock(&self.config);
        let place = |id: &str| ids.iter().position(|x| x == id).unwrap_or(usize::MAX);
        config.accounts.sort_by_key(|a| place(&a.id));
        config::save(&self.config_path, &config)?;
        Ok(())
    }

    pub fn remove_account(&self, id: &str) -> CmdResult<()> {
        remove_account_locked(&self.config, &self.config_path, id)
    }

    pub async fn credentials(&self, account: &Account) -> Result<Credentials, depesha_core::Error> {
        if let AuthMethod::OAuth { provider } = account.auth {
            return self.oauth_credentials(account, provider).await;
        }
        let password = saved_secret(secrets::get(&account.id).await, || {
            tr!(
                "no saved password: enter it in the account settings",
                "пароль не сохранён, введите его в настройках ящика"
            )
        })?;
        Ok(Credentials::new(account.username.clone(), password))
    }

    // While it has two minutes left.
    fn cached_token(&self, account_id: &str) -> Option<String> {
        let now = chrono::Utc::now().timestamp();
        lock(&self.tokens)
            .get(account_id)
            .filter(|(_, exp)| *exp - 120 > now)
            .map(|(t, _)| t.clone())
    }

    // Why a login of the mailbox would fail now without a word to its server; none when it may
    // go on, as with an access token in hand.
    pub fn no_secret_now(&self, account_id: &str) -> Option<depesha_core::Error> {
        if self.cached_token(account_id).is_some() {
            return None;
        }
        secrets::resting().map(|e| depesha_core::Error::Keyring(e.message))
    }

    // Whether work no person asked for just now may start in the mailbox: an agent's, or the autosave of a draft.
    // `Worker::run` ends the pause of the mailbox, and a wrong password tried again and again locks an AD account.
    pub fn may_start_unasked(&self, account_id: &str) -> CmdResult<()> {
        let works = self.worker(account_id).is_ok_and(|w| !w.is_paused());
        may_start(works, self.no_secret_now(account_id))
    }

    /// A valid access token: the cached one, or a fresh one from the refresh token.
    async fn oauth_credentials(
        &self,
        account: &Account,
        provider: depesha_core::account::OAuthProvider,
    ) -> Result<Credentials, depesha_core::Error> {
        if let Some(token) = self.cached_token(&account.id) {
            return Ok(Credentials::oauth(account.username.clone(), token));
        }
        let _guard = self.refreshing.lock().await;
        if let Some(token) = self.cached_token(&account.id) {
            return Ok(Credentials::oauth(account.username.clone(), token));
        }
        let refresh_token = saved_secret(secrets::get(&account.id).await, || {
            tr!(
                "no saved sign-in: sign in with {} again",
                "вход не сохранён: войдите через {} заново",
                crate::localize::provider_title(provider, crate::lang::current())
            )
        })?;
        let client = self
            .settings()
            .oauth_client(provider)
            .ok_or_else(|| oauth::not_configured(provider))?;
        let tokens = oauth::refresh(provider, &client, &refresh_token).await?;
        // Microsoft rotates refresh tokens; the new one replaces the old.
        if !tokens.refresh_token.is_empty()
            && tokens.refresh_token != refresh_token
            && let Err(e) = secrets::set(&account.id, tokens.refresh_token.clone()).await
        {
            tracing::warn!(
                account = %mailbox_tag(&account.id),
                kind = e.kind.as_str(),
                "rotated refresh token not saved"
            );
        }
        lock(&self.tokens).insert(account.id.clone(), (tokens.access_token.clone(), tokens.expires_at));
        Ok(Credentials::oauth(account.username.clone(), tokens.access_token))
    }

    /// Runs `f` with the account's credentials; an OAuth login the server refused gets
    /// one more try with a fresh token (it may have been revoked before its expiry).
    pub async fn with_credentials<T, F, Fut>(&self, account: &Account, f: F) -> Result<T, depesha_core::Error>
    where
        F: Fn(Credentials) -> Fut,
        Fut: std::future::Future<Output = Result<T, depesha_core::Error>>,
    {
        let creds = self.credentials(account).await?;
        match f(creds).await {
            Err(e) if e.kind() == depesha_core::ErrorKind::Auth && account.auth.oauth_provider().is_some() => {
                lock(&self.tokens).remove(&account.id);
                let creds = self.credentials(account).await?;
                f(creds).await
            }
            other => other,
        }
    }

    pub async fn connect(&self, account: &Account) -> Result<mail::Conn, depesha_core::Error> {
        self.with_credentials(account, |creds| async move { mail::connect(account, &creds).await })
            .await
    }

    pub fn forget_token(&self, account_id: &str) {
        lock(&self.tokens).remove(account_id);
    }

    pub fn worker(&self, id: &str) -> CmdResult<Worker> {
        lock(&self.workers).get(id).cloned().ok_or_else(|| {
            CmdError::new(
                depesha_core::ErrorKind::NotFound,
                tr!("the account is not running", "учётная запись не запущена"),
            )
        })
    }

    pub fn set_worker(&self, id: &str, worker: Option<Worker>) {
        let mut workers = lock(&self.workers);
        if let Some(old) = workers.remove(id) {
            old.stop();
        }
        if let Some(w) = worker {
            workers.insert(id.to_owned(), w);
        }
    }

    // A mailbox whose login changed, by the user or by an agent: the calendar drops the session it
    // signed in with, and the mail worker starts anew.
    pub fn restart_mailbox(self: &Arc<Self>, account: &Account) {
        crate::calendar::tell_refused(self, self.calendar.forget(&account.id));
        self.set_worker(&account.id, Some(crate::worker::spawn(self.clone(), account.clone())));
    }

    pub fn set_status(&self, id: &str, status: AccountStatus) {
        lock(&self.statuses).insert(id.to_owned(), status.clone());
        // A mailbox that needs the user is named in the tray menu.
        crate::tray::refresh_soon(self);
        best_effort(
            "tell the window",
            self.app.emit(
                "account-status",
                serde_json::json!({ "account_id": id, "status": status }),
            ),
        );
    }

    pub fn status(&self, id: &str) -> Option<AccountStatus> {
        lock(&self.statuses).get(id).cloned()
    }

    pub fn emit(&self, event: &str, payload: serde_json::Value) {
        // The unread count on the tray icon follows the mail and the settings.
        if matches!(
            event,
            "mail-changed" | "counters-changed" | "folders-changed" | "settings-changed"
        ) {
            crate::tray::refresh_soon(self);
        }
        // A folder sync that brought mail is a reason to re-read the waits for answers
        // at once, instead of on the scheduler's slow fallback timer.
        if event == "mail-changed" {
            self.scheduler_notify.notify_one();
        }
        best_effort("tell the window", self.app.emit(event, payload));
    }

    /// An event only the main window handles (a letter's window never answers it).
    pub fn emit_main(&self, event: &str, payload: impl serde::Serialize + Clone) {
        best_effort("tell the window", self.app.emit_to("main", event, payload));
    }

    /// Keeps the `depesha://` URL the app was started with, for the main window to take.
    pub fn set_pending_deep_link(&self, url: String) {
        *lock(&self.pending_deep_link) = Some(url);
    }

    /// Takes that URL, if any; the second call answers none.
    pub fn take_pending_deep_link(&self) -> Option<String> {
        lock(&self.pending_deep_link).take()
    }
}

fn may_start(works: bool, no_secret: Option<depesha_core::Error>) -> CmdResult<()> {
    if !works {
        return Err(depesha_core::Error::Paused.into());
    }
    no_secret.map_or(Ok(()), |e| Err(e.into()))
}

/// Only a secret that is not there asks for a login: a failing keyring may answer on the next try.
fn saved_secret(
    found: CmdResult<Option<String>>,
    missing: impl FnOnce() -> String,
) -> Result<String, depesha_core::Error> {
    match found {
        Ok(Some(secret)) => Ok(secret),
        Ok(None) => Err(depesha_core::Error::Auth(missing())),
        Err(e) => Err(depesha_core::Error::Keyring(e.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use depesha_core::removed;

    #[test]
    fn a_keyring_that_fails_is_not_a_refused_login() {
        use depesha_core::ErrorKind;
        let failed = CmdError::new(ErrorKind::Keyring, "the keyring is locked");
        let e = saved_secret(Err(failed), String::new).unwrap_err();
        assert_eq!((e.kind(), e.is_transient()), (ErrorKind::Keyring, true));
        assert_eq!(e.to_string(), "the keyring is locked");
        let e = saved_secret(Ok(None), || "no password".into()).unwrap_err();
        assert_eq!((e.kind(), e.is_transient()), (ErrorKind::Auth, false));
        assert_eq!(saved_secret(Ok(Some("secret".into())), String::new).unwrap(), "secret");
    }

    // The autosave of a draft and the work of an agent.
    #[test]
    fn unasked_work_waits_for_a_paused_mailbox_and_a_resting_keyring() {
        use depesha_core::ErrorKind;
        let resting = || Some(depesha_core::Error::Keyring("locked".into()));
        let kind = |works, no_secret| may_start(works, no_secret).map_err(|e| e.kind);
        assert_eq!(kind(true, None), Ok(()));
        assert_eq!(kind(false, None), Err(ErrorKind::Paused));
        assert_eq!(kind(true, resting()), Err(ErrorKind::Keyring));
        assert_eq!(kind(false, resting()), Err(ErrorKind::Paused));
    }

    #[test]
    fn a_newer_open_makes_an_older_one_stale() {
        let seqs = OpenSeqs::default();
        note_open(&seqs, "main", 3);
        assert!(open_is_current(&seqs, "main", 3));
        // The window moved to the next letter: the older open is stale now.
        note_open(&seqs, "main", 4);
        assert!(!open_is_current(&seqs, "main", 3));
        assert!(open_is_current(&seqs, "main", 4));
        // Another window's opens are its own.
        assert!(open_is_current(&seqs, "message-7", 1));
    }

    /// A body load waits on the signal, not on its own window: every open wakes it, and its
    /// gate is what decides then (the worker rechecks it).
    #[test]
    fn any_open_wakes_a_waiting_load() {
        let seqs = OpenSeqs::default();
        note_open(&seqs, "main", 1);
        let waiting = seqs.subscribe();
        assert!(
            !waiting.has_changed().unwrap_or(true),
            "a fresh waiter has nothing to hear"
        );
        note_open(&seqs, "message-7", 1);
        assert!(
            waiting.has_changed().unwrap_or(false),
            "an open of another window is not heard"
        );
    }

    /// The settings a command patches are merged and written under one lock: two windows
    /// patching at once never roll back each other's key.
    #[test]
    fn two_patches_do_not_lose_each_others_keys() {
        use std::sync::Arc;
        let dir = std::env::temp_dir().join(format!("depesha-patch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        let config = Arc::new(Mutex::new(Config::default()));
        let threads: Vec<_> = (0..8u32)
            .map(|i| {
                let config = Arc::clone(&config);
                let path = path.clone();
                std::thread::spawn(move || {
                    // Half set one field, half another: a read-modify-write without the lock
                    // would roll the other half's key back to its default.
                    let patch = if i % 2 == 0 {
                        serde_json::json!({ "undo_send_secs": i + 1 })
                    } else {
                        serde_json::json!({ "dnd_until": i + 1 })
                    };
                    patch_locked(&config, &path, patch).unwrap();
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let settings = lock(&config).settings.clone();
        assert_ne!(settings.undo_send_secs, 0, "an even thread's key was lost");
        assert_ne!(settings.dnd_until, 0, "an odd thread's key was lost");
        // The file on disk agrees with memory.
        let saved = config::load(&path).unwrap().config;
        assert_eq!(saved.settings.undo_send_secs, settings.undo_send_secs);
        assert_eq!(saved.settings.dnd_until, settings.dnd_until);
        removed("remove the test folder", std::fs::remove_dir_all(&dir));
    }

    /// A write that fails (the folder cannot be made) is not a change: the mailbox in memory stays
    /// as the disk has it, so the next patch does not carry the lost one along (#120).
    #[test]
    fn a_patch_that_cannot_be_written_leaves_the_mailbox_as_it_was() {
        let dir = std::env::temp_dir().join(format!("depesha-patch-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The config's folder is a file, so `config::save` fails.
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let path = blocker.join("accounts.json");
        let mailbox: Account = serde_json::from_str(
            r##"{"id":"a","display_name":"Jane","email":"j@x.test","username":"j","imap":{"host":"i","port":993,"security":"tls"},"smtp":{"host":"s","port":465,"security":"tls"},"save_sent_copy":true}"##,
        )
        .unwrap();
        let config = Mutex::new(Config {
            accounts: vec![mailbox],
            ..Config::default()
        });
        let res = patch_account_locked(&config, &path, "a", |a| a.label = "Lost".into());
        assert!(res.is_err());
        assert_eq!(
            lock(&config).accounts[0].label,
            "",
            "a write that failed stayed in memory"
        );
        removed("remove the test folder", std::fs::remove_dir_all(&dir));
    }

    // A change kept in memory would be saved without a word by the next write of anyone.
    #[test]
    fn a_change_of_the_settings_that_is_not_written_is_not_kept() {
        let dir = std::env::temp_dir().join(format!("depesha-settings-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let config = Mutex::new(Config::default());
        let res = update_locked(&config, &blocker.join("accounts.json"), |settings| {
            settings.theme = "dark".into();
            Ok(())
        });
        assert!(res.is_err());
        assert_eq!(
            lock(&config).settings,
            Settings::default(),
            "a write that failed stayed"
        );
        let res = update_locked(&config, &dir.join("accounts.json"), |settings| {
            settings.theme = "dark".into();
            Err(CmdError::new(depesha_core::ErrorKind::BadRequest, "refused"))
        });
        assert!(res.is_err());
        assert_eq!(lock(&config).settings, Settings::default(), "a refused change stayed");
        assert!(!dir.join("accounts.json").exists(), "a refused change was written");
        removed("remove the test folder", std::fs::remove_dir_all(&dir));
    }

    /// Removing a mailbox clears it as the default under the same lock a patch uses, so the
    /// clear does not write back a stale copy and lose a key another window just set.
    #[test]
    fn clearing_the_default_account_does_not_roll_back_a_patch() {
        let dir = std::env::temp_dir().join(format!("depesha-default-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        let config = Mutex::new(Config::default());
        update_locked(&config, &path, |settings| {
            settings.default_account_id = Some("gone".into());
            settings.undo_send_secs = 9;
            Ok(())
        })
        .unwrap();
        patch_locked(&config, &path, serde_json::json!({ "dnd_until": 42 })).unwrap();
        let mut cleared = false;
        update_locked(&config, &path, |settings| {
            if settings.default_account_id.as_deref() == Some("gone") {
                settings.default_account_id = None;
                cleared = true;
            }
            Ok(())
        })
        .unwrap();
        assert!(cleared);
        let settings = lock(&config).settings.clone();
        assert_eq!(settings.default_account_id, None);
        assert_eq!(
            settings.undo_send_secs, 9,
            "the clear rolled back a key it did not name"
        );
        assert_eq!(settings.dnd_until, 42, "a patch written before the clear was lost");
        removed("remove the test folder", std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_removed_mailbox_leaves_the_access_of_every_agent() {
        let dir = std::env::temp_dir().join(format!("depesha-remove-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        let mailbox = |id: &str| -> Account {
            serde_json::from_value(serde_json::json!({
                "id": id, "display_name": "Jane", "email": format!("{id}@x.test"), "username": id,
                "imap": { "host": "i", "port": 993, "security": "tls" },
                "smtp": { "host": "s", "port": 465, "security": "tls" }
            }))
            .unwrap()
        };
        let agent = |id: &str, accounts: &[&str]| -> depesha_mcp::Client {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": id, "rights": ["read", "mailboxes"], "accounts": accounts,
                "token_hash": "h", "created_at": 0
            }))
            .unwrap()
        };
        let mut config = Config {
            accounts: vec![mailbox("a"), mailbox("b")],
            ..Config::default()
        };
        config.mcp.clients = vec![agent("c1", &["a", "b"]), agent("c2", &["a"]), agent("c3", &["b"])];
        let config = Mutex::new(config);
        remove_account_locked(&config, &path, "a").unwrap();
        let access =
            |config: &Config| -> Vec<Vec<String>> { config.mcp.clients.iter().map(|c| c.accounts.clone()).collect() };
        let left = [vec!["b".to_owned()], vec![], vec!["b".to_owned()]];
        assert_eq!(access(&lock(&config)), left);
        let saved = config::load(&path).unwrap().config;
        assert_eq!(access(&saved), left);
        assert_eq!(saved.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["b"]);
        removed("remove the test folder", std::fs::remove_dir_all(&dir));
    }
}
