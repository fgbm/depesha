//! What an agent with the right to write does to the mail: the work of `Host::change`, and of `Host::undo` for the
//! mail and the settings.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use depesha_core::ErrorKind;
use depesha_core::domain::{FlagChange, FolderRole};
use depesha_core::snooze;
use depesha_core::store::MessageRow;
use depesha_mcp::{Change, Changed, Grant, Target};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::mailboxes::Own;
use super::rules::Rule;
use super::signatures::SignatureList;
use super::{McpEntry, McpOutcome, PAUSED};
use crate::actions::{self, Moved};
use crate::error::{CmdError, CmdResult};
use crate::plugins;
use crate::state::{AppState, lock};
use crate::tr;

const UNDOS_MAX: usize = 50;
pub(super) const CHANGED_MEANWHILE: &str = "The mailbox changed meanwhile. Search again.";
pub(super) const INTERRUPTED: &str = "The change was interrupted.";
pub(super) const REVOKED: &str = "The user revoked your access.";
const NOTHING_TO_TAKE_BACK: &str = "There is nothing to take back under that number.";
const MOVED_AGAIN: &str = "The letters are no longer where the move put them. Nothing was taken back.";
const SNOOZING_OFF: &str = "The user has snoozing switched off.";
const CHANGED_SINCE: &str = "It was changed since; nothing was taken back.";
const NOT_SAVED: &str = "The settings could not be saved. Try again later.";
const UNFIT: &str = "The old values no longer fit the settings; nothing was taken back.";

/// What an agent's action did, kept so the agent or the user can take it back.
pub(super) struct Undo {
    id: u64,
    client_id: String,
    what: Undoable,
}

pub(super) enum Undoable {
    Moved(Vec<Moved>),
    Settings {
        /// Each key with its value before the change and the one the agent set.
        settings: Vec<(String, Value, Value)>,
        /// Each plugin with whether it was on before the change.
        plugins: Vec<(String, bool)>,
    },
    Signatures {
        account_id: String,
        before: SignatureList,
        after: SignatureList,
    },
    Rule {
        email: String,
        before: Rule,
        after: Rule,
    },
    // The command's entry of `keybindings.custom` before the change, `None` for no entry, and all of
    // `keybindings.custom` right after it.
    Keys {
        command: String,
        before: Option<Vec<String>>,
        after: BTreeMap<String, Vec<String>>,
    },
    // Only the own fields the agent changed.
    Mailbox {
        account_id: String,
        before: Own,
        after: Own,
    },
}

// What the windows are told of an agent's change: the event of the data it changed, and `mcp-set` with its note.
pub(super) struct Told {
    pub(super) changed: &'static str,
    pub(super) set: Value,
}

impl Told {
    pub(super) fn tell(self, state: &AppState) {
        state.emit(self.changed, json!({}));
        state.emit_main("mcp-set", self.set);
    }
}

#[derive(Default)]
pub struct Undos {
    last: u64,
    /// By number, the oldest first.
    list: VecDeque<Undo>,
}

impl Undos {
    pub(super) fn push(&mut self, client_id: &str, what: Undoable) -> u64 {
        self.last += 1;
        self.list.push_back(Undo {
            id: self.last,
            client_id: client_id.to_owned(),
            what,
        });
        self.trim();
        self.last
    }

    /// Takes the action out; with `client`, only one of that client's.
    fn take(&mut self, id: u64, client: Option<&str>) -> Option<Undo> {
        let at = self
            .list
            .iter()
            .position(|u| u.id == id && client.is_none_or(|c| c == u.client_id))?;
        self.list.remove(at)
    }

    fn put_back(&mut self, undo: Undo) {
        let at = self.list.iter().position(|u| u.id > undo.id).unwrap_or(self.list.len());
        self.list.insert(at, undo);
        self.trim();
    }

    pub(super) fn has(&self, id: u64) -> bool {
        self.list.iter().any(|u| u.id == id)
    }

    fn trim(&mut self) {
        while self.list.len() > UNDOS_MAX {
            self.list.pop_front();
        }
    }
}

