//! Sends the answers to meeting invitations once their undo delay is over. The queue lives in
//! the cache, so an answer waits through a restart.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use depesha_core::calendar::Answer;
use depesha_core::domain::FolderRole;
use depesha_core::store::{PendingAnswer, Store};
use depesha_core::{Error, mailbox_tag};
use serde::Serialize;
use serde_json::json;

use crate::background::main_in_front;
use crate::commands::{Moved, move_group, role_folder};
use crate::error::CmdError;
use crate::lang::pick;
use crate::state::{AppState, lock};
use crate::tr;
use crate::worker::Work;

/// How long the loop sleeps with nothing queued; a new answer wakes it.
const IDLE: Duration = Duration::from_secs(3600);
/// How long the loop sleeps after a cache error, so a broken cache does not spin it.
const AFTER_ERROR: Duration = Duration::from_secs(5);

/// An answer that did not go, kept until the reader is told.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct UnsentAnswer {
    account_id: String,
    message_id: String,
    subject: String,
    answer: Answer,
    /// Empty when a quit cut the answer short.
    error: String,
    /// The organizer may have got it all the same.
    unsure: bool,
    /// Another try makes sense.
    retry: bool,
}

pub async fn run(state: Arc<AppState>) {
    match state.store.take_interrupted_meeting_answers() {
        Ok(cut) => {
            for p in &cut {
                tell(&state, unsent(&state.store, p, String::new(), true, true));
            }
        }
        Err(e) => tracing::warn!("meeting answers: {e}"),
    }
    loop {
        let sleep = match state.store.waiting_meeting_answers() {
            Ok(waiting) => {
                let (due, mut sleep) = plan(waiting, chrono::Utc::now().timestamp());
                for answer in due {
                    if let Err(e) = claim_and_send(&state, answer) {
                        tracing::warn!("meeting answers: {e}");
                        sleep = sleep.min(AFTER_ERROR);
                    }
                }
                sleep
            }
            Err(e) => {
                tracing::warn!("meeting answers: {e}");
                AFTER_ERROR
            }
        };
        tokio::select! {
            _ = state.meeting_notify.notified() => {}
            _ = tokio::time::sleep(sleep) => {}
        }
    }
}

/// The answers whose time has come, and how long to sleep until the next one.
fn plan(waiting: Vec<PendingAnswer>, now: i64) -> (Vec<PendingAnswer>, Duration) {
    let (due, later): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|p| p.due <= now);
    let sleep = later.iter().map(|p| p.due).min().map_or(IDLE, |at| {
        Duration::from_secs(u64::try_from(at - now).unwrap_or(0)).min(IDLE)
    });
    (due, sleep)
}

/// Each answer goes on its own task: a slow mailbox does not hold the others.
fn claim_and_send(state: &Arc<AppState>, answer: PendingAnswer) -> depesha_core::Result<()> {
    if !state
        .store
        .claim_meeting_answer(&answer.account_id, &answer.message_id)?
    {
        return Ok(());
    }
    let state = state.clone();
    // Until the outcome is in the cache, a quit waits: an answer it left marked as being sent
    // is dropped at the next start.
    state.background.outbox_begin();
    tauri::async_runtime::spawn(async move {
        match send(&state, &answer).await {
            Ok(()) => sent(&state, &answer).await,
            Err(e) => failed(&state, &answer, e).await,
        }
        state.background.outbox_end();
    });
    Ok(())
}

struct NotSent {
    error: CmdError,
    unsure: bool,
    retry: bool,
}

impl From<CmdError> for NotSent {
    fn from(error: CmdError) -> Self {
        Self {
            error,
            unsure: false,
            retry: true,
        }
    }
}

impl From<Error> for NotSent {
    fn from(e: Error) -> Self {
        Self {
            // A worker stopped in the middle (the mailbox's settings were saved) says only `Closed`,
            // and work cut short by its time limit only `Timeout("operation")`.
            unsure: matches!(e, Error::Unconfirmed(_) | Error::Closed | Error::Timeout("operation")),
            retry: !matches!(e, Error::MeetingNotAnswerable),
            error: e.into(),
        }
    }
}

