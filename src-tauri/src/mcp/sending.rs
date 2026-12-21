//! Drafts an agent sends: the user allows each one, and the main window queues it as it queues
//! a letter of the user.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use depesha_core::store::MessageRow;
use depesha_mcp::{CancellationToken, Grant, NotDone, Right, Sent};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::AppHandle;
use tokio::sync::oneshot;

use super::PAUSED;
use super::changes::{CHANGED_MEANWHILE, INTERRUPTED, app_state, running};
use super::drafts::{self, DraftCopy, Refusals, Written};
use super::questions::{self, Fresh, Question};
use crate::state::{AppState, lock};

/// Queueing may first download the draft's attachments.
const SEND_WAIT: Duration = Duration::from_secs(120);
const ASKS_MAX: usize = 100;
const NO_RIGHT: &str = "Sending drafts needs its own right. Nothing was sent.";
const NEEDS_RIGHT: &str = "Sending a draft you did not write needs the right to others' drafts. Nothing was sent.";
const OPEN_TO_SEND: &str =
    "The user has this draft open. Ask the user to send it, or close it first. Nothing was sent.";
const NO_MESSAGE_ID: &str = "This draft has no Message-ID, so Depesha cannot send it for you. Ask the user to send it.";
const NOT_QUEUED: &str = "The letter was not queued.";
const BEING_SENT: &str = "This draft is already being sent. Wait for the answer of the first call.";
const SILENT: &str =
    "Depesha's window did not answer. The letter may be in the Outbox: do not send it again before the user looks.";
const SENDING: Refusals = Refusals {
    not_yours: NEEDS_RIGHT,
    open: OPEN_TO_SEND,
};

/// A request to the window, kept after the call stopped waiting: a late answer still counts.
pub(super) struct Pending {
    account_id: String,
    message_id: String,
    asked: Instant,
    /// `None` when the window did not queue the letter.
    waiting: oneshot::Sender<Option<Sent>>,
}

/// By number; the last `ASKS_MAX` are kept.
pub(super) type Sends = Mutex<BTreeMap<u64, Pending>>;

/// Runs to its end even when the call that asked for it is dropped: a yes of the user reaches the window.
/// `cancelled` withdraws only the question.
pub(super) async fn send(
    app: AppHandle,
    client: Grant,
    row: MessageRow,
    cancelled: CancellationToken,
) -> Result<Sent, NotDone> {
    tauri::async_runtime::spawn(async move { send_now(&app, &client, row, &cancelled).await })
        .await
        .map_err(|_| refused(INTERRUPTED))?
}

/// The window's answer to an `mcp-send` event: a queued draft has left Drafts and is nobody's.
/// An unknown number is ignored.
pub(super) fn answered(sends: &Sends, written: &Mutex<Written>, ask: u64, at: Option<i64>, to: Vec<String>) {
    let Some(pending) = lock(sends).remove(&ask) else {
        return;
    };
    if at.is_some() {
        lock(written).forget(&pending.account_id, &pending.message_id);
    }
    depesha_core::unheard(pending.waiting.send(at.map(|at| Sent { at, to })));
}

fn refused(why: &str) -> NotDone {
    NotDone::Refused(why.to_owned())
}

async fn send_now(
    app: &AppHandle,
    client: &Grant,
    row: MessageRow,
    cancelled: &CancellationToken,
) -> Result<Sent, NotDone> {
    let state = app_state(app)?;
    if !running(&state, &row.account_id) {
        return Err(refused(PAUSED));
    }
    let what = sendable(&lock(&state.mcp.written), &state.clearing.open_ids(), client, &row).map_err(refused)?;
    if let Some(mid) = row.message_id.as_deref()
        && being_sent(&lock(&state.mcp.sends), &row.account_id, mid, Instant::now())
    {
        return Err(refused(BEING_SENT));
    }
    let rows = std::slice::from_ref(&row);
    let checked = questions::allowed(&state, client, what, rows, cancelled, Some(OPEN_TO_SEND)).await;
    after_yes(checked, |copy| ask_window(&state, client, &row.account_id, copy)).await
}