/// The journal entry of the call that made `id` becomes an undone one.
fn mark_undone(journal: &mut VecDeque<McpEntry>, id: u64) {
    for entry in journal.iter_mut().filter(|e| e.undo == Some(id)) {
        entry.outcome = McpOutcome::Undone;
        entry.undo = None;
    }
}

/// The journal entry of the call that made `id` stays done but can no longer be taken back.
fn forget(journal: &mut VecDeque<McpEntry>, id: u64) {
    for entry in journal.iter_mut().filter(|e| e.undo == Some(id)) {
        entry.undo = None;
    }
}

/// Settles an undo in the list of actions and in the journal: an action a later try may take back is kept; any other
/// is dropped, and its journal entry loses the undo.
fn ended(undos: &mut Undos, journal: &mut VecDeque<McpEntry>, undo: Undo, outcome: &Result<(), NotUndone>) {
    let again = match (outcome, &undo.what) {
        (Ok(()), _) => {
            mark_undone(journal, undo.id);
            return;
        }
        (Err(NotUndone::Unsaved(_)), _) => true,
        // `NotFound`: nothing is left where the move put it.
        (Err(NotUndone::Failed(e)), Undoable::Moved(_)) => e.kind != ErrorKind::NotFound,
        (Err(_), _) => false,
    };
    if again {
        undos.put_back(undo);
    } else {
        forget(journal, undo.id);
    }
}

/// The phrase for the agent; the text of the error itself stays out of its reach.
pub(super) fn reason(error: &CmdError) -> String {
    tracing::debug!(kind = error.kind.as_str(), "mcp: a change was refused");
    match error.kind {
        ErrorKind::NotFound | ErrorKind::FolderChanged => CHANGED_MEANWHILE,
        ErrorKind::NoRights => "The server does not allow this in that folder.",
        ErrorKind::Network | ErrorKind::ImapUnavailable | ErrorKind::RateLimited => {
            "The mail server cannot be reached now."
        }
        ErrorKind::Paused | ErrorKind::Auth => PAUSED,
        ErrorKind::Keyring => "Depesha cannot read the system keyring now.",
        _ => "The mail server refused.",
    }
    .to_owned()
}

/// Whether the row in the cache is still the letter the agent was shown.
pub(super) fn unchanged(old: &MessageRow, fresh: Option<&MessageRow>) -> bool {
    fresh.is_some_and(|f| {
        f.id == old.id
            && f.account_id == old.account_id
            && f.folder == old.folder
            && f.uid == old.uid
            && f.message_id == old.message_id
    })
}

pub(super) fn still_there(state: &AppState, rows: &[MessageRow]) -> bool {
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    match state.store.get_many_at(&ids) {
        Ok(fresh) => rows
            .iter()
            .all(|row| unchanged(row, fresh.iter().map(|(r, _)| r).find(|r| r.id == row.id))),
        Err(e) => {
            tracing::debug!(error = %e, "mcp: the letters were not read again");
            false
        }
    }
}

pub(super) fn still_member(state: &AppState, client: &Grant) -> bool {
    lock(&state.config).mcp.clients.iter().any(|c| c.id == client.client_id)
}

/// Whether an agent's work may start in the mailbox; the refusal is worded for the agent.
pub(super) fn may_start(state: &AppState, account: &str) -> Result<(), String> {
    state.may_start_unasked(account).map_err(|e| reason(&e))
}

pub(super) fn may_start_all(state: &AppState, rows: &[MessageRow]) -> Result<(), String> {
    rows.iter().try_for_each(|r| may_start(state, &r.account_id))
}

pub(super) fn app_state(app: &AppHandle) -> Result<Arc<AppState>, String> {
    app.try_state::<Arc<AppState>>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| INTERRUPTED.to_owned())
}