async fn send(state: &AppState, p: &PendingAnswer) -> Result<(), NotSent> {
    let worker = state.worker(&p.account_id)?;
    let work = Work::AnswerMeeting {
        message_id: p.message_id.clone(),
        answer: p.answer,
    };
    worker.run(work).await?;
    Ok(())
}

/// The worker has put the answer on record.
async fn sent(state: &AppState, p: &PendingAnswer) {
    state.emit("meeting-answered", answered(state, &p.account_id, &p.message_id));
    // Not part of the answer: a slow or failed move or sync must not look like an answer that did not go.
    let Ok(Some((id, folder))) = find_invitation(&state.store, &p.account_id, &p.message_id) else {
        return;
    };
    if put_away(state, p, id, &folder).await {
        return;
    }
    if let Ok(worker) = state.worker(&p.account_id) {
        worker.kick(Work::SyncFolder(folder));
    }
}

/// The cached invitation and its folder: of several copies, the one in the inbox.
pub fn find_invitation(
    store: &Store,
    account_id: &str,
    message_id: &str,
) -> depesha_core::Result<Option<(i64, String)>> {
    let inbox = store.folder_by_role(account_id, FolderRole::Inbox)?;
    store.find_by_message_id_any(account_id, message_id, inbox.as_deref())
}

/// Moves the answered invitation out of the inbox as the setting says; false when it stays.
async fn put_away(state: &AppState, p: &PendingAnswer, id: i64, folder: &str) -> bool {
    let setting = state.settings().meeting_letter;
    let in_inbox = matches!(
        state.store.folder_by_role(&p.account_id, FolderRole::Inbox),
        Ok(Some(ref inbox)) if inbox == folder
    );
    let Some(role) = put_away_role(&setting, in_inbox) else {
        return false;
    };
    match move_away(state, id, role).await {
        Ok(Some(moved)) => {
            state.emit("counters-changed", json!({}));
            let to = if role == FolderRole::Trash { "trash" } else { "archive" };
            state.emit("meeting-put-away", json!({ "to": to, "moved": moved }));
            true
        }
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(
                account = %mailbox_tag(&p.account_id),
                kind = e.kind.as_str(),
                tag = e.tag,
                "meeting answers: the invitation was not put away"
            );
            false
        }
    }
}

/// Where the answered invitation goes: nothing unless the setting names a folder and the letter
/// is in the inbox.
fn put_away_role(setting: &str, in_inbox: bool) -> Option<FolderRole> {
    match setting {
        "archive" if in_inbox => Some(FolderRole::Archive),
        "trash" if in_inbox => Some(FolderRole::Trash),
        _ => None,
    }
}

async fn move_away(state: &AppState, id: i64, role: FolderRole) -> Result<Option<Moved>, CmdError> {
    let Some((row, validity)) = state.store.get_at(id)? else {
        return Ok(None);
    };
    let account_id = row.account_id.clone();
    let to = match role {
        FolderRole::Trash => state.store.folder_by_role(&account_id, role)?,
        _ => Some(role_folder(state, &account_id, role, pick("Archive", "Архив")).await?),
    };
    let Some(to) = to.filter(|to| *to != row.folder) else {
        return Ok(None);
    };
    let key = (account_id, row.folder.clone(), validity);
    let acted = HashSet::from([row.id]);
    move_group(state, &key, &[row], &to, Some(&acted)).await.map(Some)
}

async fn failed(state: &AppState, p: &PendingAnswer, NotSent { error, unsure, retry }: NotSent) {
    match state.store.meeting_answer_failed(&p.account_id, &p.message_id, p.due) {
        Ok(true) => {}
        // The work was cut short after the answer had left.
        Ok(false) => return sent(state, p).await,
        Err(e) => tracing::warn!("meeting answers: {e}"),
    }
    tracing::warn!(
        account = %mailbox_tag(&p.account_id),
        kind = error.kind.as_str(),
        tag = error.tag,
        "meeting answers: an answer did not go"
    );
    state.emit("meeting-answered", answered(state, &p.account_id, &p.message_id));
    tell(state, unsent(&state.store, p, error.message, unsure, retry));
}

fn unsent(store: &Store, p: &PendingAnswer, error: String, unsure: bool, retry: bool) -> UnsentAnswer {
    UnsentAnswer {
        account_id: p.account_id.clone(),
        message_id: p.message_id.clone(),
        subject: subject(store, p),
        answer: p.answer,
        error,
        unsure,
        retry,
    }
}

