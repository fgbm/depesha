//! Questions to the user before an agent does what only the user may allow: the main window
//! shows them, the oldest first, and an answer or the end of the wait takes each away.

use std::sync::Mutex;
use std::time::Duration;

use depesha_core::store::MessageRow;
use depesha_core::{unheard, visible};
use depesha_mcp::{CancellationToken, Grant, NotDone};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, UserAttentionType};
use tokio::sync::oneshot;

use super::changes::{CHANGED_MEANWHILE, REVOKED, still_member, unchanged};
use super::drafts::DraftCopy;
use crate::state::{AppState, lock};

pub const QUESTION_WAIT: Duration = Duration::from_secs(5 * 60);
const SUBJECTS_SHOWN: usize = 5;
const LETTERS_SHOWN: usize = 3;
const WAITING: &str = "A question to the user is already waiting. Wait for its answer.";

/// What an agent asks to do; each kind carries what the window shows of it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Question {
    DeleteDrafts {
        count: u32,
        /// Of the first five drafts; "" for no subject.
        subjects: Vec<String>,
    },
    DeleteForever {
        count: u32,
        account_id: String,
        /// As the cache stores it.
        folder: String,
        /// Capped at three, whatever `count` says.
        letters: Vec<Shown>,
    },
    /// The window loads the draft and shows the whole letter.
    SendDraft { account_id: String, copy: DraftCopy },
    RemoveMailbox {
        account_id: String,
        email: String,
        /// The letters of the mailbox waiting in the Outbox: they go with it.
        outbox: u32,
    },
    /// Asked only when a server changes: a password or a login the server let in needs no yes.
    ChangeSignIn {
        account_id: String,
        email: String,
        changes: Vec<ChangeShown>,
    },
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SignInPart {
    Imap,
    Smtp,
    Exchange,
    Username,
    Password,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    DeleteDrafts,
    DeleteForever,
    SendDraft,
    RemoveMailbox,
    ChangeSignIn,
}

/// What `mcp-unmade` carries: the user allowed the action, but the letters or the mailbox changed meanwhile and
/// nothing was done.
#[derive(Serialize, Clone, Debug)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpUnmade {
    client: String,
    kind: QuestionKind,
    /// Only with the two kinds about a mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    email: Option<String>,
}

/// A part of a sign-in as the question names it; a password has no value on either side.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ChangeShown {
    pub what: SignInPart,
    /// A server as `host:port tls`, or the URL of Exchange.
    pub before: String,
    pub after: String,
}

/// A letter as the question names it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Shown {
    /// Empty when the letter has none.
    pub subject: String,
    /// The sender's name, or the address when there is none.
    pub from: String,
}

fn count(rows: &[MessageRow]) -> u32 {
    u32::try_from(rows.len()).unwrap_or(u32::MAX)
}

impl Question {
    pub(super) fn delete_drafts(rows: &[MessageRow]) -> Self {
        Self::DeleteDrafts {
            count: count(rows),
            subjects: rows
                .iter()
                .take(SUBJECTS_SHOWN)
                .map(|r| visible::line(&r.subject))
                .collect(),
        }
    }

    /// `rows` are of one folder of one mailbox.
    pub(super) fn delete_forever(rows: &[MessageRow]) -> Self {
        let first = rows.first();
        Self::DeleteForever {
            count: count(rows),
            account_id: first.map(|r| r.account_id.clone()).unwrap_or_default(),
            folder: first.map(|r| r.folder.clone()).unwrap_or_default(),
            letters: rows
                .iter()
                .take(LETTERS_SHOWN)
                .map(|r| Shown {
                    subject: visible::line(&r.subject),
                    from: r.from.as_ref().map_or_else(String::new, |from| {
                        let name = from.name.as_deref().map(visible::line).unwrap_or_default();
                        if name.is_empty() {
                            visible::line(&from.email)
                        } else {
                            name
                        }
                    }),
                })
                .collect(),
        }
    }

    /// `None` without a Message-ID.
    pub(super) fn send_draft(row: &MessageRow) -> Option<Self> {
        Some(Self::SendDraft {
            account_id: row.account_id.clone(),
            copy: DraftCopy::of(row)?,
        })
    }