/// Runs to its end even when the call that asked for it is dropped: the work, its undo and its event are one.
pub(super) async fn change(
    app: AppHandle,
    client: Grant,
    rows: Vec<MessageRow>,
    change: Change,
) -> Result<Changed, String> {
    tauri::async_runtime::spawn(async move {
        run(&app, &client, rows, change, Toast::Letters)
            .await
            .map(|(changed, _)| changed)
    })
    .await
    .map_err(|_| INTERRUPTED.to_owned())?
}

struct Done {
    letters: usize,
    moved: Vec<Moved>,
}

/// What the window's toast says of a change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Toast {
    Letters,
    Drafts,
    /// Another toast tells of the change.
    Silent,
}

/// Also answers what was moved.
pub(super) async fn run(
    app: &AppHandle,
    client: &Grant,
    rows: Vec<MessageRow>,
    change: Change,
    toast: Toast,
) -> Result<(Changed, Vec<Moved>), String> {
    let state = app_state(app)?;
    may_start_all(&state, &rows)?;
    if matches!(change, Change::Snooze { .. }) && !plugins::enabled(&lock(&state.config).settings, "snooze") {
        return Err(SNOOZING_OFF.to_owned());
    }
    // A folder is named only for the letters of one mailbox.
    let account = rows.first().map(|r| r.account_id.clone());
    let mut groups: BTreeMap<(String, String), Vec<MessageRow>> = BTreeMap::new();
    for row in rows {
        groups
            .entry((row.account_id.clone(), row.folder.clone()))
            .or_default()
            .push(row);
    }
    let (mut letters, mut moved, mut left, mut any) = (0, Vec::new(), None, false);
    for (key, group) in groups {
        // Looked at anew for each group: the one before may have taken its time at the server.
        let done = if !still_member(&state, client) {
            Err(REVOKED.to_owned())
        } else if let Err(why) = may_start(&state, &key.0) {
            Err(why)
        } else if still_there(&state, &group) {
            do_group(&state, &change, &key, &group).await
        } else {
            Err(CHANGED_MEANWHILE.to_owned())
        };
        match done {
            Ok(d) => {
                any = true;
                letters += d.letters;
                moved.extend(d.moved);
            }
            Err(why) => {
                left.get_or_insert(why);
            }
        }
    }
    if !any {
        return Err(left.unwrap_or_else(|| INTERRUPTED.to_owned()));
    }
    moved.retain(|m| !m.message_ids.is_empty());
    let kept = moved.clone();
    let action = (!moved.is_empty()).then(|| lock(&state.mcp.undos).push(&client.client_id, Undoable::Moved(moved)));
    if letters > 0 && toast != Toast::Silent {
        tell(
            &state,
            client,
            &change,
            account,
            letters,
            action,
            toast == Toast::Drafts,
        );
    }
    let changed = Changed {
        letters,
        action,
        left,
        asked: false,
    };
    Ok((changed, kept))
}

fn tell(
    state: &AppState,
    client: &Grant,
    change: &Change,
    account: Option<String>,
    letters: usize,
    action: Option<u64>,
    drafts: bool,
) {
    if let Some(word) = moved_word(client, change, account, letters, action, drafts) {
        state.emit_main("mcp-moved", word);
    }
}

#[derive(Serialize, Clone, Copy)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MovedTo {
    Archive,
    Inbox,
    Trash,
    Spam,
    Snoozed,
    Folder,
}

#[derive(Serialize, Clone)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MovedFolder {
    account_id: Option<String>,
    /// As the server knows it.
    name: String,
}

/// What `mcp-moved` carries.
#[derive(Serialize, Clone)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpMoved {
    action: Option<u64>,
    client: String,
    letters: usize,
    to: MovedTo,
    folder: Option<MovedFolder>,
    /// Unix seconds.
    until: Option<i64>,
    /// Drafts deleted, not letters moved; `to` is then `trash`.
    drafts: bool,
}

