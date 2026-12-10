//! The meeting a cached letter invites to or cancels, by the meeting's `UID`, which of the two it
//! does and the version (`SEQUENCE`) it is about: the calendar answers a meeting through the letter
//! that brought it, and knows a meeting as cancelled by its newest letter. The table, its `cancels`
//! and its `sequence` are made at open, as `snippets` is, so `user_version` does not move and an
//! older Depesha still opens the cache. Bodies that an older Depesha saves behind the backfill's
//! cursor get no row, or one read as an invitation of version 0, until they are saved again.
//!
//! A row goes with its letter: the foreign key cascades.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use super::{add_column, json_list};
use crate::Result;
use crate::calendar::Method;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meeting_uids (
    message_id INTEGER PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
    uid        TEXT NOT NULL,
    cancels    INTEGER NOT NULL DEFAULT 0,
    sequence   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS meeting_uids_by_uid ON meeting_uids (uid);";

// The backfill's mark in `backfills`. The rows 0.9.0 wrote under its mark `meeting_uids` do not
// say which letter cancels nor its version, so the backfill runs once more under a name of its own.
const BACKFILL: &str = "meeting_methods";
const BACKFILL_0_9_0: &str = "meeting_uids";

pub(super) fn schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    // The table of 0.9.0 has neither.
    add_column(conn, "meeting_uids", "cancels", "INTEGER NOT NULL DEFAULT 0")?;
    add_column(conn, "meeting_uids", "sequence", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

/// What a letter with a calendar has in its bytes, in any case: the types and the file name
/// `calendar::calendar_part` knows a calendar by. A letter with none of them is not parsed. Missed
/// are an `.ics` name that RFC 2047 encodes under a generic type and, by the backfill's `LIKE`
/// only, a body with a NUL byte before the mark: that one gets its row when it is saved again.
/// Both come by IMAP, where the grid cannot answer anyway.
const MARKS: [&str; 3] = ["text/calendar", "application/ics", ".ics"];

fn may_hold_calendar(raw: &[u8]) -> bool {
    MARKS
        .iter()
        .any(|mark| raw.windows(mark.len()).any(|w| w.eq_ignore_ascii_case(mark.as_bytes())))
}

/// The row of a letter about a meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct About {
    pub(super) uid: String,
    pub(super) cancels: bool,
    pub(super) sequence: u32,
}

/// The meeting or series the letter invites to or cancels. A reply carries the same `UID` and is
/// left out: the reader's own answer in Sent would otherwise stand for the meeting. So is a letter
/// about one occurrence of a series: the grid would answer only that occurrence from the card of
/// any other.
pub(super) fn uid_of(raw: &[u8]) -> Option<About> {
    if !may_hold_calendar(raw) {
        return None;
    }
    let (method, meeting) = crate::calendar::series(raw)?;
    if !matches!(method, Method::Request | Method::Cancel) {
        return None;
    }
    Some(About {
        uid: meeting.uid?,
        cancels: method == Method::Cancel,
        sequence: meeting.sequence,
    })
}

/// Keeps the meeting of a letter, or drops the row of a letter with none. A letter gone meanwhile
/// gets no row.
pub(super) fn save(conn: &Connection, id: i64, meeting: Option<&About>) -> Result<()> {
    match meeting {
        Some(about) => conn.execute(
            "INSERT OR REPLACE INTO meeting_uids (message_id, uid, cancels, sequence)
             SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM messages WHERE id = ?1)",
            params![id, about.uid, about.cancels, about.sequence],
        )?,
        None => conn.execute("DELETE FROM meeting_uids WHERE message_id = ?1", [id])?,
    };
    Ok(())
}

