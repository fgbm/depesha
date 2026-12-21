//! The drafts an agent asks for: the main window writes them, as it writes any letter of the user.
//! An agent deletes drafts as the user does: they go to the Trash.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use depesha_core::domain::Addr;
use depesha_core::store::MessageRow;
use depesha_mcp::{CancellationToken, Change, Changed, Drafted, Grant, NewLetter, NotDone, OldDraft, Right, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::PAUSED;
use super::changes::{self, CHANGED_MEANWHILE, INTERRUPTED, Toast, app_state, running, still_there};
use super::questions::{self, Question, checked_again};
use crate::state::{AppState, lock};

const WRITTEN_MAX: usize = 100;
const ANSWER_WAIT: Duration = Duration::from_secs(60);
const NOT_YOURS: &str = "You may only replace a draft you wrote. Write a new one without replaces.";
const OPEN: &str = "The user has this draft open. Ask the user, or write a new one without replaces.";
const NEEDS_RIGHT: &str = "Deleting a draft you did not write needs the right to others' drafts. Nothing was deleted.";
const OPEN_TO_DELETE: &str =
    "The user has one of these drafts open. Ask the user to close it, or leave it out. Nothing was deleted.";
const SILENT: &str =
    "Depesha's window did not answer. The draft may still appear in Drafts: look before writing it again.";
const NOT_SAVED: &str = "The draft could not be saved.";

/// A draft in the user's Drafts, as the window names it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct DraftCopy {
    pub id: i64,
    pub message_id: String,
}

impl DraftCopy {
    /// `None` without a Message-ID: the window finds a draft by it.
    pub(super) fn of(row: &MessageRow) -> Option<Self> {
        Some(Self {
            id: row.id,
            message_id: row.message_id.clone()?,
        })
    }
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
    pub(super) fn push(&mut self, client_id: &str, account_id: &str, message_id: &str) {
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

    pub(super) fn has(&self, client_id: &str, row: &MessageRow) -> bool {
        row.message_id.as_deref().is_some_and(|mid| {
            self.0
                .iter()
                .any(|w| w.client_id == client_id && w.account_id == row.account_id && w.message_id == mid)
        })
    }

    /// Of every client: the draft is gone.
    pub(super) fn forget(&mut self, account_id: &str, message_id: &str) {
        self.0
            .retain(|w| !(w.account_id == account_id && w.message_id == message_id));
    }
}

/// What becomes of the draft a new copy replaces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Replacing {
    Nothing,
    /// The window deletes it as it saves the copy.
    Own,
    /// It goes to the Trash after the copy is saved, and the copy is not the client's own.
    Others,
}

/// A request to the window, kept after the call stopped waiting: a late answer still counts.
pub(super) struct Pending {
    client_id: String,
    account_id: String,
    replacing: Replacing,
    waiting: oneshot::Sender<Reply>,
}

/// By number; the last `WRITTEN_MAX` are kept.
pub type Asks = Mutex<BTreeMap<u64, Pending>>;

/// Records a saved draft as the agent's, unless it replaced another's, then hands the answer to
/// the call that waits for it, if any. An unknown number is ignored.
pub(super) fn answered(asks: &Asks, written: &Mutex<Written>, ask: u64, saved: bool, copy: Option<DraftCopy>) {
    let Some(pending) = lock(asks).remove(&ask) else {
        return;
    };
    if saved
        && pending.replacing != Replacing::Others
        && let Some(copy) = &copy
    {
        lock(written).push(&pending.client_id, &pending.account_id, &copy.message_id);
    }
    depesha_core::unheard(pending.waiting.send(Reply { saved, copy }));
}

/// Runs to its end even when the call that asked for it is dropped: the draft and its record are one.
pub(super) async fn draft(app: tauri::AppHandle, client: Grant, letter: NewLetter) -> Result<Drafted, String> {
    tauri::async_runtime::spawn(async move { run(&app, &client, letter).await })
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
}

fn not_replaceable(client: &Grant, own: bool, open: bool) -> Option<&'static str> {
    if !own && !client.may(Right::OthersDrafts) {
        return Some(NOT_YOURS);
    }
    open.then_some(OPEN)
}

