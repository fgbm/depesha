//! Questions to the user before an agent does what only the user may allow: the main window
//! shows them, the oldest first, and an answer or the end of the wait takes each away.

use std::sync::Mutex;
use std::time::Duration;

use depesha_core::store::MessageRow;
use depesha_core::{unheard, visible};
use depesha_mcp::Grant;
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Manager, UserAttentionType};
use tokio::sync::oneshot;

use crate::state::{AppState, lock};

pub const QUESTION_WAIT: Duration = Duration::from_secs(5 * 60);
const SUBJECTS_SHOWN: usize = 5;

/// What an agent asks to do; each kind carries what the window shows of it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Question {
    DeleteDrafts { count: u32, subjects: Vec<String> },
}

impl Question {
    pub(super) fn delete_drafts(rows: &[MessageRow]) -> Self {
        Self::DeleteDrafts {
            count: u32::try_from(rows.len()).unwrap_or(u32::MAX),
            subjects: rows
                .iter()
                .take(SUBJECTS_SHOWN)
                .map(|r| visible::line(&r.subject))
                .collect(),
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
    fn add(&mut self, client: &Grant, what: Question, at: i64, until: i64) -> (u64, oneshot::Receiver<Answer>) {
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
        (self.last, receiver)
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

/// Waits for the user's answer for at most `QUESTION_WAIT`; the window is told of the question
/// at once and of its end on time.
pub(super) async fn ask(state: &AppState, client: &Grant, what: Question) -> Answer {
    let at = chrono::Utc::now().timestamp();
    let until = at.saturating_add(i64::try_from(QUESTION_WAIT.as_secs()).unwrap_or(i64::MAX));
    let (id, receiver) = lock(&state.mcp.questions).add(client, what, at, until);
    state.emit_main("mcp-changed", json!({}));
    call_the_user(&state.app);
    let answer = wait(&state.mcp.questions, id, receiver, QUESTION_WAIT).await;
    if answer == Answer::Unanswered {
        state.emit_main("mcp-changed", json!({}));
    }
    answer
}

/// The question is gone when this returns.
async fn wait(
    questions: &Mutex<Questions>,
    id: u64,
    mut receiver: oneshot::Receiver<Answer>,
    limit: Duration,
) -> Answer {
    if let Ok(Ok(answer)) = tokio::time::timeout(limit, &mut receiver).await {
        return answer;
    }
    lock(questions).answer(id, Answer::Unanswered);
    // An answer of the user that came between the timeout and the lock wins.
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

/// The user's answer from the window; an unknown number is ignored.
pub(super) fn answered(state: &AppState, id: u64, allow: bool) {
    let answer = if allow { Answer::Allowed } else { Answer::Declined };
    if lock(&state.mcp.questions).answer(id, answer) {
        state.emit_main("mcp-changed", json!({}));
    }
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

    #[tokio::test]
    async fn an_answer_arrives_once() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = lock(&questions).add(&agent("c1", "Agent"), deleting(&["a"]), 10, 310);
        assert!(lock(&questions).answer(id, Answer::Allowed));
        assert!(!lock(&questions).answer(id, Answer::Declined));
        assert_eq!(
            wait(&questions, id, receiver, Duration::from_secs(60)).await,
            Answer::Allowed
        );
        assert!(lock(&questions).listed().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_number_is_ignored() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = lock(&questions).add(&agent("c1", "Agent"), deleting(&["a"]), 10, 310);
        assert!(!lock(&questions).answer(id + 1, Answer::Allowed));
        assert_eq!(lock(&questions).listed().len(), 1);
        assert!(lock(&questions).answer(id, Answer::Declined));
        assert_eq!(
            wait(&questions, id, receiver, Duration::from_secs(60)).await,
            Answer::Declined
        );
    }

    #[tokio::test]
    async fn a_question_nobody_answers_ends_unanswered_and_is_gone() {
        let questions = Mutex::new(Questions::default());
        let (id, receiver) = lock(&questions).add(&agent("c1", "Agent"), deleting(&["a"]), 10, 310);
        assert_eq!(
            wait(&questions, id, receiver, Duration::from_millis(10)).await,
            Answer::Unanswered
        );
        assert!(lock(&questions).listed().is_empty());
        assert!(!lock(&questions).answer(id, Answer::Allowed));
    }

    #[tokio::test]
    async fn the_end_of_the_server_ends_every_question_unanswered() {
        let questions = Mutex::new(Questions::default());
        let (first, one) = lock(&questions).add(&agent("c1", "A"), deleting(&["a"]), 10, 310);
        let (second, two) = lock(&questions).add(&agent("c2", "B"), deleting(&["b"]), 11, 311);
        assert!(lock(&questions).end(None, Answer::Unanswered));
        assert!(!lock(&questions).end(None, Answer::Unanswered));
        let wait_long = Duration::from_secs(60);
        assert_eq!(wait(&questions, first, one, wait_long).await, Answer::Unanswered);
        assert_eq!(wait(&questions, second, two, wait_long).await, Answer::Unanswered);
    }

    #[tokio::test]
    async fn a_revoked_client_loses_its_questions_as_declined_and_others_stay() {
        let questions = Mutex::new(Questions::default());
        let (first, one) = lock(&questions).add(&agent("c1", "A"), deleting(&["a"]), 10, 310);
        let (second, two) = lock(&questions).add(&agent("c2", "B"), deleting(&["b"]), 11, 311);
        let (third, three) = lock(&questions).add(&agent("c1", "A"), deleting(&["c"]), 12, 312);
        assert!(lock(&questions).end(Some("c1"), Answer::Declined));
        assert!(!lock(&questions).end(Some("c1"), Answer::Declined));
        let left: Vec<u64> = lock(&questions).listed().iter().map(|q| q.id).collect();
        assert_eq!(left, [second]);
        let wait_long = Duration::from_secs(60);
        assert_eq!(wait(&questions, first, one, wait_long).await, Answer::Declined);
        assert_eq!(wait(&questions, third, three, wait_long).await, Answer::Declined);
        assert!(lock(&questions).answer(second, Answer::Allowed));
        assert_eq!(wait(&questions, second, two, wait_long).await, Answer::Allowed);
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
        let Question::DeleteDrafts { count, subjects } = Question::delete_drafts(&rows);
        assert_eq!(count, 7);
        assert_eq!(subjects, ["S1", "S2", "S3", "S4", "S5"]);
    }
}