/// Asks the window to queue the draft only after the yes, and names it as it was checked then.
async fn after_yes<Queued>(
    checked: Result<Vec<Fresh>, NotDone>,
    queue: impl FnOnce(DraftCopy) -> Queued,
) -> Result<Sent, NotDone>
where
    Queued: Future<Output = Result<Sent, NotDone>>,
{
    let copy = checked?
        .first()
        .and_then(|(fresh, _)| DraftCopy::of(fresh))
        .ok_or_else(|| refused(CHANGED_MEANWHILE))?;
    queue(copy).await
}

/// The window still queues the draft for an earlier call: a second yes would queue it twice. A request
/// older than `SEND_WAIT` is kept only for a late answer; its call has ended, so it does not count.
fn being_sent(sends: &BTreeMap<u64, Pending>, account_id: &str, message_id: &str, now: Instant) -> bool {
    sends.values().any(|p| {
        p.account_id == account_id && p.message_id == message_id && now.saturating_duration_since(p.asked) < SEND_WAIT
    })
}

/// The question about a draft the client may send.
fn sendable(written: &Written, open: &[i64], client: &Grant, row: &MessageRow) -> Result<Question, &'static str> {
    // Checked here as well: the server's tool filter is not the only guard.
    if !client.may(Right::Send) {
        return Err(NO_RIGHT);
    }
    drafts::others(written, open, client, std::slice::from_ref(row), &SENDING)?;
    Question::send_draft(row).ok_or(NO_MESSAGE_ID)
}

async fn ask_window(state: &AppState, client: &Grant, account_id: &str, copy: DraftCopy) -> Result<Sent, NotDone> {
    let (waiting, receiver) = oneshot::channel();
    let ask = state.mcp.ask_last.fetch_add(1, Ordering::Relaxed) + 1;
    let payload = window_ask(ask, client, account_id, &copy);
    let pending = Pending {
        account_id: account_id.to_owned(),
        message_id: copy.message_id,
        asked: Instant::now(),
        waiting,
    };
    // Checked again here, under one lock with the insert: two clients may have been allowed the same draft.
    if !keep(&state.mcp.sends, ask, pending) {
        return Err(refused(BEING_SENT));
    }
    state.emit_main("mcp-send", payload);
    match tokio::time::timeout(SEND_WAIT, receiver).await {
        Ok(Ok(Some(sent))) => Ok(sent),
        Ok(Ok(None)) => Err(refused(NOT_QUEUED)),
        Ok(Err(_)) | Err(_) => Err(refused(SILENT)),
    }
}

/// False when the window already queues the same draft.
fn keep(sends: &Sends, ask: u64, pending: Pending) -> bool {
    let mut sends = lock(sends);
    if being_sent(&sends, &pending.account_id, &pending.message_id, pending.asked) {
        return false;
    }
    sends.insert(ask, pending);
    while sends.len() > ASKS_MAX {
        sends.pop_first();
    }
    true
}

/// What `mcp-send` carries: the user allowed question `ask`.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpSend {
    ask: u64,
    client: String,
    account_id: String,
    copy: DraftCopy,
}