    /// As the window reads it in `kind`.
    fn kind(&self) -> QuestionKind {
        match self {
            Self::DeleteDrafts { .. } => QuestionKind::DeleteDrafts,
            Self::DeleteForever { .. } => QuestionKind::DeleteForever,
            Self::SendDraft { .. } => QuestionKind::SendDraft,
            Self::RemoveMailbox { .. } => QuestionKind::RemoveMailbox,
            Self::ChangeSignIn { .. } => QuestionKind::ChangeSignIn,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allowed,
    Declined,
    Unanswered,
}

/// A question as the window sees it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpQuestion {
    pub id: u64,
    pub client: String,
    #[serde(flatten)]
    pub what: Question,
    /// Unix seconds.
    pub at: i64,
    /// Unix seconds: the question ends unanswered then.
    pub until: i64,
}

struct Pending {
    client_id: String,
    shown: McpQuestion,
    waiting: oneshot::Sender<Answer>,
}

#[derive(Default)]
pub struct Questions {
    last: u64,
    /// By number, the oldest first.
    list: Vec<Pending>,
}

impl Questions {
    /// `None` while a question of the same client waits: a client asks one at a time.
    fn add(&mut self, client: &Grant, what: Question, at: i64, until: i64) -> Option<(u64, oneshot::Receiver<Answer>)> {
        if self.list.iter().any(|p| p.client_id == client.client_id) {
            return None;
        }
        self.last += 1;
        let (waiting, receiver) = oneshot::channel();
        self.list.push(Pending {
            client_id: client.client_id.clone(),
            shown: McpQuestion {
                id: self.last,
                client: client.client_name.clone(),
                what,
                at,
                until,
            },
            waiting,
        });
        Some((self.last, receiver))
    }

    /// Takes the question out and hands over the answer; false for an unknown number.
    fn answer(&mut self, id: u64, answer: Answer) -> bool {
        let Some(at) = self.list.iter().position(|p| p.shown.id == id) else {
            return false;
        };
        let pending = self.list.remove(at);
        unheard(pending.waiting.send(answer));
        true
    }

    /// Ends the questions of one client, or of all with `None`; false when there was none.
    fn end(&mut self, client_id: Option<&str>, answer: Answer) -> bool {
        let (ended, kept): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.list)
            .into_iter()
            .partition(|p| client_id.is_none_or(|c| c == p.client_id));
        self.list = kept;
        let any = !ended.is_empty();
        for pending in ended {
            unheard(pending.waiting.send(answer));
        }
        any
    }

    pub(super) fn listed(&self) -> Vec<McpQuestion> {
        self.list.iter().map(|p| p.shown.clone()).collect()
    }
}

/// Waits for the user's answer for at most `QUESTION_WAIT`, or until `cancelled`; the window is
/// told of the question at once and of its end on time. The error is a refusal for the agent:
/// nothing was asked.
pub(super) async fn ask(
    state: &AppState,
    client: &Grant,
    what: Question,
    cancelled: &CancellationToken,
) -> Result<Answer, &'static str> {
    let at = chrono::Utc::now().timestamp();
    let member = || still_member(state, client);
    let Some((id, receiver)) = pose(&state.mcp.questions, client, what, at, cancelled, member)? else {
        return Ok(Answer::Unanswered);
    };
    state.emit_main("mcp-changed", json!({}));
    call_the_user(&state.app);
    let answer = wait(&state.mcp.questions, id, receiver, QUESTION_WAIT, cancelled).await;
    if answer == Answer::Unanswered {
        state.emit_main("mcp-changed", json!({}));
    }
    Ok(answer)
}

/// A letter as the cache has it, with the UIDVALIDITY of its folder.
pub(super) type Fresh = (MessageRow, u32);

/// Asks the user and, after the yes, checks that the client and the letters are as they were
/// asked about. `open_refusal` is the answer when a window has one of them open; `None` when
/// none of them can be. Answers the letters as they were checked.
pub(super) async fn allowed(
    state: &AppState,
    client: &Grant,
    what: Question,
    rows: &[MessageRow],
    cancelled: &CancellationToken,
    open_refusal: Option<&'static str>,
) -> Result<Vec<Fresh>, NotDone> {
    let kind = what.kind();
    let answer = ask(state, client, what, cancelled)
        .await
        .map_err(|why| NotDone::Refused(why.to_owned()))?;
    // The user may have taken the time to change the mail.
    let checked = after_answer(answer, || checked_again(state, client, rows, open_refusal));
    // A revoke or an open letter is the user's own doing and needs no word.
    if matches!(&checked, Err(NotDone::Refused(why)) if why == CHANGED_MEANWHILE) {
        state.emit_main("mcp-unmade", unmade(client, kind));
    }
    checked
}