// `None` for marks: they move nothing.
fn moved_word(
    client: &Grant,
    change: &Change,
    account: Option<String>,
    letters: usize,
    action: Option<u64>,
    drafts: bool,
) -> Option<McpMoved> {
    let (to, folder, until) = match change {
        Change::Mark { .. } => return None,
        Change::Move(Target::Archive) => (MovedTo::Archive, None, None),
        Change::Move(Target::Inbox) => (MovedTo::Inbox, None, None),
        Change::Move(Target::Trash) => (MovedTo::Trash, None, None),
        Change::Move(Target::Spam) => (MovedTo::Spam, None, None),
        Change::Move(Target::Folder(name)) => {
            let folder = MovedFolder {
                account_id: account,
                name: name.clone(),
            };
            (MovedTo::Folder, Some(folder), None)
        }
        Change::Snooze { until } => (MovedTo::Snoozed, None, Some(*until)),
    };
    Some(McpMoved {
        action,
        client: client.client_name.clone(),
        letters,
        to,
        folder,
        until,
        drafts,
    })
}

async fn do_group(
    state: &AppState,
    change: &Change,
    (account, folder): &(String, String),
    rows: &[MessageRow],
) -> Result<Done, String> {
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let by = |e: CmdError| reason(&e);
    let moved_rows = |moved: Vec<Moved>| Done {
        letters: if moved.is_empty() { 0 } else { rows.len() },
        moved,
    };
    match change {
        // An empty `own`: nothing is marked read, as unread is a sign to the user.
        Change::Move(Target::Archive) => actions::archive(state, ids, Some(Vec::new()))
            .await
            .map(moved_rows)
            .map_err(by),
        Change::Move(Target::Spam) => actions::mark_spam(state, ids, Some(Vec::new()))
            .await
            .map(moved_rows)
            .map_err(by),
        Change::Move(Target::Inbox) => {
            let to = role_folder(state, account, FolderRole::Inbox, "Inbox")?;
            actions::move_messages(state, ids, to).await.map(moved_rows).map_err(by)
        }
        // Never `delete_messages`: from the Trash it deletes for good.
        Change::Move(Target::Trash) => {
            let to = role_folder(state, account, FolderRole::Trash, "Trash")?;
            actions::move_messages(state, ids, to).await.map(moved_rows).map_err(by)
        }
        Change::Move(Target::Folder(name)) => actions::move_messages(state, ids, name.clone())
            .await
            .map(moved_rows)
            .map_err(by),
        Change::Snooze { until } => {
            if snooze::trackable(rows.to_vec()).is_none() {
                return Err("A letter without a Message-ID cannot be snoozed.".to_owned());
            }
            let moved = actions::snooze(state, ids, *until).await.map_err(by)?;
            // Letters already in the Snoozed folder only got a new time.
            let letters = if moved.is_empty() {
                rows.len()
            } else {
                moved.iter().map(|m| m.message_ids.len()).sum()
            };
            Ok(Done { letters, moved })
        }
        Change::Mark {
            seen,
            flagged,
            add_label,
            remove_label,
        } => {
            // Each step goes by the row numbers; they can name other letters after a step that took its time.
            let mut steps = 0;
            let mut again = || {
                steps += 1;
                if steps > 1 && !still_there(state, rows) {
                    return Err(CHANGED_MEANWHILE.to_owned());
                }
                Ok(())
            };
            if let Some(on) = seen {
                again()?;
                actions::set_flag(state, ids.clone(), FlagChange::Seen(*on))
                    .await
                    .map_err(by)?;
            }
            if let Some(on) = flagged {
                again()?;
                actions::set_flag(state, ids.clone(), FlagChange::Flagged(*on))
                    .await
                    .map_err(by)?;
            }
            for (name, on) in [(add_label, true), (remove_label, false)] {
                if let Some(name) = name {
                    again()?;
                    actions::set_label(state, ids.clone(), name.clone(), on)
                        .await
                        .map_err(by)?;
                }
            }
            if add_label.is_some() || remove_label.is_some() {
                // `set_label` does not tell the window.
                state.emit("mail-changed", json!({ "account_id": account, "folder": folder }));
            }
            Ok(Done {
                letters: rows.len(),
                moved: Vec::new(),
            })
        }
    }
}