fn window_ask(ask: u64, client: &Grant, account_id: &str, copy: &DraftCopy) -> Value {
    json!(McpSend {
        ask,
        client: client.client_name.clone(),
        account_id: account_id.to_owned(),
        copy: copy.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::changes::sample_row;

    fn grant(rights: &[Right]) -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: rights.to_vec(),
            accounts: vec!["a".into()],
        }
    }

    fn draft(id: i64, mid: Option<&str>) -> MessageRow {
        let mut row = sample_row(id, 1, mid);
        row.folder = "Drafts".into();
        row
    }

    /// Drafts of mailbox `a` that agents wrote, by client and Message-ID.
    fn written(wrote: &[(&str, &str)]) -> Mutex<Written> {
        let mut written = Written::default();
        for (client, mid) in wrote {
            written.push(client, "a", mid);
        }
        Mutex::new(written)
    }

    fn pending(mid: &str, waiting: oneshot::Sender<Option<Sent>>) -> Pending {
        Pending {
            account_id: "a".into(),
            message_id: mid.into(),
            asked: Instant::now(),
            waiting,
        }
    }

    #[test]
    fn an_own_draft_is_sent_and_another_needs_the_right() {
        let written = written(&[("c1", "own"), ("c2", "theirs")]);
        let written = lock(&written);
        let plain = grant(&[Right::Read, Right::Drafts, Right::Send]);
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts, Right::Send]);
        assert_eq!(
            sendable(&written, &[], &plain, &draft(1, Some("own"))),
            Ok(Question::SendDraft {
                account_id: "a".into(),
                copy: DraftCopy {
                    id: 1,
                    message_id: "own".into()
                }
            })
        );
        assert_eq!(
            sendable(&written, &[], &plain, &draft(2, Some("theirs"))),
            Err(NEEDS_RIGHT)
        );
        assert!(sendable(&written, &[], &others_too, &draft(2, Some("theirs"))).is_ok());
        let no_send = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts]);
        assert_eq!(sendable(&written, &[], &no_send, &draft(1, Some("own"))), Err(NO_RIGHT));
    }

    #[test]
    fn an_open_draft_is_not_sent() {
        let written = written(&[("c1", "own")]);
        let written = lock(&written);
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts, Right::Send]);
        assert_eq!(
            sendable(&written, &[1], &others_too, &draft(1, Some("own"))),
            Err(OPEN_TO_SEND)
        );
        assert_eq!(
            sendable(&written, &[2], &others_too, &draft(2, Some("theirs"))),
            Err(OPEN_TO_SEND)
        );
    }

    #[test]
    fn a_draft_without_a_message_id_is_not_sent() {
        let written = Written::default();
        let plain = grant(&[Right::Read, Right::Drafts, Right::Send]);
        let others_too = grant(&[Right::Read, Right::Drafts, Right::OthersDrafts, Right::Send]);
        assert_eq!(sendable(&written, &[], &plain, &draft(3, None)), Err(NEEDS_RIGHT));
        assert_eq!(
            sendable(&written, &[], &others_too, &draft(3, None)),
            Err(NO_MESSAGE_ID)
        );
    }

    fn to(addresses: &[&str]) -> Vec<String> {
        addresses.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn an_unknown_answer_is_ignored_and_a_known_one_arrives_once() {
        let (sends, written) = (Sends::default(), Mutex::<Written>::default());
        answered(&sends, &written, 7, Some(100), to(&["b@x.test"]));
        let (waiting, mut receiver) = oneshot::channel();
        assert!(keep(&sends, 7, pending("m", waiting)));
        answered(&sends, &written, 8, Some(100), to(&["b@x.test"]));
        assert!(receiver.try_recv().is_err());
        answered(&sends, &written, 7, Some(100), to(&["b@x.test", "c@x.test"]));
        assert_eq!(
            receiver.try_recv().ok(),
            Some(Some(Sent {
                at: 100,
                to: to(&["b@x.test", "c@x.test"])
            }))
        );
        assert!(lock(&sends).is_empty());
        answered(&sends, &written, 7, None, Vec::new());
    }

    #[test]
    fn a_draft_the_window_still_queues_is_not_sent_again() {
        let sends = Sends::default();
        let now = Instant::now();
        let sending = |account: &str, mid: &str| being_sent(&lock(&sends), account, mid, now);
        assert!(!sending("a", "m1"));
        let (waiting, _receiver) = oneshot::channel();
        assert!(keep(&sends, 7, pending("m1", waiting)));
        assert!(sending("a", "m1"));
        assert!(!sending("a", "m2"));
        assert!(!sending("b", "m1"));
        let (again, _second) = oneshot::channel();
        assert!(!keep(&sends, 8, pending("m1", again)));
        assert_eq!(lock(&sends).len(), 1);
        answered(&sends, &Mutex::default(), 7, None, Vec::new());
        assert!(!sending("a", "m1"));
    }

    #[test]
    fn a_request_the_window_never_answered_does_not_hold_the_draft() {
        let sends = Sends::default();
        let (waiting, _receiver) = oneshot::channel();
        let asked = pending("m1", waiting).asked;
        let (waiting, _receiver) = oneshot::channel();
        assert!(keep(&sends, 7, pending("m1", waiting)));
        assert!(being_sent(
            &lock(&sends),
            "a",
            "m1",
            asked + SEND_WAIT - Duration::from_secs(1)
        ));
        assert!(!being_sent(
            &lock(&sends),
            "a",
            "m1",
            asked + SEND_WAIT + Duration::from_secs(1)
        ));
        let (late, _receiver) = oneshot::channel();
        let mut later = pending("m1", late);
        later.asked += SEND_WAIT + Duration::from_secs(1);
        assert!(keep(&sends, 8, later));
    }

    #[tokio::test]
    async fn the_window_is_asked_only_after_the_yes_for_the_draft_as_checked() {
        let asked = std::cell::Cell::new(None);
        let queue = |copy: DraftCopy| {
            asked.set(Some(copy));
            async {
                Ok(Sent {
                    at: 100,
                    to: Vec::new(),
                })
            }
        };
        for not in [
            NotDone::Declined,
            NotDone::Unanswered,
            NotDone::Refused(CHANGED_MEANWHILE.into()),
        ] {
            assert_eq!(after_yes(Err(not.clone()), queue).await, Err(not));
        }
        assert_eq!(after_yes(Ok(Vec::new()), queue).await, Err(refused(CHANGED_MEANWHILE)));
        assert_eq!(asked.take(), None);
        let sent = after_yes(Ok(vec![(draft(5, Some("d@x.test")), 7)]), queue).await;
        assert_eq!(sent.map(|s| s.at), Ok(100));
        assert_eq!(
            asked.take(),
            Some(DraftCopy {
                id: 5,
                message_id: "d@x.test".into()
            })
        );
    }

    #[test]
    fn a_queued_draft_is_nobodys_and_one_left_in_drafts_stays_its_writers() {
        let written = written(&[("c1", "m1"), ("c2", "m1"), ("c1", "m2")]);
        let sends = Sends::default();
        for (ask, mid) in [(1, "m1"), (2, "m2")] {
            let (waiting, _receiver) = oneshot::channel();
            assert!(keep(&sends, ask, pending(mid, waiting)));
        }
        answered(&sends, &written, 1, Some(100), Vec::new());
        answered(&sends, &written, 2, None, Vec::new());
        let written = lock(&written);
        assert!(!written.has("c1", &draft(1, Some("m1"))));
        assert!(!written.has("c2", &draft(1, Some("m1"))));
        assert!(written.has("c1", &draft(2, Some("m2"))));
    }

    #[test]
    fn only_the_last_hundred_requests_are_kept() {
        let sends = Sends::default();
        let mut receivers = Vec::new();
        for ask in 1..=101 {
            let (waiting, receiver) = oneshot::channel();
            assert!(keep(&sends, ask, pending(&format!("m{ask}"), waiting)));
            receivers.push(receiver);
        }
        let kept: Vec<u64> = lock(&sends).keys().copied().collect();
        assert_eq!((kept.len(), kept.first()), (ASKS_MAX, Some(&2)));
        assert!(receivers[0].try_recv().is_err());
    }

    #[test]
    fn the_window_is_asked_for_the_draft_by_its_number_and_message_id() {
        let copy = DraftCopy {
            id: 5,
            message_id: "d@x.test".into(),
        };
        assert_eq!(
            window_ask(7, &grant(&[Right::Send]), "a", &copy),
            json!({
                "ask": 7, "client": "Agent", "account_id": "a",
                "copy": { "id": 5, "message_id": "d@x.test" }
            })
        );
    }
}