/// `checked` runs only after the yes.
fn after_answer(answer: Answer, checked: impl FnOnce() -> Result<Vec<Fresh>, String>) -> Result<Vec<Fresh>, NotDone> {
    match answer {
        Answer::Allowed => checked().map_err(NotDone::Refused),
        Answer::Declined => Err(NotDone::Declined),
        Answer::Unanswered => Err(NotDone::Unanswered),
    }
}

/// The word to the window of a yes that came to nothing.
fn unmade(client: &Grant, kind: QuestionKind) -> Value {
    json!(McpUnmade {
        client: client.client_name.clone(),
        kind,
        email: None,
    })
}

// The mailbox changed or went while the user decided. `kind` as `Question::kind` gives it.
pub(super) fn unmade_mailbox(client: &Grant, kind: QuestionKind, email: &str) -> Value {
    json!(McpUnmade {
        client: client.client_name.clone(),
        kind,
        email: Some(email.to_owned()),
    })
}

/// The client and the letters are as they were when the user was asked or the agent called:
/// answers `fresh`, how the cache has them now, in the order of `asked`. `open` holds the
/// letters a window has open and the answer when one of `asked` is among them.
fn as_asked(
    member: bool,
    asked: &[MessageRow],
    fresh: &[Fresh],
    open: Option<(&[i64], &'static str)>,
) -> Result<Vec<Fresh>, &'static str> {
    if !member {
        return Err(REVOKED);
    }
    let mut kept = Vec::with_capacity(asked.len());
    for row in asked {
        let now = fresh.iter().find(|(f, _)| f.id == row.id);
        // The question named the letters by their subjects.
        match now {
            Some(found) if unchanged(row, Some(&found.0)) && found.0.subject == row.subject => kept.push(found.clone()),
            _ => return Err(CHANGED_MEANWHILE),
        }
    }
    if let Some((ids, why)) = open
        && asked.iter().any(|r| ids.contains(&r.id))
    {
        return Err(why);
    }
    Ok(kept)
}

/// `as_asked` against the app now. A paused mailbox is refused by the change that follows.
pub(super) fn checked_again(
    state: &AppState,
    client: &Grant,
    rows: &[MessageRow],
    open_refusal: Option<&'static str>,
) -> Result<Vec<Fresh>, String> {
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let fresh = match state.store.get_many_at(&ids) {
        Ok(found) => found,
        Err(e) => {
            tracing::debug!(error = %e, "mcp: the letters were not read again");
            return Err(CHANGED_MEANWHILE.to_owned());
        }
    };
    let member = still_member(state, client);
    let open_ids = open_refusal.map(|_| state.clearing.open_ids()).unwrap_or_default();
    let open = open_refusal.map(|why| (open_ids.as_slice(), why));
    as_asked(member, rows, &fresh, open).map_err(str::to_owned)
}

/// Adds the question; `None` when the call is already withdrawn, so nobody is asked.
fn pose(
    questions: &Mutex<Questions>,
    client: &Grant,
    what: Question,
    at: i64,
    cancelled: &CancellationToken,
    member: impl FnOnce() -> bool,
) -> Result<Option<(u64, oneshot::Receiver<Answer>)>, &'static str> {
    if cancelled.is_cancelled() {
        return Ok(None);
    }
    let until = at.saturating_add(i64::try_from(QUESTION_WAIT.as_secs()).unwrap_or(i64::MAX));
    let mut questions = lock(questions);
    // Checked under this lock: a revoke changes the config, then ends the client's questions
    // under this lock, so it also ends a question added here.
    if !member() {
        return Err(REVOKED);
    }
    questions.add(client, what, at, until).ok_or(WAITING).map(Some)
}

/// The question is gone when this returns.
async fn wait(
    questions: &Mutex<Questions>,
    id: u64,
    mut receiver: oneshot::Receiver<Answer>,
    limit: Duration,
    cancelled: &CancellationToken,
) -> Answer {
    let answered = tokio::select! {
        answer = tokio::time::timeout(limit, &mut receiver) => answer.ok().and_then(Result::ok),
        () = cancelled.cancelled() => None,
    };
    if let Some(answer) = answered {
        return answer;
    }
    lock(questions).answer(id, Answer::Unanswered);
    // An answer of the user that came before the lock wins.
    receiver.try_recv().unwrap_or(Answer::Unanswered)
}