fn role_folder(state: &AppState, account: &str, role: FolderRole, name: &str) -> Result<String, String> {
    match state.store.folder_by_role(account, role) {
        Ok(Some(folder)) => Ok(folder),
        Ok(None) => Err(format!("This mailbox has no {name} folder.")),
        Err(e) => {
            tracing::debug!(error = %e, "mcp: a folder was not looked up");
            Err(CHANGED_MEANWHILE.to_owned())
        }
    }
}

/// Why an action was not taken back.
pub(super) enum NotUndone {
    Nothing,
    Interrupted,
    Failed(CmdError),
    /// Nothing the agent set is still as the agent set it.
    Changed,
    /// Writing the config failed; a later try may work.
    Unsaved(CmdError),
    /// The old values do not merge into the settings; a later try fails the same way.
    Unfit(CmdError),
}

impl NotUndone {
    /// Worded for an agent; it never sees the text of an error.
    fn for_agent(&self) -> String {
        match self {
            Self::Nothing => NOTHING_TO_TAKE_BACK.to_owned(),
            Self::Interrupted => INTERRUPTED.to_owned(),
            Self::Failed(e) if e.kind == ErrorKind::NotFound => MOVED_AGAIN.to_owned(),
            Self::Failed(e) => reason(e),
            Self::Changed => CHANGED_SINCE.to_owned(),
            Self::Unsaved(e) => {
                tracing::debug!(kind = e.kind.as_str(), "mcp: the settings were not put back");
                NOT_SAVED.to_owned()
            }
            Self::Unfit(e) => {
                tracing::debug!(kind = e.kind.as_str(), "mcp: the old settings did not merge");
                UNFIT.to_owned()
            }
        }
    }

    /// The error for the user, in the user's language.
    fn for_user(self) -> CmdError {
        match self {
            Self::Nothing => CmdError::new(
                ErrorKind::NotFound,
                tr!("this can no longer be undone", "отменить уже нельзя"),
            ),
            Self::Interrupted => CmdError::new(ErrorKind::Other, tr!("the undo was interrupted", "отмена оборвалась")),
            Self::Failed(e) => e,
            Self::Changed => CmdError::new(
                ErrorKind::NotFound,
                tr!(
                    "it was changed since: there is nothing to undo",
                    "это с тех пор изменили: отменять нечего"
                ),
            ),
            Self::Unsaved(e) | Self::Unfit(e) => e,
        }
    }
}

/// Takes an action back for an agent: `client` is the agent that asks.
pub(super) async fn take_back(app: &AppHandle, id: u64, client: &str) -> Result<(), String> {
    undo_in_task(app, id, Some(client)).await.map_err(|e| e.for_agent())
}

/// Takes an action back for the user.
pub(crate) async fn take_back_by_user(app: &AppHandle, id: u64) -> Result<(), CmdError> {
    undo_in_task(app, id, None).await.map_err(NotUndone::for_user)
}

async fn undo_in_task(app: &AppHandle, id: u64, client: Option<&str>) -> Result<(), NotUndone> {
    let (app, client) = (app.clone(), client.map(str::to_owned));
    tauri::async_runtime::spawn(async move { undo_now(&app, id, client.as_deref()).await })
        .await
        .map_err(|_| NotUndone::Interrupted)?
}