/// The subject of the invitation; empty when the letter has none or is gone.
pub fn subject(store: &Store, p: &PendingAnswer) -> String {
    let letter = store.find_by_message_id_any(&p.account_id, &p.message_id, None);
    letter
        .and_then(|found| found.map_or(Ok(None), |(id, _)| store.get(id)))
        .ok()
        .flatten()
        .map_or_else(String::new, |row| row.subject)
}

/// A toast in a window nobody looks at is gone unseen: the system notification carries the word
/// meanwhile, and the toast waits for the window.
fn tell(state: &AppState, answer: UnsentAnswer) {
    if !main_in_front(&state.app) {
        let title = if answer.unsure {
            tr!("An answer may not have been sent", "Ответ на приглашение мог не уйти")
        } else {
            tr!("An answer was not sent", "Ответ на приглашение не отправлен")
        };
        state.notify(&title, &answer.subject, false);
    }
    lock(&state.unsent_answers).push(answer);
    report(state);
}

/// Asks the main window to tell of the answers that did not go, once it is in front.
pub fn report(state: &AppState) {
    if main_in_front(&state.app) && !lock(&state.unsent_answers).is_empty() {
        state.emit_main("meeting-answers-unsent", json!({}));
    }
}

/// The answers not told yet; none while the main window is not in front.
pub fn take_unsent(state: &AppState) -> Vec<UnsentAnswer> {
    if !main_in_front(&state.app) {
        return Vec::new();
    }
    std::mem::take(&mut *lock(&state.unsent_answers))
}

/// The payload of `meeting-answered`: the answer that stands for the letter now.
pub fn answered(state: &AppState, account_id: &str, message_id: &str) -> serde_json::Value {
    let answer: Option<Answer> = state.store.meeting_answer(account_id, message_id).unwrap_or(None);
    json!({ "account_id": account_id, "message_id": message_id, "answer": answer })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(id: &str, due: i64) -> PendingAnswer {
        PendingAnswer {
            account_id: "a".into(),
            message_id: id.into(),
            answer: Answer::Accepted,
            due,
        }
    }

    #[test]
    fn what_is_due_goes_and_the_loop_sleeps_until_the_next() {
        let (due, sleep) = plan(
            vec![
                pending("a", 90),
                pending("b", 100),
                pending("c", 107),
                pending("d", 150),
            ],
            100,
        );
        let ids: Vec<_> = due.iter().map(|p| p.message_id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(sleep, Duration::from_secs(7));
    }

    #[test]
    fn with_nothing_queued_the_loop_sleeps_long() {
        let (due, sleep) = plan(Vec::new(), 100);
        assert!(due.is_empty());
        assert_eq!(sleep, IDLE);
        let (_, far) = plan(vec![pending("a", 100 + 7 * 24 * 3600)], 100);
        assert_eq!(far, IDLE);
    }

    #[test]
    fn what_may_have_gone_is_told_from_what_did_not() {
        let unconfirmed = NotSent::from(Error::Unconfirmed(Box::new(Error::Closed)));
        assert!(unconfirmed.unsure && unconfirmed.retry);
        assert!(NotSent::from(Error::Closed).unsure);
        assert!(NotSent::from(Error::Timeout("operation")).unsure);
        let refused = NotSent::from(Error::MeetingNotAnswerable);
        assert!(!refused.unsure && !refused.retry, "another try ends the same");
        let gone = NotSent::from(Error::NotFound);
        assert!(!gone.unsure && gone.retry);
    }

    #[test]
    fn only_an_invitation_in_the_inbox_is_put_away() {
        assert_eq!(put_away_role("archive", true), Some(FolderRole::Archive));
        assert_eq!(put_away_role("trash", true), Some(FolderRole::Trash));
        assert_eq!(put_away_role("archive", false), None);
        assert_eq!(put_away_role("trash", false), None);
        assert_eq!(put_away_role("stay", true), None);
        assert_eq!(put_away_role("hologram", true), None);
    }

    #[test]
    fn nothing_waiting_after_the_due_ones_sleeps_long() {
        let (due, sleep) = plan(vec![pending("a", 5)], 100);
        assert_eq!(due.len(), 1);
        assert_eq!(sleep, IDLE);
    }
}