fn call_the_user(app: &AppHandle) {
    if crate::background::main_in_front(app) {
        return;
    }
    if let Some(window) = app.get_webview_window("main") {
        depesha_core::best_effort(
            "ask for the user's attention",
            window.request_user_attention(Some(UserAttentionType::Critical)),
        );
    }
}

/// The user's answer from the window; false when the question is already gone.
pub(super) fn answered(state: &AppState, id: u64, allow: bool) -> bool {
    let answer = if allow { Answer::Allowed } else { Answer::Declined };
    let taken = lock(&state.mcp.questions).answer(id, answer);
    if taken {
        state.emit_main("mcp-changed", json!({}));
    }
    taken
}

/// Without the server nobody waits for an answer.
pub(super) fn end_all(state: &AppState) {
    if lock(&state.mcp.questions).end(None, Answer::Unanswered) {
        state.emit_main("mcp-changed", json!({}));
    }
}

/// Revoking a client is the user's no to all it asked; the caller tells the window.
pub(super) fn end_of(state: &AppState, client_id: &str) {
    lock(&state.mcp.questions).end(Some(client_id), Answer::Declined);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::changes::sample_row;

    fn agent(id: &str, name: &str) -> Grant {
        Grant {
            client_id: id.into(),
            client_name: name.into(),
            rights: Vec::new(),
            accounts: Vec::new(),
        }
    }

    fn deleting(subjects: &[&str]) -> Question {
        Question::DeleteDrafts {
            count: u32::try_from(subjects.len()).unwrap(),
            subjects: subjects.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn ask(questions: &Mutex<Questions>, id: &str) -> (u64, oneshot::Receiver<Answer>) {
        lock(questions)
            .add(&agent(id, "Agent"), deleting(&["a"]), 10, 310)
            .unwrap()
    }

    async fn waited(questions: &Mutex<Questions>, id: u64, receiver: oneshot::Receiver<Answer>) -> Answer {
        wait(
            questions,
            id,
            receiver,
            Duration::from_secs(60),
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn an_answer_arrives_once() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = ask(&questions, "c1");
        assert!(lock(&questions).answer(id, Answer::Allowed));
        assert!(!lock(&questions).answer(id, Answer::Declined));
        assert_eq!(waited(&questions, id, receiver).await, Answer::Allowed);
        assert!(lock(&questions).listed().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_number_is_ignored() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = ask(&questions, "c1");
        assert!(!lock(&questions).answer(id + 1, Answer::Allowed));
        assert_eq!(lock(&questions).listed().len(), 1);
        assert!(lock(&questions).answer(id, Answer::Declined));
        assert_eq!(waited(&questions, id, receiver).await, Answer::Declined);
    }

    #[tokio::test]
    async fn a_question_nobody_answers_ends_unanswered_and_is_gone() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = ask(&questions, "c1");
        let never = CancellationToken::new();
        assert_eq!(
            wait(&questions, id, receiver, Duration::from_millis(10), &never).await,
            Answer::Unanswered
        );
        assert!(lock(&questions).listed().is_empty());
        assert!(!lock(&questions).answer(id, Answer::Allowed));
    }

    #[tokio::test]
    async fn a_withdrawn_call_ends_its_question_unanswered_and_is_gone() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = ask(&questions, "c1");
        let cancelled = CancellationToken::new();
        let hang_up = cancelled.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            hang_up.cancel();
        });
        assert_eq!(
            wait(&questions, id, receiver, Duration::from_secs(60), &cancelled).await,
            Answer::Unanswered
        );
        assert!(lock(&questions).listed().is_empty());
        assert!(!lock(&questions).answer(id, Answer::Allowed));
        let (again, receiver) = ask(&questions, "c1");
        assert!(lock(&questions).answer(again, Answer::Allowed));
        assert_eq!(
            wait(&questions, again, receiver, Duration::from_secs(60), &cancelled).await,
            Answer::Allowed
        );
    }

    #[tokio::test]
    async fn a_client_asks_one_question_at_a_time() {
        let questions = Mutex::new(Questions::default());
        let (first, receiver) = ask(&questions, "c1");
        assert!(
            lock(&questions)
                .add(&agent("c1", "Agent"), deleting(&["b"]), 11, 311)
                .is_none()
        );
        let (other, _) = ask(&questions, "c2");
        let listed: Vec<u64> = lock(&questions).listed().iter().map(|q| q.id).collect();
        assert_eq!(listed, [first, other]);
        assert!(lock(&questions).answer(first, Answer::Declined));
        assert_eq!(waited(&questions, first, receiver).await, Answer::Declined);
        assert!(
            lock(&questions)
                .add(&agent("c1", "Agent"), deleting(&["b"]), 12, 312)
                .is_some()
        );
    }

    #[test]
    fn a_call_withdrawn_before_the_question_asks_nobody() {
        let questions = Mutex::new(Questions::default());
        let gone = CancellationToken::new();
        gone.cancel();
        let client = agent("c1", "Agent");
        let posed = pose(&questions, &client, deleting(&["a"]), 10, &gone, || true);
        assert!(matches!(posed, Ok(None)));
        assert!(lock(&questions).listed().is_empty());
    }

    #[test]
    fn a_revoked_or_waiting_client_is_refused_and_nothing_is_asked() {
        let questions = Mutex::new(Questions::default());
        let live = CancellationToken::new();
        let client = agent("c1", "Agent");
        let revoked = pose(&questions, &client, deleting(&["a"]), 10, &live, || false);
        assert!(matches!(revoked, Err(REVOKED)));
        assert!(lock(&questions).listed().is_empty());
        let first = pose(&questions, &client, deleting(&["a"]), 10, &live, || true);
        assert!(matches!(first, Ok(Some(_))));
        let second = pose(&questions, &client, deleting(&["b"]), 11, &live, || true);
        assert!(matches!(second, Err(WAITING)));
        let listed = lock(&questions).listed();
        assert_eq!((listed.len(), listed[0].until), (1, 10 + 300));
    }

    #[tokio::test]
    async fn the_end_of_the_server_ends_every_question_unanswered() {
        let questions = Mutex::new(Questions::default());
        let (first, one) = ask(&questions, "c1");
        let (second, two) = ask(&questions, "c2");
        assert!(lock(&questions).end(None, Answer::Unanswered));
        assert!(!lock(&questions).end(None, Answer::Unanswered));
        assert_eq!(waited(&questions, first, one).await, Answer::Unanswered);
        assert_eq!(waited(&questions, second, two).await, Answer::Unanswered);
    }

    #[tokio::test]
    async fn a_revoked_client_loses_its_question_as_declined_and_others_stay() {
        let questions = Mutex::new(Questions::default());
        let (first, one) = ask(&questions, "c1");
        let (second, two) = ask(&questions, "c2");
        assert!(lock(&questions).end(Some("c1"), Answer::Declined));
        assert!(!lock(&questions).end(Some("c1"), Answer::Declined));
        let left: Vec<u64> = lock(&questions).listed().iter().map(|q| q.id).collect();
        assert_eq!(left, [second]);
        assert_eq!(waited(&questions, first, one).await, Answer::Declined);
        assert!(lock(&questions).answer(second, Answer::Allowed));
        assert_eq!(waited(&questions, second, two).await, Answer::Allowed);
    }

    #[test]
    fn questions_are_listed_oldest_first_in_the_shape_the_window_reads() {
        let mut questions = Questions::default();
        questions.add(&agent("c1", "Agent"), deleting(&["Hello", ""]), 10, 310);
        questions.add(&agent("c2", "Other"), deleting(&["x"]), 20, 320);
        let listed = questions.listed();
        assert_eq!(listed.iter().map(|q| q.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(
            serde_json::to_value(&listed[0]).unwrap(),
            json!({
                "id": 1, "client": "Agent", "kind": "delete_drafts", "count": 2,
                "subjects": ["Hello", ""], "at": 10, "until": 310
            })
        );
    }

    #[test]
    fn a_question_about_drafts_counts_them_all_and_names_five() {
        let rows: Vec<MessageRow> = (1..=7)
            .map(|n| {
                let mut row = sample_row(n, 1, Some("m"));
                row.subject = format!("S{n}\u{202E}");
                row
            })
            .collect();
        assert_eq!(
            Question::delete_drafts(&rows),
            Question::DeleteDrafts {
                count: 7,
                subjects: ["S1", "S2", "S3", "S4", "S5"].map(str::to_owned).to_vec(),
            }
        );
    }

    fn from(row: &mut MessageRow, name: Option<&str>, email: &str) {
        row.from = Some(depesha_core::domain::Addr {
            name: name.map(str::to_owned),
            email: email.to_owned(),
        });
    }

    #[test]
    fn a_question_about_erasing_counts_all_and_names_three_by_subject_and_sender() {
        let mut rows: Vec<MessageRow> = (1..=14).map(|n| sample_row(n, 1, Some("m"))).collect();
        rows[0].subject = "Счёт\u{202E} за\nдекабрь".into();
        from(&mut rows[0], Some("Анна\u{200B} Петрова"), "anna@example.org");
        rows[1].subject = "Отчёт".into();
        from(&mut rows[1], None, "bob@example.org");
        rows[2].subject = "Привет".into();
        from(&mut rows[2], Some(" \u{202E} "), "eve@example.org");
        let mut posed = Questions::default();
        posed.add(&agent("c1", "Codex"), Question::delete_forever(&rows), 10, 310);
        assert_eq!(
            serde_json::to_value(&posed.listed()[0]).unwrap(),
            json!({
                "id": 1, "client": "Codex", "kind": "delete_forever", "count": 14,
                "account_id": "a", "folder": "INBOX",
                "letters": [
                    { "subject": "Счёт за декабрь", "from": "Анна Петрова" },
                    { "subject": "Отчёт", "from": "bob@example.org" },
                    { "subject": "Привет", "from": "eve@example.org" }
                ],
                "at": 10, "until": 310
            })
        );
    }

    #[test]
    fn the_kind_of_a_question_is_the_one_the_window_reads() {
        let mut row = sample_row(9, 1, Some("d@x.test"));
        row.folder = "Drafts".into();
        let rows = std::slice::from_ref(&row);
        let removing = Question::RemoveMailbox {
            account_id: "a".into(),
            email: "a@x.test".into(),
            outbox: 0,
        };
        let signing = Question::ChangeSignIn {
            account_id: "a".into(),
            email: "a@x.test".into(),
            changes: Vec::new(),
        };
        for what in [
            Question::delete_drafts(rows),
            Question::delete_forever(rows),
            Question::send_draft(&row).unwrap(),
            removing,
            signing,
        ] {
            assert_eq!(serde_json::to_value(&what).unwrap()["kind"], json!(what.kind()));
        }
        assert_eq!(
            unmade(&agent("c1", "Codex"), QuestionKind::SendDraft),
            json!({ "client": "Codex", "kind": "send_draft" })
        );
        assert_eq!(
            unmade_mailbox(&agent("c1", "Codex"), QuestionKind::RemoveMailbox, "a@x.test"),
            json!({ "client": "Codex", "kind": "remove_mailbox", "email": "a@x.test" })
        );
    }

    #[test]
    fn only_a_yes_checks_the_letters_again() {
        let checks = std::cell::Cell::new(0);
        let fine = || {
            checks.set(checks.get() + 1);
            Ok(fresh(&asked()))
        };
        assert_eq!(after_answer(Answer::Declined, fine), Err(NotDone::Declined));
        assert_eq!(after_answer(Answer::Unanswered, fine), Err(NotDone::Unanswered));
        assert_eq!(checks.get(), 0);
        assert_eq!(after_answer(Answer::Allowed, fine), Ok(fresh(&asked())));
        let changed = || Err(CHANGED_MEANWHILE.to_owned());
        assert_eq!(
            after_answer(Answer::Allowed, changed),
            Err(NotDone::Refused(CHANGED_MEANWHILE.to_owned()))
        );
        assert_eq!(checks.get(), 1);
    }

    #[test]
    fn a_question_about_sending_names_the_draft_by_its_number_and_message_id() {
        let mut row = sample_row(9, 1, Some("d@x.test"));
        row.folder = "Drafts".into();
        let mut posed = Questions::default();
        posed.add(&agent("c1", "Codex"), Question::send_draft(&row).unwrap(), 10, 310);
        assert_eq!(
            serde_json::to_value(&posed.listed()[0]).unwrap(),
            json!({
                "id": 1, "client": "Codex", "kind": "send_draft", "account_id": "a",
                "copy": { "id": 9, "message_id": "d@x.test" },
                "at": 10, "until": 310
            })
        );
        assert_eq!(Question::send_draft(&sample_row(9, 1, None)), None);
    }

    #[test]
    fn a_question_about_removing_a_mailbox_names_it_and_counts_its_outbox() {
        let mut posed = Questions::default();
        let what = Question::RemoveMailbox {
            account_id: "a".into(),
            email: "a@x.test".into(),
            outbox: 2,
        };
        posed.add(&agent("c1", "Codex"), what, 10, 310);
        assert_eq!(
            serde_json::to_value(&posed.listed()[0]).unwrap(),
            json!({
                "id": 1, "client": "Codex", "kind": "remove_mailbox", "account_id": "a", "email": "a@x.test",
                "outbox": 2, "at": 10, "until": 310
            })
        );
    }

    #[test]
    fn a_question_about_a_sign_in_names_the_mailbox_and_each_change_without_the_password() {
        let mut posed = Questions::default();
        let shown = |what, before: &str, after: &str| ChangeShown {
            what,
            before: before.into(),
            after: after.into(),
        };
        let what = Question::ChangeSignIn {
            account_id: "a".into(),
            email: "a@x.test".into(),
            changes: vec![
                shown(SignInPart::Smtp, "smtp.x.test:465 tls", "smtp.y.test:587 starttls"),
                shown(SignInPart::Password, "", ""),
            ],
        };
        posed.add(&agent("c1", "Codex"), what, 10, 310);
        assert_eq!(
            serde_json::to_value(&posed.listed()[0]).unwrap(),
            json!({
                "id": 1, "client": "Codex", "kind": "change_sign_in", "account_id": "a", "email": "a@x.test",
                "changes": [
                    { "what": "smtp", "before": "smtp.x.test:465 tls", "after": "smtp.y.test:587 starttls" },
                    { "what": "password", "before": "", "after": "" }
                ],
                "at": 10, "until": 310
            })
        );
    }

    const OPEN: &str = "open";

    fn asked() -> [MessageRow; 2] {
        [sample_row(1, 1, Some("m1")), sample_row(2, 2, Some("m2"))]
    }

    /// As the cache has the letters, in its own order, with the UIDVALIDITY of their folder.
    fn fresh(rows: &[MessageRow]) -> Vec<Fresh> {
        rows.iter().rev().map(|r| (r.clone(), 7)).collect()
    }

    #[test]
    fn letters_as_the_user_was_asked_go_as_the_cache_has_them() {
        let kept = as_asked(true, &asked(), &fresh(&asked()), Some((&[], OPEN))).unwrap();
        assert_eq!(kept, asked().map(|r| (r, 7)));
        assert_eq!(as_asked(true, &asked(), &fresh(&asked()), None), Ok(kept));
    }

    #[test]
    fn a_revoked_client_changes_nothing() {
        assert_eq!(as_asked(false, &asked(), &fresh(&asked()), None), Err(REVOKED));
    }

    #[test]
    fn a_letter_opened_after_the_yes_is_refused_in_the_words_of_the_caller() {
        let open = Some((&[2][..], OPEN));
        assert_eq!(as_asked(true, &asked(), &fresh(&asked()), open), Err(OPEN));
    }

    #[test]
    fn a_changed_or_gone_letter_changes_nothing() {
        let mut renumbered = asked();
        renumbered[1].uid = 9;
        assert_eq!(
            as_asked(true, &asked(), &fresh(&renumbered), None),
            Err(CHANGED_MEANWHILE)
        );
        let mut moved = asked();
        moved[0].folder = "Archive".into();
        assert_eq!(as_asked(true, &asked(), &fresh(&moved), None), Err(CHANGED_MEANWHILE));
        assert_eq!(
            as_asked(true, &asked(), &fresh(&asked()[..1]), None),
            Err(CHANGED_MEANWHILE)
        );
        // A sync gave the number of an erased letter to another one.
        let mut reused = asked();
        reused[0].message_id = Some("other".into());
        assert_eq!(as_asked(true, &asked(), &fresh(&reused), None), Err(CHANGED_MEANWHILE));
    }

    #[test]
    fn a_letter_with_another_subject_than_the_question_named_is_refused() {
        let mut renamed = asked();
        renamed[0].subject = "Other".into();
        assert_eq!(as_asked(true, &asked(), &fresh(&renamed), None), Err(CHANGED_MEANWHILE));
    }
}