async fn undo_now(app: &AppHandle, id: u64, client: Option<&str>) -> Result<(), NotUndone> {
    let state = app.try_state::<Arc<AppState>>().ok_or(NotUndone::Interrupted)?;
    let state = state.inner().clone();
    let undo = lock(&state.mcp.undos).take(id, client).ok_or(NotUndone::Nothing)?;
    let outcome = match &undo.what {
        Undoable::Moved(moved) => move_back(&state, moved, client.is_some())
            .await
            .map_err(NotUndone::Failed),
        Undoable::Settings { settings, plugins } => {
            super::settings::restore(state.clone(), settings.clone(), plugins.clone()).await
        }
        Undoable::Signatures {
            account_id,
            before,
            after,
        } => {
            let (state, account_id, before, after) = (state.clone(), account_id.clone(), before.clone(), after.clone());
            blocking(move || super::signatures::restore(&state, &account_id, &before, &after)).await
        }
        Undoable::Rule { email, before, after } => {
            let (state, email, before, after) = (state.clone(), email.clone(), before.clone(), after.clone());
            blocking(move || super::rules::restore(&state, &email, &before, &after)).await
        }
        Undoable::Keys { command, before, after } => {
            let (state, command, before, after) = (state.clone(), command.clone(), before.clone(), after.clone());
            blocking(move || super::keys::restore(&state, &command, &before, &after)).await
        }
        Undoable::Mailbox {
            account_id,
            before,
            after,
        } => {
            let (state, account_id, before, after) = (state.clone(), account_id.clone(), before.clone(), after.clone());
            blocking(move || super::mailboxes::restore(&state, &account_id, &before, &after)).await
        }
    };
    ended(
        &mut lock(&state.mcp.undos),
        &mut lock(&state.mcp.journal),
        undo,
        &outcome,
    );
    state.emit_main("mcp-changed", json!({}));
    outcome
}

async fn move_back(state: &AppState, moved: &[Moved], for_agent: bool) -> CmdResult<()> {
    if for_agent {
        moved.iter().try_for_each(|m| state.may_start_unasked(&m.account_id))?;
    }
    actions::undo(state, moved.to_vec()).await
}

// The config and the database are written off the async threads, as `settings::restore` does.
async fn blocking(work: impl FnOnce() -> Result<(), NotUndone> + Send + 'static) -> Result<(), NotUndone> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| NotUndone::Interrupted)?
}

