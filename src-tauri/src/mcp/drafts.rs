//! The drafts an agent asks for: the main window writes them, as it writes any letter of the user.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use depesha_core::store::MessageRow;
use depesha_mcp::{Grant, NewLetter};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;

use super::PAUSED;
use super::changes::{CHANGED_MEANWHILE, INTERRUPTED, app_state, running, still_there};
use crate::state::{AppState, lock};

const WRITTEN_MAX: usize = 100;
const ANSWER_WAIT: Duration = Duration::from_secs(60);
const NOT_YOURS: &str = "You may only replace a draft you wrote. Write a new one without replaces.";
const OPEN: &str = "The user has this draft open. Ask the user, or write a new one without replaces.";
const SILENT: &str =
    "Depesha's window did not answer. The draft may still appear in Drafts: look before writing it again.";
const NOT_SAVED: &str = "The draft could not be saved.";

/// A draft in the user's Drafts, as the window names it.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DraftCopy {
    pub id: i64,
    pub message_id: String,
}

/// What the window says of a draft it was asked for.
pub(super) struct Reply {
    saved: bool,
    copy: Option<DraftCopy>,
}

struct Wrote {
    client_id: String,
    account_id: String,
    message_id: String,
}

/// The drafts agents wrote, the oldest first: an agent may replace only its own.
#[derive(Default)]
pub struct Written(VecDeque<Wrote>);

impl Written {
    fn push(&mut self, client_id: &str, account_id: &str, message_id: &str) {
        self.0.push_back(Wrote {
            client_id: client_id.to_owned(),
            account_id: account_id.to_owned(),
            message_id: message_id.to_owned(),
        });
        while self.0.len() > WRITTEN_MAX {
            self.0.pop_front();
        }
    }

    /// Takes the entry out, so that a second call at the same time does not find it.
    fn take(&mut self, client_id: &str, account_id: &str, message_id: &str) -> Option<Wrote> {
        let at = self
            .0
            .iter()
            .position(|w| w.client_id == client_id && w.account_id == account_id && w.message_id == message_id)?;
        self.0.remove(at)
    }

    fn put_back(&mut self, wrote: Wrote) {
        self.0.push_back(wrote);
        while self.0.len() > WRITTEN_MAX {
            self.0.pop_front();
        }
    }
}

/// A request to the window, kept after the call stopped waiting: a late answer still counts.
pub(super) struct Pending {
    client_id: String,
    account_id: String,
    waiting: oneshot::Sender<Reply>,
}

/// By number; the last `WRITTEN_MAX` are kept.
pub type Asks = Mutex<BTreeMap<u64, Pending>>;

/// Records a saved draft as the agent's, then hands the answer to the call that waits for it, if any. An unknown number is ignored.
pub(super) fn answered(asks: &Asks, written: &Mutex<Written>, ask: u64, saved: bool, copy: Option<DraftCopy>) {
    let Some(pending) = lock(asks).remove(&ask) else {
        return;
    };
    if saved && let Some(copy) = &copy {
        lock(written).push(&pending.client_id, &pending.account_id, &copy.message_id);
    }
    depesha_core::unheard(pending.waiting.send(Reply { saved, copy }));
}

/// Runs to its end even when the call that asked for it is dropped: the draft and its record are one.
pub(super) async fn draft(
    app: tauri::AppHandle,
    client: Grant,
    letter: NewLetter,
) -> Result<Option<MessageRow>, String> {
    tauri::async_runtime::spawn(async move { run(&app, &client, letter).await })
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
}

/// The entry of a draft this client wrote, taken out for the replacement.
fn claim(state: &AppState, client: &Grant, row: &MessageRow) -> Result<Wrote, String> {
    let mut written = lock(&state.mcp.written);
    let wrote = row
        .message_id
        .as_deref()
        .and_then(|mid| written.take(&client.client_id, &row.account_id, mid))
        .ok_or_else(|| NOT_YOURS.to_owned())?;
    if state.clearing.open_ids().contains(&row.id) {
        written.put_back(wrote);
        return Err(OPEN.to_owned());
    }
    Ok(wrote)
}

async fn run(app: &tauri::AppHandle, client: &Grant, letter: NewLetter) -> Result<Option<MessageRow>, String> {
    let state = app_state(app)?;
    if !running(&state, &letter.account_id) {
        return Err(PAUSED.to_owned());
    }
    for row in [&letter.reply_to, &letter.forward].into_iter().flatten() {
        if !still_there(&state, std::slice::from_ref(row)) {
            return Err(CHANGED_MEANWHILE.to_owned());
        }
    }
    let claimed = letter
        .replaces
        .as_ref()
        .map(|row| claim(&state, client, row))
        .transpose()?;
    let reply = ask_window(&state, client, &letter).await;
    let saved = matches!(&reply, Ok(r) if r.saved);
    if !saved && let Some(wrote) = claimed {
        lock(&state.mcp.written).put_back(wrote);
    }
    let reply = reply?;
    if !reply.saved {
        return Err(NOT_SAVED.to_owned());
    }
    let Some(copy) = reply.copy else {
        return Ok(None);
    };
    Ok(shown(&state, &letter.account_id, &copy))
}