/// The letter of the mailbox that brought the meeting, as `(id, Message-ID)`: the newest such
/// letter, and of its copies the one in the inbox. An answered invitation may be put away while an
/// older version stays in the inbox, so the date goes first. A letter in Sent or Drafts is the
/// reader's own forward, and one without a Message-ID cannot be answered through the queue.
pub(super) fn letter(conn: &Connection, account_id: &str, uid: &str) -> Result<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT m.id, m.message_id FROM meeting_uids u JOIN messages m ON m.id = u.message_id
             WHERE u.uid = ?2 AND m.account_id = ?1 AND m.message_id IS NOT NULL
               AND m.folder NOT IN
                   (SELECT name FROM folders WHERE account_id = ?1 AND role IN ('sent', 'drafts'))
             ORDER BY MAX(m.date) OVER (PARTITION BY m.message_id) DESC, m.message_id,
                      m.folder IN (SELECT name FROM folders WHERE account_id = ?1 AND role = 'inbox') DESC,
                      m.id DESC
             LIMIT 1",
            params![account_id, uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Of the meetings `uids`, those whose newest letter received in the mailbox cancels them, with that
/// letter's `SEQUENCE`. Trash and the archive count. Sent holds the organizer's own copy of a
/// cancellation to one attendee, and drafts and junk are no word of the organizer, so they do not.
/// Of two letters at one moment the invitation stands: a meeting shown as cancelled by mistake is
/// missed, one shown as held by mistake costs only a look.
pub(super) fn cancelled(conn: &Connection, account_id: &str, uids: &[&str]) -> Result<HashMap<String, u32>> {
    let mut stmt = conn.prepare_cached(
        "SELECT uid, sequence FROM (
             SELECT u.uid, u.cancels, u.sequence,
                    ROW_NUMBER() OVER (PARTITION BY u.uid ORDER BY m.date DESC, u.cancels, m.id DESC) AS newest
             FROM meeting_uids u JOIN messages m ON m.id = u.message_id
             WHERE u.uid IN (SELECT value FROM json_each(?2)) AND m.account_id = ?1
               AND m.folder NOT IN
                   (SELECT name FROM folders WHERE account_id = ?1 AND role IN ('sent', 'drafts', 'junk'))
         )
         WHERE newest = 1 AND cancels",
    )?;
    let rows = stmt.query_map(params![account_id, json_list(uids)], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Where the backfill of the bodies cached before the table stopped, by body id; none when it is
/// done. The mark is a row of `backfills`, not `user_version`.
pub(super) fn backfill_cursor(conn: &Connection) -> Result<Option<i64>> {
    let (cursor, done): (i64, bool) = conn
        .query_row("SELECT cursor, done FROM backfills WHERE name = ?1", [BACKFILL], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .unwrap_or((0, false));
    Ok((!done).then_some(cursor))
}

/// The next `limit` bodies after `cursor`, with the bytes of only those that may hold a calendar.
pub(super) fn backfill_round(conn: &Connection, cursor: i64, limit: u32) -> Result<Vec<(i64, Option<Vec<u8>>)>> {
    // `LIKE` ignores the case of ASCII letters, as `may_hold_calendar` does.
    let marks = MARKS
        .map(|mark| format!("CAST(raw AS TEXT) LIKE '%{mark}%'"))
        .join(" OR ");
    let mut stmt = conn.prepare(&format!(
        "SELECT message_id, CASE WHEN {marks} THEN raw END FROM bodies
         WHERE message_id > ?1 ORDER BY message_id LIMIT ?2"
    ))?;
    let rows = stmt.query_map(params![cursor, limit], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The mark of 0.9.0 is set done from the first round on: this backfill reads every body anyway,
/// and a 0.9.0 opening the cache in the middle would run its own and write its rows again without
/// `cancels` and `sequence`.
pub(super) fn backfill_mark(conn: &Connection, cursor: i64, done: bool) -> Result<()> {
    let mut mark = conn.prepare_cached("INSERT OR REPLACE INTO backfills (name, cursor, done) VALUES (?1, ?2, ?3)")?;
    mark.execute(params![BACKFILL, cursor, done])?;
    mark.execute(params![BACKFILL_0_9_0, cursor, true])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rusqlite::params;

    use crate::domain::{Flags, Folder, FolderRole};
    use crate::message::Summary;
    use crate::store::{NewMessage, Store};

    fn folder(name: &str, role: FolderRole) -> Folder {
        Folder {
            name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role: Some(role),
            selectable: true,
            hidden: false,
        }
    }

    fn folders(store: &Store, account: &str) {
        store
            .replace_folders(
                account,
                &[
                    folder("INBOX", FolderRole::Inbox),
                    folder("Archive", FolderRole::Archive),
                    folder("Sent", FolderRole::Sent),
                    folder("Drafts", FolderRole::Drafts),
                    folder("Junk", FolderRole::Junk),
                    folder("Trash", FolderRole::Trash),
                ],
            )
            .unwrap();
    }

    /// A letter of `account` in `folder`, without its body.
    fn letter(store: &Store, account: &str, folder: &str, uid: u32, message_id: &str, date: i64) -> i64 {
        let summary = Summary {
            message_id: Some(message_id.to_owned()),
            subject: "Встреча".into(),
            date: Some(date),
            ..Default::default()
        };
        store
            .insert_message(
                account,
                folder,
                &NewMessage {
                    uid,
                    summary: &summary,
                    fallback_date: date,
                    size: 1,
                    flags: Flags::default(),
                    keywords: Vec::new(),
                },
            )
            .unwrap()
    }

    /// A letter whose calendar is one of its alternative forms, as Exchange sends an invitation.
    fn calendar_letter_of(method: &str, events: &str) -> Vec<u8> {
        format!(
            "From: boss@example.org\r\nTo: me@example.org\r\nSubject: Встреча\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\r\nПриходите.\r\n--b\r\n\
             Content-Type: text/calendar; charset=utf-8; method={method}\r\n\r\n\
             BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:{method}\r\n{events}END:VCALENDAR\r\n--b--\r\n"
        )
        .into_bytes()
    }

    /// A `VEVENT` of the meeting `uid`, with `lines` such as its `RRULE` or `RECURRENCE-ID`.
    fn event(uid: &str, lines: &str) -> String {
        format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\n{lines}SUMMARY:Встреча\r\n\
             DTSTART:20261210T090000Z\r\nDTEND:20261210T100000Z\r\nEND:VEVENT\r\n"
        )
    }

    const SERIES: &str = "RRULE:FREQ=WEEKLY\r\n";
    const OCCURRENCE: &str = "RECURRENCE-ID:20261217T090000Z\r\n";

    fn calendar_letter(method: &str, uid: &str) -> Vec<u8> {
        calendar_letter_of(method, &event(uid, ""))
    }

    fn plain_letter() -> Vec<u8> {
        b"From: a@example.org\r\nTo: b@example.org\r\nSubject: Hi\r\n\r\nNo meeting here.\r\n".to_vec()
    }

    fn indexed(store: &Store, id: i64) -> Option<String> {
        store
            .conn()
            .query_row("SELECT uid FROM meeting_uids WHERE message_id = ?1", [id], |r| r.get(0))
            .ok()
    }

    /// A body put into the cache as a version before the index did: no row is made for it.
    fn old_body(store: &Store, id: i64, raw: &[u8]) {
        store
            .conn()
            .execute("INSERT INTO bodies (message_id, raw) VALUES (?1, ?2)", params![id, raw])
            .unwrap();
    }

    #[test]
    fn a_body_with_an_invitation_is_indexed() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        assert_eq!(indexed(&store, id).as_deref(), Some("meet@x"));
    }

    #[test]
    fn a_body_without_one_is_not_indexed() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store.save_body(id, &plain_letter(), "No meeting here.").unwrap();
        assert_eq!(indexed(&store, id), None);
    }

    /// The reader's own answer carries the meeting's `UID` too, and lands in Sent after the
    /// invitation: it must not stand for the meeting.
    #[test]
    fn an_answer_to_an_invitation_is_not_indexed_but_a_cancellation_is() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let reply = letter(&store, "a", "Sent", 1, "r@x", 2_000);
        store.save_body(reply, &calendar_letter("REPLY", "meet@x"), "").unwrap();
        assert_eq!(indexed(&store, reply), None);
        let cancel = letter(&store, "a", "INBOX", 2, "c@x", 3_000);
        store
            .save_body(cancel, &calendar_letter("CANCEL", "meet@x"), "")
            .unwrap();
        assert_eq!(indexed(&store, cancel).as_deref(), Some("meet@x"));
    }

    #[test]
    fn saving_a_body_again_replaces_the_row() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store.save_body(id, &calendar_letter("REQUEST", "one@x"), "").unwrap();
        store.save_body(id, &calendar_letter("REQUEST", "two@x"), "").unwrap();
        assert_eq!(indexed(&store, id).as_deref(), Some("two@x"));
        store.save_body(id, &plain_letter(), "").unwrap();
        assert_eq!(indexed(&store, id), None, "a body with no meeting drops the row");
    }

    #[test]
    fn a_deleted_letter_takes_its_row() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        assert_eq!(indexed(&store, id).as_deref(), Some("meet@x"));
        store.remove_uids("a", "INBOX", &[1]).unwrap();
        let left: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM meeting_uids", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "no orphan row is left");
    }

    /// Bodies cached before the index get it from the backfill, a round at a time; once done, the
    /// mark stops it, and a body saved the old way after that is not read.
    #[test]
    fn bodies_cached_before_the_index_get_it_once() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let first = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        let plain = letter(&store, "a", "INBOX", 2, "m2@x", 2_000);
        let second = letter(&store, "a", "Archive", 3, "m3@x", 3_000);
        old_body(&store, first, &calendar_letter("REQUEST", "one@x"));
        old_body(&store, plain, &plain_letter());
        old_body(&store, second, &calendar_letter("REQUEST", "two@x"));
        assert_eq!(store.backfill_meeting_uids(2).unwrap(), (1, false));
        assert_eq!(store.backfill_meeting_uids(2).unwrap(), (1, true));
        assert_eq!(indexed(&store, first).as_deref(), Some("one@x"));
        assert_eq!(indexed(&store, second).as_deref(), Some("two@x"));
        assert_eq!(indexed(&store, plain), None);

        let late = letter(&store, "a", "INBOX", 4, "m4@x", 4_000);
        old_body(&store, late, &calendar_letter("REQUEST", "late@x"));
        assert_eq!(store.backfill_meeting_uids(2).unwrap(), (0, true), "done once");
        assert_eq!(indexed(&store, late), None);
    }

    /// The backfill reads the bytes only of a body that names a calendar; another is not parsed.
    #[test]
    fn the_backfill_does_not_read_a_body_without_a_calendar() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let plain = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        let invite = letter(&store, "a", "INBOX", 2, "m2@x", 2_000);
        let shouting = letter(&store, "a", "INBOX", 3, "m3@x", 3_000);
        old_body(&store, plain, &plain_letter());
        old_body(&store, invite, &calendar_letter("REQUEST", "one@x"));
        let upper = String::from_utf8(calendar_letter("REQUEST", "two@x"))
            .unwrap()
            .replace("text/calendar", "TEXT/CALENDAR");
        old_body(&store, shouting, upper.as_bytes());
        let round = super::backfill_round(&store.read(), 0, 10).unwrap();
        let read: Vec<(i64, bool)> = round.iter().map(|(id, raw)| (*id, raw.is_some())).collect();
        assert_eq!(read, [(plain, false), (invite, true), (shouting, true)]);
    }

    #[test]
    fn the_inbox_copy_wins_over_another_folder() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let inbox = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        let archive = letter(&store, "a", "Archive", 1, "m1@x", 1_000);
        for id in [inbox, archive] {
            store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        }
        assert_eq!(
            store.meeting_letter("a", "meet@x").unwrap(),
            Some((inbox, "m1@x".to_owned()))
        );
    }

    /// An answered invitation may be put away while an older version stays in the inbox: the
    /// newest letter stands for the meeting wherever it is.
    #[test]
    fn the_newest_letter_of_a_meeting_wins() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let older = letter(&store, "a", "INBOX", 1, "v0@x", 1_000);
        let newer = letter(&store, "a", "Archive", 1, "v1@x", 2_000);
        for id in [older, newer] {
            store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        }
        assert_eq!(
            store.meeting_letter("a", "meet@x").unwrap(),
            Some((newer, "v1@x".to_owned()))
        );
    }

    #[test]
    fn a_letter_of_another_mailbox_is_not_returned() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        folders(&store, "b");
        let id = letter(&store, "b", "INBOX", 1, "m1@x", 1_000);
        store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        assert_eq!(store.meeting_letter("a", "meet@x").unwrap(), None);
        assert_eq!(
            store.meeting_letter("b", "meet@x").unwrap(),
            Some((id, "m1@x".to_owned()))
        );
    }

    #[test]
    fn an_unknown_meeting_has_no_letter() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        assert!(store.meeting_letter("a", "meet@x").unwrap().is_some());
        assert_eq!(store.meeting_letter("a", "other@x").unwrap(), None);
    }

    /// A forwarded invitation in Sent is newer than the one received, and is the reader's own.
    #[test]
    fn a_forward_in_sent_is_not_the_letter() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let received = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        let forward = letter(&store, "a", "Sent", 1, "fwd@x", 2_000);
        for id in [received, forward] {
            store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
        }
        assert_eq!(
            store.meeting_letter("a", "meet@x").unwrap(),
            Some((received, "m1@x".to_owned()))
        );
    }

    #[test]
    fn a_draft_and_a_letter_without_a_message_id_are_not_returned() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let draft = letter(&store, "a", "Drafts", 1, "d@x", 2_000);
        let bare = letter(&store, "a", "INBOX", 1, "b@x", 3_000);
        store
            .conn()
            .execute("UPDATE messages SET message_id = NULL WHERE id = ?1", [bare])
            .unwrap();
        for id in [draft, bare] {
            store.save_body(id, &calendar_letter("REQUEST", "meet@x"), "").unwrap();
            assert_eq!(indexed(&store, id).as_deref(), Some("meet@x"));
        }
        assert_eq!(store.meeting_letter("a", "meet@x").unwrap(), None);
    }

    #[test]
    fn a_row_for_a_letter_gone_is_not_written() {
        let store = Store::open_in_memory().unwrap();
        let about = super::About {
            uid: "meet@x".to_owned(),
            cancels: false,
            sequence: 0,
        };
        super::save(&store.conn(), 404, Some(&about)).unwrap();
        assert_eq!(indexed(&store, 404), None);
    }

    /// A letter of `account` in `folder` about the meeting `meeting`, with its body.
    fn about(store: &Store, account: &str, folder: &str, uid: u32, date: i64, method: &str, meeting: &str) -> i64 {
        let id = letter(store, account, folder, uid, &format!("{method}-{uid}-{folder}@x"), date);
        store.save_body(id, &calendar_letter(method, meeting), "").unwrap();
        id
    }

    fn cancelled(store: &Store, account: &str, uids: &[&str]) -> Vec<String> {
        let mut found: Vec<String> = store.cancelled_meetings(account, uids).unwrap().into_keys().collect();
        found.sort();
        found
    }

    fn cancels(store: &Store, id: i64) -> Option<bool> {
        store
            .conn()
            .query_row("SELECT cancels FROM meeting_uids WHERE message_id = ?1", [id], |r| {
                r.get(0)
            })
            .ok()
    }

    #[test]
    fn a_cancellation_after_the_invitation_cancels_the_meeting() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
        let cancel = about(&store, "a", "Archive", 1, 2_000, "CANCEL", "meet@x");
        assert_eq!(cancels(&store, cancel), Some(true));
        assert_eq!(cancelled(&store, "a", &["meet@x"]), ["meet@x"]);
    }

    /// The organizer may invite again after a cancellation.
    #[test]
    fn an_invitation_after_the_cancellation_brings_the_meeting_back() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        about(&store, "a", "INBOX", 1, 1_000, "CANCEL", "meet@x");
        let request = about(&store, "a", "INBOX", 2, 2_000, "REQUEST", "meet@x");
        assert_eq!(cancels(&store, request), Some(false));
        assert!(cancelled(&store, "a", &["meet@x"]).is_empty());
    }

    #[test]
    fn a_cancellation_in_another_mailbox_or_none_cancels_nothing() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        folders(&store, "b");
        about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
        about(&store, "b", "INBOX", 1, 2_000, "CANCEL", "meet@x");
        assert!(cancelled(&store, "a", &["meet@x", "unknown@x"]).is_empty());
        assert_eq!(cancelled(&store, "b", &["meet@x"]), ["meet@x"]);
        assert!(cancelled(&store, "a", &[]).is_empty());
    }

    #[test]
    fn of_two_letters_at_one_moment_the_invitation_stands() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        about(&store, "a", "INBOX", 2, 1_000, "CANCEL", "meet@x");
        about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
        assert!(cancelled(&store, "a", &["meet@x"]).is_empty());
    }

    /// A re-invitation after the cancellation has a larger `SEQUENCE`: the caller weighs it against
    /// the meeting the server holds.
    #[test]
    fn a_cancellation_comes_with_its_version() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let request = letter(&store, "a", "INBOX", 1, "r@x", 1_000);
        let cancel = letter(&store, "a", "INBOX", 2, "c@x", 2_000);
        store
            .save_body(
                request,
                &calendar_letter_of("REQUEST", &event("meet@x", "SEQUENCE:2\r\n")),
                "",
            )
            .unwrap();
        store
            .save_body(
                cancel,
                &calendar_letter_of("CANCEL", &event("meet@x", "SEQUENCE:3\r\n")),
                "",
            )
            .unwrap();
        assert_eq!(
            store.cancelled_meetings("a", &["meet@x"]).unwrap(),
            HashMap::from([("meet@x".to_owned(), 3)])
        );
    }

    /// The backfill keeps the version of what it reads.
    #[test]
    fn the_backfill_reads_the_version() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        old_body(
            &store,
            id,
            &calendar_letter_of("CANCEL", &event("meet@x", "SEQUENCE:4\r\n")),
        );
        assert_eq!(store.backfill_meeting_uids(10).unwrap(), (1, true));
        assert_eq!(
            store.cancelled_meetings("a", &["meet@x"]).unwrap(),
            HashMap::from([("meet@x".to_owned(), 4)])
        );
    }

    /// The organizer's own copy of a cancellation to one attendee lands in Sent; a draft and junk
    /// are no word of the organizer.
    #[test]
    fn a_cancellation_in_sent_drafts_or_junk_does_not_cancel() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
        for (uid, folder) in [(1, "Sent"), (2, "Drafts"), (3, "Junk")] {
            about(&store, "a", folder, uid, 2_000 + i64::from(uid), "CANCEL", "meet@x");
        }
        assert!(cancelled(&store, "a", &["meet@x"]).is_empty());
    }

    /// A cancellation put away to Trash or the archive was still received.
    #[test]
    fn a_cancellation_in_trash_cancels() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
        about(&store, "a", "Trash", 1, 2_000, "CANCEL", "meet@x");
        assert_eq!(cancelled(&store, "a", &["meet@x"]), ["meet@x"]);
    }

    /// 0.9.0 saves a body with `INSERT OR REPLACE` of the two columns it knows.
    #[test]
    fn a_row_written_by_0_9_0_neither_cancels_nor_has_a_version() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store
            .conn()
            .execute(
                "INSERT OR REPLACE INTO meeting_uids (message_id, uid) VALUES (?1, ?2)",
                params![id, "meet@x"],
            )
            .unwrap();
        let row: (bool, u32) = store
            .conn()
            .query_row(
                "SELECT cancels, sequence FROM meeting_uids WHERE message_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(row, (false, 0));
    }

    /// A 0.9.0 opened in the middle of the backfill would write its rows again without `cancels`.
    #[test]
    fn the_0_9_0_mark_is_done_after_the_first_round() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        for uid in 1..=3 {
            let id = letter(&store, "a", "INBOX", uid, &format!("m{uid}@x"), 1_000);
            old_body(&store, id, &calendar_letter("CANCEL", "meet@x"));
        }
        assert_eq!(store.backfill_meeting_uids(2).unwrap(), (2, false));
        let old_done: bool = store
            .conn()
            .query_row("SELECT done FROM backfills WHERE name = 'meeting_uids'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(old_done);
    }

    #[test]
    fn a_cancelled_occurrence_does_not_cancel_the_series() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let series = letter(&store, "a", "INBOX", 1, "s@x", 1_000);
        let cancel = letter(&store, "a", "INBOX", 2, "c@x", 2_000);
        store
            .save_body(series, &calendar_letter_of("REQUEST", &event("meet@x", SERIES)), "")
            .unwrap();
        store
            .save_body(cancel, &calendar_letter_of("CANCEL", &event("meet@x", OCCURRENCE)), "")
            .unwrap();
        assert!(cancelled(&store, "a", &["meet@x"]).is_empty());
    }

    /// The table as Depesha 0.9.0 left it: no `cancels`, its rows written, its backfill done.
    fn as_in_0_9_0(store: &Store, rows: &[(i64, &str)]) {
        let conn = store.conn();
        conn.execute_batch(
            "DROP TABLE meeting_uids;
             CREATE TABLE meeting_uids (
                 message_id INTEGER PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
                 uid        TEXT NOT NULL
             );
             CREATE INDEX meeting_uids_by_uid ON meeting_uids (uid);
             DELETE FROM backfills;
             INSERT INTO backfills (name, cursor, done) VALUES ('meeting_uids', 0, 1);",
        )
        .unwrap();
        for (id, uid) in rows {
            conn.execute(
                "INSERT INTO meeting_uids (message_id, uid) VALUES (?1, ?2)",
                params![id, uid],
            )
            .unwrap();
        }
    }

    #[test]
    fn a_cache_of_0_9_0_gains_the_column_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let (request, cancel) = {
            let store = Store::open(&path).unwrap();
            folders(&store, "a");
            let request = about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
            let cancel = about(&store, "a", "INBOX", 2, 2_000, "CANCEL", "meet@x");
            as_in_0_9_0(&store, &[(request, "meet@x"), (cancel, "meet@x")]);
            (request, cancel)
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(indexed(&store, request).as_deref(), Some("meet@x"));
        assert_eq!(indexed(&store, cancel).as_deref(), Some("meet@x"));
        assert_eq!(cancels(&store, cancel), Some(false), "not known before the backfill");
        drop(store);
        assert!(Store::open(&path).is_ok(), "the column is added once");
    }

    /// The rows 0.9.0 made do not say which letter cancels: the backfill reads them again, once.
    #[test]
    fn the_backfill_tells_the_cancellations_of_rows_made_before_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let cancel = {
            let store = Store::open(&path).unwrap();
            folders(&store, "a");
            let request = about(&store, "a", "INBOX", 1, 1_000, "REQUEST", "meet@x");
            let cancel = about(&store, "a", "INBOX", 2, 2_000, "CANCEL", "meet@x");
            as_in_0_9_0(&store, &[(request, "meet@x"), (cancel, "meet@x")]);
            cancel
        };
        let store = Store::open(&path).unwrap();
        assert!(cancelled(&store, "a", &["meet@x"]).is_empty());
        assert_eq!(store.backfill_meeting_uids(10).unwrap(), (2, true));
        assert_eq!(cancels(&store, cancel), Some(true));
        assert_eq!(cancelled(&store, "a", &["meet@x"]), ["meet@x"]);
        assert_eq!(store.backfill_meeting_uids(10).unwrap(), (0, true), "done once");
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.backfill_meeting_uids(10).unwrap(),
            (0, true),
            "done after a restart"
        );
    }

    /// 0.9.0 opening the cache later would run its own backfill and write rows without `cancels`.
    #[test]
    fn a_finished_backfill_keeps_0_9_0_from_running_its_own() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        old_body(&store, id, &calendar_letter("CANCEL", "meet@x"));
        assert_eq!(store.backfill_meeting_uids(10).unwrap(), (1, true));
        let old_done: bool = store
            .conn()
            .query_row("SELECT done FROM backfills WHERE name = 'meeting_uids'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(old_done);
    }

    /// The backfill's `LIKE` and `may_hold_calendar` know the same marks, in any case.
    #[test]
    fn the_backfill_prefilter_knows_each_mark_in_any_case() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let mut expected = Vec::new();
        let mut uid = 0;
        for mark in super::MARKS {
            let mixed: String = mark
                .chars()
                .enumerate()
                .map(|(at, c)| if at % 2 == 0 { c.to_ascii_uppercase() } else { c })
                .collect();
            for spelled in [mark.to_owned(), mark.to_ascii_uppercase(), mixed] {
                uid += 1;
                let raw = format!("Subject: x\r\n\r\nSee {spelled} here.\r\n");
                assert!(super::may_hold_calendar(raw.as_bytes()), "{spelled}");
                let id = letter(&store, "a", "INBOX", uid, &format!("m{uid}@x"), 1_000);
                old_body(&store, id, raw.as_bytes());
                expected.push((id, true));
            }
        }
        assert!(!super::may_hold_calendar(&plain_letter()));
        let plain = letter(&store, "a", "INBOX", uid + 1, "plain@x", 1_000);
        old_body(&store, plain, &plain_letter());
        expected.push((plain, false));
        let round = super::backfill_round(&store.read(), 0, 100).unwrap();
        let read: Vec<(i64, bool)> = round.iter().map(|(id, raw)| (*id, raw.is_some())).collect();
        assert_eq!(read, expected);
    }

    /// A letter about one occurrence of a series carries the series' `UID`: answered through it,
    /// the grid would answer only that occurrence from the card of any other.
    #[test]
    fn an_invitation_to_one_occurrence_is_not_indexed() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        store
            .save_body(id, &calendar_letter_of("REQUEST", &event("meet@x", OCCURRENCE)), "")
            .unwrap();
        assert_eq!(indexed(&store, id), None);
    }

    #[test]
    fn a_cancelled_occurrence_does_not_hide_the_series() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let series = letter(&store, "a", "INBOX", 1, "s@x", 1_000);
        let cancel = letter(&store, "a", "INBOX", 2, "c@x", 2_000);
        store
            .save_body(series, &calendar_letter_of("REQUEST", &event("meet@x", SERIES)), "")
            .unwrap();
        store
            .save_body(cancel, &calendar_letter_of("CANCEL", &event("meet@x", OCCURRENCE)), "")
            .unwrap();
        assert_eq!(
            store.meeting_letter("a", "meet@x").unwrap(),
            Some((series, "s@x".to_owned()))
        );
    }

    /// A file may list a moved occurrence before its series.
    #[test]
    fn a_series_with_a_moved_occurrence_is_indexed_by_the_series() {
        let store = Store::open_in_memory().unwrap();
        folders(&store, "a");
        let id = letter(&store, "a", "INBOX", 1, "m1@x", 1_000);
        let events = event("meet@x", OCCURRENCE) + &event("meet@x", SERIES);
        store
            .save_body(id, &calendar_letter_of("REQUEST", &events), "")
            .unwrap();
        assert_eq!(indexed(&store, id).as_deref(), Some("meet@x"));
    }
}