/// A letter of mailbox `a` in «INBOX».
#[cfg(test)]
pub(super) fn sample_row(id: i64, uid: u32, mid: Option<&str>) -> MessageRow {
    let mut row: MessageRow = serde_json::from_value(json!({
        "id": id, "account_id": "a", "folder": "INBOX", "uid": uid, "message_id": mid,
        "in_reply_to": null, "references": [], "subject": "", "from": null, "to": [], "cc": [],
        "reply_to": [], "date": 0, "size": 0,
        "flags": {"seen": false, "flagged": false, "answered": false, "forwarded": false, "draft": false, "deleted": false},
        "has_attachments": false, "thread": "", "bulk": false, "thread_count": 1,
        "snoozed_until": null, "followup_due": null
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    row.id = id;
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(mid: &str) -> Undoable {
        Undoable::Moved(vec![
            serde_json::from_value(json!({
                "account_id": "a", "from": "INBOX", "to": "Archive", "message_ids": [mid]
            }))
            .unwrap(),
        ])
    }

    #[test]
    fn the_window_is_told_of_a_move_in_its_shape() {
        let client = Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: Vec::new(),
            accounts: Vec::new(),
        };
        let told = |change: &Change| {
            moved_word(&client, change, Some("a".into()), 2, Some(7), false)
                .map(|word| serde_json::to_value(word).unwrap())
        };
        let folder = Change::Move(Target::Folder("Work".into()));
        assert_eq!(
            told(&folder),
            Some(json!({
                "action": 7, "client": "Agent", "letters": 2, "to": "folder",
                "folder": { "account_id": "a", "name": "Work" }, "until": null, "drafts": false
            }))
        );
        for (change, to, until) in [
            (Change::Move(Target::Archive), "archive", None),
            (Change::Move(Target::Inbox), "inbox", None),
            (Change::Move(Target::Trash), "trash", None),
            (Change::Move(Target::Spam), "spam", None),
            (Change::Snooze { until: 100 }, "snoozed", Some(100)),
        ] {
            assert_eq!(
                told(&change),
                Some(json!({
                    "action": 7, "client": "Agent", "letters": 2, "to": to,
                    "folder": null, "until": until, "drafts": false
                }))
            );
        }
    }

    #[test]
    fn an_action_is_taken_by_its_own_client_only() {
        let mut undos = Undos::default();
        let first = undos.push("c1", moved("m1"));
        let second = undos.push("c2", moved("m2"));
        assert_eq!((first, second), (1, 2));
        assert!(undos.take(first, Some("c2")).is_none());
        assert!(undos.has(first));
        assert!(undos.take(first, Some("c1")).is_some());
        assert!(undos.take(first, Some("c1")).is_none());
        assert!(undos.take(second, None).is_some());
    }

    #[test]
    fn only_the_last_fifty_actions_are_kept() {
        let mut undos = Undos::default();
        for _ in 0..60 {
            undos.push("c", moved("m"));
        }
        assert!(!undos.has(10) && undos.has(11) && undos.has(60));
        assert_eq!(undos.list.len(), UNDOS_MAX);
    }

    #[test]
    fn an_action_put_back_keeps_its_place_and_the_limit() {
        let mut undos = Undos::default();
        for _ in 0..3 {
            undos.push("c", moved("m"));
        }
        let two = undos.take(2, None).unwrap();
        undos.put_back(two);
        let ids: Vec<u64> = undos.list.iter().map(|u| u.id).collect();
        assert_eq!(ids, [1, 2, 3]);
        let one = undos.take(1, None).unwrap();
        for _ in 0..UNDOS_MAX {
            undos.push("c", moved("m"));
        }
        undos.put_back(one);
        assert!(!undos.has(1));
        assert_eq!(undos.list.len(), UNDOS_MAX);
    }

    fn entry(undo: Option<u64>) -> McpEntry {
        McpEntry {
            id: 0,
            at: 0,
            client: "c".into(),
            tool: "move_letters".into(),
            mailbox: None,
            letters: 1,
            outcome: McpOutcome::Done,
            undo,
            to: None,
            set: None,
        }
    }

    // Whether the action is still kept after `outcome`, and how its journal entry ends.
    fn end(what: Undoable, outcome: Result<(), NotUndone>) -> (bool, (McpOutcome, Option<u64>)) {
        let mut undos = Undos::default();
        let id = undos.push("c", what);
        let mut journal = VecDeque::from([entry(Some(id))]);
        let undo = undos.take(id, None).unwrap();
        ended(&mut undos, &mut journal, undo, &outcome);
        (undos.has(id), (journal[0].outcome, journal[0].undo))
    }

    #[test]
    fn an_undo_that_may_work_later_keeps_its_action_and_any_other_leaves_the_journal_without_it() {
        let settings = || Undoable::Settings {
            settings: vec![],
            plugins: vec![],
        };
        let error = |kind| CmdError::new(kind, "text");
        let (kept, undone, gone) = (
            (true, (McpOutcome::Done, Some(1))),
            (false, (McpOutcome::Undone, None)),
            (false, (McpOutcome::Done, None)),
        );
        assert_eq!(end(settings(), Ok(())), undone);
        assert_eq!(end(settings(), Err(NotUndone::Unsaved(error(ErrorKind::Io)))), kept);
        assert_eq!(end(settings(), Err(NotUndone::Changed)), gone);
        assert_eq!(
            end(settings(), Err(NotUndone::Unfit(error(ErrorKind::BadRequest)))),
            gone
        );
        assert_eq!(end(settings(), Err(NotUndone::Interrupted)), gone);
        assert_eq!(end(moved("m"), Ok(())), undone);
        for kind in [ErrorKind::Paused, ErrorKind::Keyring, ErrorKind::Network] {
            assert_eq!(end(moved("m"), Err(NotUndone::Failed(error(kind)))), kept);
        }
        assert_eq!(
            end(moved("m"), Err(NotUndone::Failed(error(ErrorKind::NotFound)))),
            gone
        );
    }

    #[test]
    fn an_undone_call_shows_as_undone_and_loses_its_number() {
        let mut journal = VecDeque::from([entry(Some(7)), entry(Some(8)), entry(None)]);
        mark_undone(&mut journal, 7);
        assert_eq!((journal[0].outcome, journal[0].undo), (McpOutcome::Undone, None));
        assert_eq!((journal[1].outcome, journal[1].undo), (McpOutcome::Done, Some(8)));
        assert_eq!(journal[2].outcome, McpOutcome::Done);
    }

    #[test]
    fn a_row_is_the_same_letter_only_when_everything_matches() {
        let old = sample_row(1, 5, Some("m"));
        assert!(unchanged(&old, Some(&sample_row(1, 5, Some("m")))));
        assert!(!unchanged(&old, None));
        assert!(!unchanged(&old, Some(&sample_row(2, 5, Some("m")))));
        assert!(!unchanged(&old, Some(&sample_row(1, 6, Some("m")))));
        assert!(!unchanged(&old, Some(&sample_row(1, 5, Some("other")))));
        assert!(!unchanged(&old, Some(&sample_row(1, 5, None))));
        let mut moved_away = sample_row(1, 5, Some("m"));
        moved_away.folder = "Archive".into();
        assert!(!unchanged(&old, Some(&moved_away)));
    }

    #[test]
    fn a_failure_is_told_in_a_phrase_of_ours() {
        let phrase = |kind| reason(&CmdError::new(kind, "secret imap text"));
        assert_eq!(phrase(ErrorKind::NotFound), CHANGED_MEANWHILE);
        assert_eq!(phrase(ErrorKind::FolderChanged), CHANGED_MEANWHILE);
        assert_eq!(
            phrase(ErrorKind::NoRights),
            "The server does not allow this in that folder."
        );
        for kind in [ErrorKind::Network, ErrorKind::ImapUnavailable, ErrorKind::RateLimited] {
            assert_eq!(phrase(kind), "The mail server cannot be reached now.");
        }
        assert_eq!(phrase(ErrorKind::Paused), PAUSED);
        assert_eq!(phrase(ErrorKind::Auth), PAUSED);
        assert_eq!(
            phrase(ErrorKind::Keyring),
            "Depesha cannot read the system keyring now."
        );
        assert_eq!(phrase(ErrorKind::Other), "The mail server refused.");
    }

    #[test]
    fn a_refusal_is_told_to_the_agent_in_a_phrase_and_to_the_user_by_kind() {
        let failed = |kind| NotUndone::Failed(CmdError::new(kind, "text"));
        assert_eq!(NotUndone::Nothing.for_agent(), NOTHING_TO_TAKE_BACK);
        assert_eq!(failed(ErrorKind::Paused).for_agent(), PAUSED);
        assert_eq!(NotUndone::Interrupted.for_agent(), INTERRUPTED);
        assert_eq!(
            NotUndone::Changed.for_agent(),
            "It was changed since; nothing was taken back."
        );
        assert_eq!(failed(ErrorKind::NotFound).for_agent(), MOVED_AGAIN);
        assert_eq!(
            failed(ErrorKind::NoRights).for_agent(),
            "The server does not allow this in that folder."
        );
        assert_eq!(NotUndone::Nothing.for_user().kind, ErrorKind::NotFound);
        assert_eq!(NotUndone::Interrupted.for_user().kind, ErrorKind::Other);
        assert_eq!(NotUndone::Changed.for_user().kind, ErrorKind::NotFound);
        crate::lang::pin(crate::lang::Lang::En);
        assert_eq!(
            NotUndone::Changed.for_user().message,
            "it was changed since: there is nothing to undo"
        );
        crate::lang::pin(crate::lang::Lang::Ru);
        assert_eq!(
            NotUndone::Changed.for_user().message,
            "это с тех пор изменили: отменять нечего"
        );
        let unsaved = NotUndone::Unsaved(CmdError::new(ErrorKind::Io, "disk full"));
        assert_eq!(unsaved.for_agent(), NOT_SAVED);
        let unfit = NotUndone::Unfit(CmdError::new(ErrorKind::BadRequest, "invalid type"));
        assert_eq!(unfit.for_agent(), UNFIT);
        assert_eq!(unfit.for_user().kind, ErrorKind::BadRequest);
        let own = failed(ErrorKind::NoRights).for_user();
        assert_eq!((own.kind, own.message.as_str()), (ErrorKind::NoRights, "text"));
    }
}