/// The copy as the cache has it, when the number still names the letter the window saved.
fn shown(state: &AppState, account_id: &str, copy: &DraftCopy) -> Option<MessageRow> {
    let found = state.store.get_many_at(&[copy.id]).ok()?;
    found
        .into_iter()
        .map(|(row, _)| row)
        .find(|r| r.id == copy.id && r.account_id == account_id && r.message_id.as_deref() == Some(&copy.message_id))
}

async fn ask_window(state: &AppState, client: &Grant, letter: &NewLetter) -> Result<Reply, String> {
    let (sender, receiver) = oneshot::channel();
    let ask = state.mcp.ask_last.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    {
        let mut asks = lock(&state.mcp.asks);
        asks.insert(
            ask,
            Pending {
                client_id: client.client_id.clone(),
                account_id: letter.account_id.clone(),
                waiting: sender,
            },
        );
        while asks.len() > WRITTEN_MAX {
            asks.pop_first();
        }
    }
    state.emit_main(
        "mcp-draft",
        json!({
            "ask": ask,
            "client": client.client_name,
            "account_id": letter.account_id,
            "reply_to": letter.reply_to.as_ref().map(|r| r.id),
            "reply_all": letter.reply_all,
            "forward": letter.forward.as_ref().map(|r| r.id),
            "to": letter.to,
            "cc": letter.cc,
            "subject": letter.subject,
            "text": letter.text,
            "replace": letter.replaces.as_ref().map(|r| json!({ "id": r.id, "message_id": r.message_id })),
        }),
    );
    if let Ok(Ok(reply)) = tokio::time::timeout(ANSWER_WAIT, receiver).await {
        return Ok(reply);
    }
    Err(SILENT.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_of_another_agent_or_mailbox_cannot_be_taken() {
        let mut written = Written::default();
        written.push("c1", "a", "m1");
        assert!(written.take("c2", "a", "m1").is_none());
        assert!(written.take("c1", "b", "m1").is_none());
        assert!(written.take("c1", "a", "m2").is_none());
        assert!(written.take("c1", "a", "m1").is_some());
    }

    #[test]
    fn a_taken_draft_is_not_found_again_until_it_is_put_back() {
        let mut written = Written::default();
        written.push("c1", "a", "m1");
        let wrote = written.take("c1", "a", "m1").unwrap();
        assert!(written.take("c1", "a", "m1").is_none());
        written.put_back(wrote);
        assert!(written.take("c1", "a", "m1").is_some());
    }

    #[test]
    fn only_the_last_hundred_drafts_are_kept() {
        let mut written = Written::default();
        for n in 0..=WRITTEN_MAX {
            written.push("c", "a", &format!("m{n}"));
        }
        assert!(written.take("c", "a", "m0").is_none());
        assert!(written.take("c", "a", "m1").is_some());
        assert_eq!(written.0.len(), WRITTEN_MAX - 1);
        let wrote = written.take("c", "a", "m2").unwrap();
        for n in 0..=WRITTEN_MAX {
            written.push("c", "a", &format!("n{n}"));
        }
        written.put_back(wrote);
        assert_eq!(written.0.len(), WRITTEN_MAX);
    }

    #[test]
    fn an_unknown_answer_is_ignored_and_a_known_one_arrives_once() {
        let (asks, written) = (Asks::default(), Mutex::default());
        answered(&asks, &written, 7, true, None);
        let (waiting, mut receiver) = oneshot::channel();
        lock(&asks).insert(7, pending(waiting));
        let copy = DraftCopy {
            id: 3,
            message_id: "m".into(),
        };
        answered(&asks, &written, 7, true, Some(copy.clone()));
        let reply = receiver.try_recv().unwrap();
        assert!(reply.saved);
        assert_eq!(reply.copy, Some(copy));
        assert!(lock(&asks).is_empty());
        answered(&asks, &written, 7, false, None);
    }

    fn pending(waiting: oneshot::Sender<Reply>) -> Pending {
        Pending {
            client_id: "c1".into(),
            account_id: "a".into(),
            waiting,
        }
    }

    #[test]
    fn an_answer_after_the_waiting_side_is_gone_still_makes_the_draft_replaceable() {
        let (asks, written) = (Asks::default(), Mutex::<Written>::default());
        let (waiting, receiver) = oneshot::channel();
        lock(&asks).insert(1, pending(waiting));
        drop(receiver);
        let copy = DraftCopy {
            id: 3,
            message_id: "m".into(),
        };
        answered(&asks, &written, 1, true, Some(copy));
        assert!(lock(&written).take("c1", "a", "m").is_some());
    }

    #[test]
    fn a_draft_that_was_not_saved_is_not_recorded() {
        let (asks, written) = (Asks::default(), Mutex::<Written>::default());
        let (waiting, _receiver) = oneshot::channel();
        lock(&asks).insert(1, pending(waiting));
        answered(&asks, &written, 1, false, None);
        assert!(lock(&written).take("c1", "a", "m").is_none());
    }
}