/// How the draft is replaced, with the entry of the client's own draft, taken out for the replacement.
fn claim(
    written: &mut Written,
    client: &Grant,
    row: &MessageRow,
    open: &[i64],
) -> Result<(Replacing, Option<Wrote>), &'static str> {
    let wrote = row
        .message_id
        .as_deref()
        .and_then(|mid| written.take(&client.client_id, &row.account_id, mid));
    if let Some(why) = not_replaceable(client, wrote.is_some(), open.contains(&row.id)) {
        if let Some(wrote) = wrote {
            written.put_back(wrote);
        }
        return Err(why);
    }
    Ok(match wrote {
        Some(wrote) => (Replacing::Own, Some(wrote)),
        None => (Replacing::Others, None),
    })
}

async fn run(app: &tauri::AppHandle, client: &Grant, letter: NewLetter) -> Result<Drafted, String> {
    let state = app_state(app)?;
    if !running(&state, &letter.account_id) {
        return Err(PAUSED.to_owned());
    }
    for row in [&letter.reply_to, &letter.forward].into_iter().flatten() {
        if !still_there(&state, std::slice::from_ref(row)) {
            return Err(CHANGED_MEANWHILE.to_owned());
        }
    }
    let (replacing, claimed) = match &letter.replaces {
        Some(row) => {
            let open = state.clearing.open_ids();
            claim(&mut lock(&state.mcp.written), client, row, &open).map_err(str::to_owned)?
        }
        None => (Replacing::Nothing, None),
    };
    let reply = ask_window(&state, client, &letter, replacing).await;
    let saved = matches!(&reply, Ok(r) if r.saved);
    if !saved && let Some(wrote) = claimed {
        lock(&state.mcp.written).put_back(wrote);
    }
    let reply = reply?;
    if !reply.saved {
        return Err(NOT_SAVED.to_owned());
    }
    let row = reply.copy.and_then(|copy| shown(&state, &letter.account_id, &copy));
    let old = match (replacing, letter.replaces) {
        (Replacing::Others, Some(old)) => Some(trash_replaced(app, &state, client, old).await),
        _ => None,
    };
    Ok(Drafted { row, old })
}

/// The draft of another, once the copy that replaces it is saved; a failed move leaves it in Drafts.
async fn trash_replaced(app: &tauri::AppHandle, state: &AppState, client: &Grant, old: MessageRow) -> OldDraft {
    let rows = vec![old];
    let moved = match checked_again(state, client, &rows, Some(OPEN_TO_DELETE)) {
        // The window's toast of the draft tells of the move.
        Ok(_) => trash(app, state, client, rows, Toast::Silent).await,
        Err(why) => Err(why),
    };
    match moved {
        Ok(changed) if changed.letters > 0 => OldDraft::Trashed(changed.action),
        Ok(_) => OldDraft::Kept,
        Err(why) => {
            tracing::debug!(why = %why, "mcp: the replaced draft stayed in Drafts");
            OldDraft::Kept
        }
    }
}

/// The words of `others` for a draft the client did not write and may not touch, and for an open one.
pub(super) struct Refusals {
    pub(super) not_yours: &'static str,
    pub(super) open: &'static str,
}

const DELETING: Refusals = Refusals {
    not_yours: NEEDS_RIGHT,
    open: OPEN_TO_DELETE,
};

/// How many of the drafts the client did not write; an open draft or a missing right refuses the call.
pub(super) fn others(
    written: &Written,
    open: &[i64],
    client: &Grant,
    rows: &[MessageRow],
    refusals: &Refusals,
) -> Result<usize, &'static str> {
    let others = rows.iter().filter(|r| !written.has(&client.client_id, r)).count();
    if others > 0 && !client.may(Right::OthersDrafts) {
        return Err(refusals.not_yours);
    }
    if rows.iter().any(|r| open.contains(&r.id)) {
        return Err(refusals.open);
    }
    Ok(others)
}

