//! What the reader answered to a meeting invitation, kept by the letter's Message-ID so that
//! the answer follows the letter between folders. `meeting_answers` holds answers that were
//! sent, `meeting_pending` those chosen and not sent yet. The tables are made at open, outside
//! the numbered migrations: `user_version` does not move.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::calendar::Answer;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meeting_answers (
    account_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    answer     TEXT NOT NULL,
    at         INTEGER NOT NULL,
    PRIMARY KEY (account_id, message_id)
);
CREATE TABLE IF NOT EXISTS meeting_pending (
    account_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    answer     TEXT NOT NULL,
    due        INTEGER NOT NULL,
    sending    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, message_id)
);";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAnswer {
    pub account_id: String,
    pub message_id: String,
    pub answer: Answer,
    pub due: i64,
}

pub(super) fn schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

fn word(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "accepted",
        Answer::Tentative => "tentative",
        Answer::Declined => "declined",
    }
}

pub(super) fn answer_of(word: &str) -> Option<Answer> {
    match word {
        "accepted" => Some(Answer::Accepted),
        "tentative" => Some(Answer::Tentative),
        "declined" => Some(Answer::Declined),
        _ => None,
    }
}

/// Keeps a sent answer; a later one to the same letter replaces it.
fn remember(conn: &Connection, account_id: &str, message_id: &str, answer: Answer, at: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO meeting_answers (account_id, message_id, answer, at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, message_id) DO UPDATE SET answer = excluded.answer, at = excluded.at",
        params![account_id, message_id, word(answer), at],
    )?;
    Ok(())
}

/// Queues an answer; false, and nothing changed, when the one queued is being sent.
pub(super) fn queue(conn: &Connection, account_id: &str, message_id: &str, answer: Answer, due: i64) -> Result<bool> {
    let changed = conn.execute(
        "INSERT INTO meeting_pending (account_id, message_id, answer, due) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, message_id) DO UPDATE SET answer = excluded.answer, due = excluded.due
         WHERE sending = 0",
        params![account_id, message_id, word(answer), due],
    )?;
    Ok(changed > 0)
}

/// Takes a queued answer back; false when none is queued or it is already being sent.
pub(super) fn cancel(conn: &Connection, account_id: &str, message_id: &str) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM meeting_pending WHERE account_id = ?1 AND message_id = ?2 AND sending = 0",
        params![account_id, message_id],
    )?;
    Ok(changed > 0)
}

fn list(conn: &Connection, sql: &str) -> Result<Vec<PendingAnswer>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        let word: String = r.get(2)?;
        Ok((r.get(0)?, r.get(1)?, word, r.get(3)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (account_id, message_id, word, due) = row?;
        if let Some(answer) = answer_of(&word) {
            out.push(PendingAnswer {
                account_id,
                message_id,
                answer,
                due,
            });
        }
    }
    Ok(out)
}

/// Answers not being sent, the earliest due first.
pub(super) fn waiting(conn: &Connection) -> Result<Vec<PendingAnswer>> {
    list(
        conn,
        "SELECT account_id, message_id, answer, due FROM meeting_pending WHERE sending = 0 ORDER BY due, rowid",
    )
}

/// Answers that have not left, being sent or not.
pub(super) fn unsent(conn: &Connection) -> Result<Vec<PendingAnswer>> {
    list(
        conn,
        "SELECT account_id, message_id, answer, due FROM meeting_pending ORDER BY due, rowid",
    )
}

/// Marks a queued answer as being sent; false when it is gone or already taken.
pub(super) fn claim(conn: &Connection, account_id: &str, message_id: &str) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE meeting_pending SET sending = 1 WHERE account_id = ?1 AND message_id = ?2 AND sending = 0",
        params![account_id, message_id],
    )?;
    Ok(changed > 0)
}

/// The answer left: it is the one remembered now, and nothing waits any more.
pub(super) fn sent(conn: &mut Connection, account_id: &str, message_id: &str, answer: Answer, at: i64) -> Result<()> {
    let tx = conn.transaction()?;
    remember(&tx, account_id, message_id, answer, at)?;
    tx.execute(
        "DELETE FROM meeting_pending WHERE account_id = ?1 AND message_id = ?2",
        params![account_id, message_id],
    )?;
    tx.commit()?;
    Ok(())
}