/// Runs to its end even when the call that asked for it is dropped: the move, its undo and its event are one.
/// `cancelled` withdraws only the question.
pub(super) async fn delete(
    app: tauri::AppHandle,
    client: Grant,
    rows: Vec<MessageRow>,
    cancelled: CancellationToken,
) -> Result<Changed, NotDone> {
    tauri::async_runtime::spawn(async move { delete_now(&app, &client, rows, &cancelled).await })
        .await
        .map_err(|_| NotDone::Refused(INTERRUPTED.to_owned()))?
}

async fn delete_now(
    app: &tauri::AppHandle,
    client: &Grant,
    rows: Vec<MessageRow>,
    cancelled: &CancellationToken,
) -> Result<Changed, NotDone> {
    let state = app_state(app)?;
    let others = others(
        &lock(&state.mcp.written),
        &state.clearing.open_ids(),
        client,
        &rows,
        &DELETING,
    )
    .map_err(|why| NotDone::Refused(why.to_owned()))?;
    if others > 0 {
        let what = Question::delete_drafts(&rows);
        questions::allowed(&state, client, what, &rows, cancelled, Some(OPEN_TO_DELETE)).await?;
    }
    let mut changed = trash(app, &state, client, rows, Toast::Drafts).await?;
    changed.asked = others > 0;
    Ok(changed)
}

/// A moved draft is no longer anyone's.
async fn trash(
    app: &tauri::AppHandle,
    state: &AppState,
    client: &Grant,
    rows: Vec<MessageRow>,
    toast: Toast,
) -> Result<Changed, String> {
    let (changed, moved) = changes::run(app, client, rows, Change::Move(Target::Trash), toast).await?;
    let mut written = lock(&state.mcp.written);
    for moved in &moved {
        for mid in &moved.message_ids {
            written.forget(&moved.account_id, mid);
        }
    }
    Ok(changed)
}

/// The copy as the cache has it, when the number still names the letter the window saved.
fn shown(state: &AppState, account_id: &str, copy: &DraftCopy) -> Option<MessageRow> {
    let found = state.store.get_many_at(&[copy.id]).ok()?;
    found
        .into_iter()
        .map(|(row, _)| row)
        .find(|r| r.id == copy.id && r.account_id == account_id && r.message_id.as_deref() == Some(&copy.message_id))
}

async fn ask_window(
    state: &AppState,
    client: &Grant,
    letter: &NewLetter,
    replacing: Replacing,
) -> Result<Reply, String> {
    let (sender, receiver) = oneshot::channel();
    let ask = state.mcp.ask_last.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    {
        let mut asks = lock(&state.mcp.asks);
        asks.insert(
            ask,
            Pending {
                client_id: client.client_id.clone(),
                account_id: letter.account_id.clone(),
                replacing,
                waiting: sender,
            },
        );
        while asks.len() > WRITTEN_MAX {
            asks.pop_first();
        }
    }
    state.emit_main("mcp-draft", window_ask(ask, client, letter, replacing));
    if let Ok(Ok(reply)) = tokio::time::timeout(ANSWER_WAIT, receiver).await {
        return Ok(reply);
    }
    Err(SILENT.to_owned())
}

/// What `mcp-draft` carries.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpDraft {
    ask: u64,
    client: String,
    account_id: String,
    reply_to: Option<i64>,
    reply_all: bool,
    forward: Option<i64>,
    to: Vec<Addr>,
    cc: Vec<Addr>,
    subject: String,
    text: String,
    replace: Option<DraftCopy>,
    /// An agent revised a draft it did not write: `replace` is null, and the backend moves the old copy to Trash
    /// after the save.
    old_to_trash: bool,
}