/// The answer due at `due` did not leave: the previous one stands again. False when it is not
/// there any more; a later answer to the same letter may be in its place.
pub(super) fn failed(conn: &Connection, account_id: &str, message_id: &str, due: i64) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM meeting_pending WHERE account_id = ?1 AND message_id = ?2 AND due = ?3 AND sending = 1",
        params![account_id, message_id, due],
    )?;
    Ok(changed > 0)
}

/// Takes out the answers a quit cut short: whether the organizer got them cannot be known.
pub(super) fn take_interrupted(conn: &Connection) -> Result<Vec<PendingAnswer>> {
    list(
        conn,
        "DELETE FROM meeting_pending WHERE sending = 1 RETURNING account_id, message_id, answer, due",
    )
}

pub(super) fn forget(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute("DELETE FROM meeting_answers WHERE account_id = ?1", [account_id])?;
    conn.execute("DELETE FROM meeting_pending WHERE account_id = ?1", [account_id])?;
    Ok(())
}

/// The answer that stands: the queued one, else the sent one.
pub(super) fn of(conn: &Connection, account_id: &str, message_id: &str) -> Result<Option<Answer>> {
    let word: Option<String> = conn
        .query_row(
            "SELECT COALESCE(
                 (SELECT answer FROM meeting_pending WHERE account_id = ?1 AND message_id = ?2),
                 (SELECT answer FROM meeting_answers WHERE account_id = ?1 AND message_id = ?2))",
            params![account_id, message_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(word.as_deref().and_then(answer_of))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn an_answer_is_remembered_and_the_last_one_stands() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.meeting_answer("a", "<m@x>").unwrap(), None);
        store.meeting_answer_sent("a", "<m@x>", Answer::Tentative, 10).unwrap();
        assert_eq!(store.meeting_answer("a", "<m@x>").unwrap(), Some(Answer::Tentative));
        store.meeting_answer_sent("a", "<m@x>", Answer::Declined, 20).unwrap();
        assert_eq!(store.meeting_answer("a", "<m@x>").unwrap(), Some(Answer::Declined));
        assert_eq!(store.meeting_answer("b", "<m@x>").unwrap(), None);
    }

    #[test]
    fn a_queued_answer_stands_over_the_sent_one_and_cancelling_brings_it_back() {
        let store = Store::open_in_memory().unwrap();
        store.meeting_answer_sent("a", "m", Answer::Accepted, 1).unwrap();
        assert!(store.queue_meeting_answer("a", "m", Answer::Declined, 50).unwrap());
        assert_eq!(store.meeting_answer("a", "m").unwrap(), Some(Answer::Declined));
        assert!(store.cancel_meeting_answer("a", "m").unwrap());
        assert_eq!(store.meeting_answer("a", "m").unwrap(), Some(Answer::Accepted));
        assert!(
            !store.cancel_meeting_answer("a", "m").unwrap(),
            "nothing left to cancel"
        );
    }

    #[test]
    fn queueing_again_replaces_the_answer_and_the_time() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.queue_meeting_answer("a", "m", Answer::Accepted, 10).unwrap());
        assert!(store.queue_meeting_answer("a", "m", Answer::Tentative, 30).unwrap());
        let waiting = store.waiting_meeting_answers().unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!((waiting[0].answer, waiting[0].due), (Answer::Tentative, 30));
    }

    #[test]
    fn an_answer_being_sent_is_neither_replaced_nor_cancelled_nor_listed() {
        let store = Store::open_in_memory().unwrap();
        store.queue_meeting_answer("a", "m", Answer::Accepted, 10).unwrap();
        assert!(store.claim_meeting_answer("a", "m").unwrap());
        assert!(!store.claim_meeting_answer("a", "m").unwrap(), "taken once");
        assert!(!store.queue_meeting_answer("a", "m", Answer::Declined, 99).unwrap());
        assert!(!store.cancel_meeting_answer("a", "m").unwrap());
        assert!(store.waiting_meeting_answers().unwrap().is_empty());
        assert_eq!(store.meeting_answer("a", "m").unwrap(), Some(Answer::Accepted));
        assert!(!store.claim_meeting_answer("a", "none").unwrap());
    }

    #[test]
    fn waiting_answers_come_earliest_first() {
        let store = Store::open_in_memory().unwrap();
        store.queue_meeting_answer("a", "late", Answer::Accepted, 30).unwrap();
        store.queue_meeting_answer("a", "early", Answer::Accepted, 10).unwrap();
        let due: Vec<_> = store
            .waiting_meeting_answers()
            .unwrap()
            .into_iter()
            .map(|p| p.due)
            .collect();
        assert_eq!(due, [10, 30]);
    }

    #[test]
    fn a_sent_answer_is_remembered_and_stops_waiting() {
        let store = Store::open_in_memory().unwrap();
        store.queue_meeting_answer("a", "m", Answer::Declined, 10).unwrap();
        store.claim_meeting_answer("a", "m").unwrap();
        store.meeting_answer_sent("a", "m", Answer::Declined, 11).unwrap();
        assert!(store.waiting_meeting_answers().unwrap().is_empty());
        assert!(
            store.queue_meeting_answer("a", "m", Answer::Accepted, 20).unwrap(),
            "free again"
        );
        store.claim_meeting_answer("a", "m").unwrap();
        assert!(!store.meeting_answer_failed("a", "m", 10).unwrap(), "that one left");
        assert_eq!(
            store.meeting_answer("a", "m").unwrap(),
            Some(Answer::Accepted),
            "the one queued since is still there"
        );
    }

    #[test]
    fn a_failed_answer_brings_the_previous_one_back() {
        let store = Store::open_in_memory().unwrap();
        store.meeting_answer_sent("a", "m", Answer::Accepted, 1).unwrap();
        store.queue_meeting_answer("a", "m", Answer::Declined, 10).unwrap();
        store.claim_meeting_answer("a", "m").unwrap();
        assert!(store.meeting_answer_failed("a", "m", 10).unwrap());
        assert_eq!(store.meeting_answer("a", "m").unwrap(), Some(Answer::Accepted));
    }

    #[test]
    fn only_answers_cut_short_are_taken_out_at_start() {
        let store = Store::open_in_memory().unwrap();
        store.queue_meeting_answer("a", "cut", Answer::Accepted, 10).unwrap();
        store.claim_meeting_answer("a", "cut").unwrap();
        store.queue_meeting_answer("a", "kept", Answer::Accepted, 10).unwrap();
        assert_eq!(
            store.unsent_meeting_answers().unwrap().len(),
            2,
            "a quit asks about both"
        );
        let cut = store.take_interrupted_meeting_answers().unwrap();
        assert_eq!(cut.iter().map(|p| p.message_id.as_str()).collect::<Vec<_>>(), ["cut"]);
        assert!(
            store.take_interrupted_meeting_answers().unwrap().is_empty(),
            "told once"
        );
        assert_eq!(store.meeting_answer("a", "cut").unwrap(), None);
        assert_eq!(store.meeting_answer("a", "kept").unwrap(), Some(Answer::Accepted));
    }

    #[test]
    fn forgetting_a_mailbox_forgets_its_answers() {
        let store = Store::open_in_memory().unwrap();
        for account in ["a", "b"] {
            store
                .meeting_answer_sent(account, "<m@x>", Answer::Accepted, 10)
                .unwrap();
            store
                .queue_meeting_answer(account, "<n@x>", Answer::Declined, 10)
                .unwrap();
        }
        store.forget_account("a").unwrap();
        assert_eq!(store.meeting_answer("a", "<m@x>").unwrap(), None);
        assert_eq!(store.meeting_answer("a", "<n@x>").unwrap(), None);
        assert_eq!(store.meeting_answer("b", "<m@x>").unwrap(), Some(Answer::Accepted));
        assert_eq!(store.waiting_meeting_answers().unwrap().len(), 1);
    }
}