/// The payload of `mcp-draft`. The window deletes a draft named in `replace` for good, so only
/// the client's own is named there; another's goes to the Trash here, as `old_to_trash` tells.
fn window_ask(ask: u64, client: &Grant, letter: &NewLetter, replacing: Replacing) -> Value {
    let replace = letter
        .replaces
        .as_ref()
        .filter(|_| replacing == Replacing::Own)
        .and_then(DraftCopy::of);
    json!(McpDraft {
        ask,
        client: client.client_name.clone(),
        account_id: letter.account_id.clone(),
        reply_to: letter.reply_to.as_ref().map(|r| r.id),
        reply_all: letter.reply_all,
        forward: letter.forward.as_ref().map(|r| r.id),
        to: letter.to.clone(),
        cc: letter.cc.clone(),
        subject: letter.subject.clone(),
        text: letter.text.clone(),
        replace,
        old_to_trash: replacing == Replacing::Others,
    })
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

    fn grant(rights: &[Right]) -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: rights.to_vec(),
            accounts: vec!["a".into()],
        }
    }

    fn draft(id: i64, mid: &str) -> MessageRow {
        let mut row = super::changes::sample_row(id, 1, Some(mid));
        row.folder = "Drafts".into();
        row
    }

    #[test]
    fn an_own_draft_needs_no_question_and_another_needs_the_right() {
        let mut written = Written::default();
        written.push("c1", "a", "own");
        written.push("c2", "a", "theirs");
        let plain = grant(&[Right::Read, Right::Drafts]);
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts]);
        assert_eq!(others(&written, &[], &plain, &[draft(1, "own")], &DELETING), Ok(0));
        let mixed = [draft(1, "own"), draft(2, "theirs")];
        assert_eq!(others(&written, &[], &plain, &mixed, &DELETING), Err(NEEDS_RIGHT));
        assert_eq!(others(&written, &[], &others_too, &mixed, &DELETING), Ok(1));
        let unnamed = super::changes::sample_row(3, 1, None);
        assert_eq!(others(&written, &[], &others_too, &[unnamed], &DELETING), Ok(1));
    }

    #[test]
    fn an_open_draft_is_not_deleted() {
        let mut written = Written::default();
        written.push("c1", "a", "own");
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts]);
        assert_eq!(
            others(
                &written,
                &[2],
                &others_too,
                &[draft(1, "own"), draft(2, "theirs")],
                &DELETING
            ),
            Err(OPEN_TO_DELETE)
        );
        assert_eq!(
            others(&written, &[1], &others_too, &[draft(1, "own")], &DELETING),
            Err(OPEN_TO_DELETE)
        );
        let plain = grant(&[Right::Read, Right::Drafts]);
        assert_eq!(
            others(&written, &[2], &plain, &[draft(2, "theirs")], &DELETING),
            Err(NEEDS_RIGHT)
        );
    }

    #[test]
    fn a_deleted_draft_is_forgotten_for_every_agent() {
        let mut written = Written::default();
        written.push("c1", "a", "m");
        written.push("c2", "a", "m");
        written.push("c1", "b", "m");
        written.forget("a", "m");
        assert!(!written.has("c1", &draft(1, "m")));
        assert!(!written.has("c2", &draft(1, "m")));
        assert!(written.take("c1", "b", "m").is_some());
    }

    #[test]
    fn another_draft_is_replaced_only_with_the_right_and_an_open_one_never() {
        let plain = grant(&[Right::Read, Right::Drafts]);
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts]);
        assert_eq!(not_replaceable(&plain, true, false), None);
        assert_eq!(not_replaceable(&plain, true, true), Some(OPEN));
        assert_eq!(not_replaceable(&plain, false, false), Some(NOT_YOURS));
        assert_eq!(not_replaceable(&plain, false, true), Some(NOT_YOURS));
        assert_eq!(not_replaceable(&others_too, false, false), None);
        assert_eq!(not_replaceable(&others_too, false, true), Some(OPEN));
    }

    #[test]
    fn a_draft_of_another_program_is_replaced_by_a_copy_and_goes_to_the_trash() {
        let mut written = Written::default();
        let foreign = draft(5, "x@mail.example");
        let plain = grant(&[Right::Read, Right::Drafts]);
        assert_eq!(claim(&mut written, &plain, &foreign, &[]).err(), Some(NOT_YOURS));
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts]);
        assert_eq!(claim(&mut written, &others_too, &foreign, &[5]).err(), Some(OPEN));
        let (replacing, wrote) = claim(&mut written, &others_too, &foreign, &[]).unwrap();
        assert_eq!(replacing, Replacing::Others);
        assert!(wrote.is_none());
        let payload = window_ask(7, &others_too, &letter(Some(foreign)), replacing);
        assert_eq!(payload["replace"], Value::Null);
        assert_eq!(payload["old_to_trash"], true);
    }

    #[test]
    fn an_own_draft_is_claimed_and_put_back_when_it_is_open() {
        let mut written = Written::default();
        written.push("c1", "a", "own");
        let plain = grant(&[Right::Read, Right::Drafts]);
        let own = draft(5, "own");
        assert_eq!(claim(&mut written, &plain, &own, &[5]).err(), Some(OPEN));
        let (replacing, wrote) = claim(&mut written, &plain, &own, &[]).unwrap();
        assert_eq!(replacing, Replacing::Own);
        assert!(wrote.is_some());
        assert!(!written.has("c1", &own));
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
        replacing(Replacing::Nothing, waiting)
    }

    fn replacing(replacing: Replacing, waiting: oneshot::Sender<Reply>) -> Pending {
        Pending {
            client_id: "c1".into(),
            account_id: "a".into(),
            replacing,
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

    #[test]
    fn the_copy_that_replaced_another_draft_stays_another() {
        let (asks, written) = (Asks::default(), Mutex::<Written>::default());
        for (ask, how) in [(1, Replacing::Others), (2, Replacing::Own), (3, Replacing::Nothing)] {
            let (waiting, _receiver) = oneshot::channel();
            lock(&asks).insert(ask, replacing(how, waiting));
            let copy = DraftCopy {
                id: 10 + i64::try_from(ask).unwrap(),
                message_id: format!("m{ask}"),
            };
            answered(&asks, &written, ask, true, Some(copy));
        }
        let written = lock(&written);
        assert!(!written.has("c1", &draft(11, "m1")));
        assert!(written.has("c1", &draft(12, "m2")));
        assert!(written.has("c1", &draft(13, "m3")));
    }

    fn letter(replaces: Option<MessageRow>) -> NewLetter {
        NewLetter {
            account_id: "a".into(),
            reply_to: None,
            reply_all: false,
            forward: None,
            to: Vec::new(),
            cc: Vec::new(),
            subject: "Hi".into(),
            text: "Hello".into(),
            replaces,
        }
    }

    #[test]
    fn the_window_is_asked_for_a_draft_in_its_shape() {
        let mut answer = letter(None);
        answer.reply_to = Some(draft(3, "asked"));
        answer.reply_all = true;
        answer.to = vec![Addr {
            name: None,
            email: "b@x.test".into(),
        }];
        assert_eq!(
            window_ask(8, &grant(&[Right::Drafts]), &answer, Replacing::Nothing),
            json!({
                "ask": 8, "client": "Agent", "account_id": "a", "reply_to": 3, "reply_all": true, "forward": null,
                "to": [{ "name": null, "email": "b@x.test" }], "cc": [], "subject": "Hi", "text": "Hello",
                "replace": null, "old_to_trash": false
            })
        );
    }

    #[test]
    fn the_window_deletes_only_an_own_draft_and_another_goes_to_the_trash() {
        let client = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts]);
        let old = letter(Some(draft(5, "old")));
        let others = window_ask(7, &client, &old, Replacing::Others);
        assert_eq!(others["replace"], Value::Null);
        assert_eq!(others["old_to_trash"], true);
        let own = window_ask(7, &client, &old, Replacing::Own);
        assert_eq!(own["replace"], json!({ "id": 5, "message_id": "old" }));
        assert_eq!(own["old_to_trash"], false);
        let new = window_ask(8, &client, &letter(None), Replacing::Nothing);
        assert_eq!(new["replace"], Value::Null);
        assert_eq!(new["old_to_trash"], false);
        assert_eq!(
            (new["ask"].clone(), new["client"].clone(), new["subject"].clone()),
            (json!(8), json!("Agent"), json!("Hi"))
        );
    }
}
