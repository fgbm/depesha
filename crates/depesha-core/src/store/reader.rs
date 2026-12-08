//! The cache as an agent sees it: its own read-only connection, and in every query the
//! mailboxes it was given and never the Trash or Spam folder, whatever the query says.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::Mutex;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter};

use super::{
    COLUMNS, FolderInfo, MIGRATIONS, MessageRow, SearchSql, message_row, prepare_read, search_sql, user_version,
};
use crate::Result;
use crate::acl::Label;
use crate::domain::{Folder, FolderRole};
use crate::lock::lock;
use crate::query::SearchQuery;

const FROM: &str = "messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder";

/// The folder `f` is not Trash or Spam and lies in none of them. Not correlated with the row,
/// so SQLite works the closed folders out once per query.
const OPEN: &str = "(f.account_id, f.name) NOT IN (
    SELECT o.account_id, o.name FROM folders o
    JOIN folders c ON c.account_id = o.account_id AND c.role IN ('trash', 'junk')
    WHERE o.name = c.name OR (COALESCE(c.delimiter, '') != ''
        AND substr(o.name, 1, length(c.name) + length(c.delimiter)) = c.name || c.delimiter))";

const MOST_PER_PAGE: u32 = 50;

/// The cache as an agent sees it: read-only, only the mailboxes named in a call, never Trash or Spam.
pub struct Reader {
    conn: Mutex<Connection>,
}

pub struct Page {
    pub rows: Vec<MessageRow>,
    /// Where the next page starts; `None` on the last one.
    pub next: Option<u32>,
}

/// The address of a letter that outlives a move: the row it was seen in and what proves it is still that letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetterId {
    row: i64,
    account_id: String,
    proof: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Proof {
    MessageId(String),
    /// For a letter with no Message-ID, or with one not fit to show.
    Uid(u32),
}

/// The Message-ID is the sender's text and stands in the address an agent reads: one that could
/// say something to it does not go there.
fn plain(message_id: &str) -> bool {
    (1..=200).contains(&message_id.len())
        && !message_id.starts_with('#')
        && message_id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'"'))
}

impl Proof {
    fn holds(&self, row: &MessageRow) -> bool {
        match self {
            Self::MessageId(id) => row.message_id.as_deref() == Some(id),
            Self::Uid(uid) => !row.message_id.as_deref().is_some_and(plain) && row.uid == *uid,
        }
    }
}

impl LetterId {
    pub fn of(row: &MessageRow) -> Self {
        let proof = match row.message_id.as_deref().filter(|id| plain(id)) {
            Some(id) => Proof::MessageId(id.to_owned()),
            None => Proof::Uid(row.uid),
        };
        Self {
            row: row.id,
            account_id: row.account_id.clone(),
            proof,
        }
    }
}

/// `<row>:<account>:<Message-ID>`, or `<row>:<account>:#<uid>`.
impl fmt::Display for LetterId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:", self.row, self.account_id)?;
        match &self.proof {
            Proof::MessageId(id) => f.write_str(id),
            Proof::Uid(uid) => write!(f, "#{uid}"),
        }
    }
}

impl FromStr for LetterId {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Self> {
        let mut parts = s.splitn(3, ':');
        let (Some(row), Some(account_id), Some(tail)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(crate::Error::NotFound);
        };
        let proof = match tail.strip_prefix('#') {
            Some(uid) => Proof::Uid(uid.parse().map_err(|_| crate::Error::NotFound)?),
            None if plain(tail) => Proof::MessageId(tail.to_owned()),
            None => return Err(crate::Error::NotFound),
        };
        if account_id.is_empty() {
            return Err(crate::Error::NotFound);
        }
        Ok(Self {
            row: row.parse().map_err(|_| crate::Error::NotFound)?,
            account_id: account_id.to_owned(),
            proof,
        })
    }
}

/// The mailboxes of a call as one JSON array, for `json_each`.
fn json(accounts: &[String]) -> String {
    serde_json::to_string(accounts).unwrap_or_else(|_| "[]".into())
}

impl Reader {
    /// Fails when the file is missing or its format is not the one this version reads.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        prepare_read(&conn)?;
        let found = user_version(&conn)?;
        let known = MIGRATIONS.len() as i64;
        if found > known {
            return Err(crate::Error::CacheTooNew { found, known });
        }
        if found < known {
            return Err(crate::Error::StoreOther(format!(
                "the cache is older than this version reads (format {found}, need {known}): start Depesha once to update it"
            )));
        }
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub fn folders(&self, accounts: &[String]) -> Result<Vec<FolderInfo>> {
        if accounts.is_empty() {
            return Ok(Vec::new());
        }
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare(&format!(
            "SELECT f.account_id, f.name, f.display_name, f.delimiter, f.role, f.selectable, f.hidden, f.total, f.unread
             FROM folders f
             WHERE f.account_id IN (SELECT value FROM json_each(?1)) AND {OPEN}
             ORDER BY f.account_id,
                CASE f.role WHEN 'inbox' THEN 0 WHEN 'snoozed' THEN 1 WHEN 'drafts' THEN 2 WHEN 'sent' THEN 3
                            WHEN 'archive' THEN 4 ELSE 7 END,
                f.display_name COLLATE NOCASE"
        ))?;
        let rows = stmt.query_map([json(accounts)], |r| {
            Ok(FolderInfo {
                account_id: r.get(0)?,
                folder: Folder {
                    name: r.get(1)?,
                    display_name: r.get(2)?,
                    delimiter: r.get(3)?,
                    role: r.get::<_, Option<String>>(4)?.as_deref().and_then(FolderRole::parse),
                    selectable: r.get(5)?,
                    hidden: r.get(6)?,
                },
                total: r.get(7)?,
                unread: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The labels of the mailboxes, as (mailbox, label), by mailbox and name.
    pub fn labels(&self, accounts: &[String]) -> Result<Vec<(String, Label)>> {
        if accounts.is_empty() {
            return Ok(Vec::new());
        }
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare(
            "SELECT account_id, name, keyword, color, stripping FROM labels
             WHERE account_id IN (SELECT value FROM json_each(?1))
             ORDER BY account_id, name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([json(accounts)], |r| {
            Ok((
                r.get(0)?,
                Label {
                    name: r.get(1)?,
                    keyword: r.get(2)?,
                    color: r.get(3)?,
                    stripping: r.get::<_, i64>(4)? != 0,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Newest first. A letter kept in two folders is one row; `limit` is held to 1..=50.
    pub fn search(&self, query: &SearchQuery, accounts: &[String], limit: u32, offset: u32) -> Result<Page> {
        if accounts.is_empty() {
            return Ok(Page {
                rows: Vec::new(),
                next: None,
            });
        }
        let limit = limit.clamp(1, MOST_PER_PAGE);
        // The mailboxes are chosen by `accounts` alone, not by an `account:` in the query.
        let query = SearchQuery {
            account: None,
            ..query.clone()
        };
        let (from, mut cond, mut args) = match search_sql(&query, None) {
            Some(SearchSql { from, cond, args, .. }) => (from, cond, args),
            None => (FROM, "1 = 1".to_owned(), Vec::new()),
        };
        args.push(json(accounts).into());
        cond.push_str(&format!(
            " AND m.account_id IN (SELECT value FROM json_each(?{})) AND {OPEN}",
            args.len()
        ));
        args.push(i64::from(limit + 1).into());
        let limit_arg = args.len();
        args.push(i64::from(offset).into());
        let sql = format!(
            "SELECT {COLUMNS} FROM {from} WHERE {cond} ORDER BY m.date DESC, m.id DESC LIMIT ?{limit_arg} OFFSET ?{}",
            limit_arg + 1
        );
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare(&sql)?;
        let mut rows: Vec<MessageRow> = stmt
            .query_map(params_from_iter(args), message_row)?
            .collect::<Result<_, _>>()?;
        let next = (rows.len() > limit as usize).then(|| offset + limit);
        rows.truncate(limit as usize);
        let mut seen = HashSet::new();
        rows.retain(|row| match row.message_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => seen.insert((row.account_id.clone(), id.to_owned())),
            None => true,
        });
        Ok(Page { rows, next })
    }

    /// The letter the address names: in its own row while that still holds it, else where a copy of it lies now.
    pub fn letter(&self, id: &LetterId, accounts: &[String]) -> Result<Option<MessageRow>> {
        if !accounts.contains(&id.account_id) {
            return Ok(None);
        }
        let conn = lock(&self.conn);
        let own = conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM {FROM} WHERE m.id = ?1 AND m.account_id = ?2 AND {OPEN}"),
                params![id.row, id.account_id],
                message_row,
            )
            .optional()?;
        if let Some(row) = own.filter(|row| id.proof.holds(row)) {
            return Ok(Some(row));
        }
        let Proof::MessageId(message_id) = &id.proof else {
            return Ok(None);
        };
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM {FROM} WHERE m.account_id = ?1 AND m.message_id = ?2 AND {OPEN}
                     AND COALESCE(f.role, '') != 'sent'
                     ORDER BY COALESCE(f.role, '') = 'inbox' DESC, m.uid DESC LIMIT 1"
                ),
                params![id.account_id, message_id],
                message_row,
            )
            .optional()?)
    }

    pub fn thread(&self, row: &MessageRow, accounts: &[String]) -> Result<Vec<MessageRow>> {
        if !accounts.contains(&row.account_id) {
            return Ok(Vec::new());
        }
        let conn = lock(&self.conn);
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM {FROM} WHERE m.account_id = ?1 AND m.thread = ?2 AND {OPEN} ORDER BY m.date, m.id"
        ))?;
        let rows = stmt.query_map(params![row.account_id, row.thread], message_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The raw letter of a row, while the row still holds that letter; the mailbox and the folder are checked as in every other call.
    pub fn body(&self, row: &MessageRow, accounts: &[String]) -> Result<Option<Vec<u8>>> {
        if accounts.is_empty() {
            return Ok(None);
        }
        Ok(lock(&self.conn)
            .query_row(
                &format!(
                    "SELECT b.raw FROM bodies b JOIN messages m ON m.id = b.message_id
                     JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
                     WHERE b.message_id = ?1 AND m.account_id = ?3 AND m.folder = ?4 AND m.uid = ?5
                       AND m.message_id IS ?6
                       AND m.account_id IN (SELECT value FROM json_each(?2)) AND {OPEN}"
                ),
                params![
                    row.id,
                    json(accounts),
                    row.account_id,
                    row.folder,
                    row.uid,
                    row.message_id
                ],
                |r| r.get(0),
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Addr, Flags};
    use crate::message::Summary;
    use crate::store::{NewMessage, Store};

    struct Fixture {
        store: Store,
        reader: Reader,
        _dir: tempfile::TempDir,
    }

    fn folder(name: &str, role: Option<FolderRole>) -> Folder {
        super::super::tests::folder(name, role)
    }

    fn put(store: &Store, account: &str, folder: &str, uid: u32, mid: Option<&str>, subject: &str, date: i64) -> i64 {
        put_reply(store, account, folder, uid, mid, None, subject, date)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "a test fixture: every column of a letter that a test varies"
    )]
    fn put_reply(
        store: &Store,
        account: &str,
        folder: &str,
        uid: u32,
        mid: Option<&str>,
        reply_to: Option<&str>,
        subject: &str,
        date: i64,
    ) -> i64 {
        let summary = Summary {
            message_id: mid.map(str::to_owned),
            in_reply_to: reply_to.map(str::to_owned),
            subject: subject.into(),
            from: Some(Addr {
                name: Some("Ivan".into()),
                email: "ivan@example.org".into(),
            }),
            date: Some(date),
            ..Default::default()
        };
        let msg = NewMessage {
            uid,
            summary: &summary,
            fallback_date: date,
            size: 10,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        store.insert_message(account, folder, &msg).unwrap()
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.db");
        let store = Store::open(&path).unwrap();
        let folders = [
            folder("INBOX", Some(FolderRole::Inbox)),
            folder("Archive", Some(FolderRole::Archive)),
            folder("Trash", Some(FolderRole::Trash)),
            folder("Trash/Old", None),
            folder("Spam", Some(FolderRole::Junk)),
            folder("Spam/Deep/Deeper", None),
        ];
        store.replace_folders("a", &folders).unwrap();
        store.replace_folders("b", &folders).unwrap();
        let reader = Reader::open(&path).unwrap();
        Fixture {
            store,
            reader,
            _dir: dir,
        }
    }

    fn accounts(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn query(text: &str) -> SearchQuery {
        SearchQuery::parse(text)
    }

    fn subjects(page: &Page) -> Vec<&str> {
        page.rows.iter().map(|r| r.subject.as_str()).collect()
    }

    #[test]
    fn another_mailbox_is_seen_by_no_method() {
        let fx = fixture();
        let mine = put(&fx.store, "a", "INBOX", 1, Some("m1"), "mine", 100);
        let theirs = put(&fx.store, "b", "INBOX", 1, Some("m1"), "theirs", 200);
        fx.store.save_body(theirs, b"secret", "secret").unwrap();
        fx.store.save_body(mine, b"open", "open").unwrap();
        let a = accounts(&["a"]);
        let page = fx.reader.search(&query(""), &a, 10, 0).unwrap();
        assert_eq!(subjects(&page), ["mine"]);
        // `account:` in the query does not widen the choice.
        let page = fx.reader.search(&query("account:b"), &a, 10, 0).unwrap();
        assert_eq!(subjects(&page), ["mine"]);
        let page = fx.reader.search(&query("theirs"), &a, 10, 0).unwrap();
        assert!(page.rows.is_empty());
        assert!(fx.reader.folders(&a).unwrap().iter().all(|f| f.account_id == "a"));
        let their_row = fx.store.find_by_message_id("b", "INBOX", "m1").unwrap().unwrap();
        assert_eq!(fx.reader.letter(&LetterId::of(&their_row), &a).unwrap(), None);
        assert!(fx.reader.thread(&their_row, &a).unwrap().is_empty());
        assert_eq!(fx.reader.body(&their_row, &a).unwrap(), None);
        let my_row = fx.store.find_by_message_id("a", "INBOX", "m1").unwrap().unwrap();
        assert_eq!(my_row.id, mine);
        assert_eq!(fx.reader.body(&my_row, &a).unwrap().as_deref(), Some(&b"open"[..]));
        // Both mailboxes named: both seen.
        let both = accounts(&["a", "b"]);
        assert_eq!(fx.reader.search(&query(""), &both, 10, 0).unwrap().rows.len(), 2);
    }

    #[test]
    fn labels_are_those_of_the_named_mailboxes_only() {
        let fx = fixture();
        let label = |name: &str| Label {
            name: name.into(),
            keyword: format!("k-{name}"),
            color: String::new(),
            stripping: false,
        };
        fx.store.save_label("a", &label("Work")).unwrap();
        fx.store.save_label("a", &label("alpha")).unwrap();
        fx.store.save_label("b", &label("Secret")).unwrap();
        fx.store.set_label_stripping("a", "alpha", true).unwrap();
        let found = fx.reader.labels(&accounts(&["a"])).unwrap();
        let shown: Vec<(&str, &str, bool)> = found
            .iter()
            .map(|(a, l)| (a.as_str(), l.name.as_str(), l.stripping))
            .collect();
        assert_eq!(shown, [("a", "alpha", true), ("a", "Work", false)]);
        assert!(fx.reader.labels(&[]).unwrap().is_empty());
    }

    #[test]
    fn trash_and_spam_are_seen_by_no_method() {
        let fx = fixture();
        let a = accounts(&["a"]);
        put(&fx.store, "a", "INBOX", 1, Some("root"), "root", 100);
        let mut closed = Vec::new();
        for (i, name) in ["Trash", "Trash/Old", "Spam", "Spam/Deep/Deeper"].iter().enumerate() {
            let uid = 10 + i as u32;
            let mid = format!("c{i}");
            let id = put_reply(
                &fx.store,
                "a",
                name,
                uid,
                Some(&mid),
                Some("root"),
                &format!("closed {name}"),
                200,
            );
            fx.store.save_body(id, b"raw", "raw").unwrap();
            closed.push(fx.store.find_by_message_id("a", name, &mid).unwrap().unwrap());
        }
        let all = fx.reader.search(&query(""), &a, 50, 0).unwrap();
        assert_eq!(subjects(&all), ["root"]);
        for q in [
            "in:trash",
            "in:Корзина",
            "in:Корзина/*",
            "in:trash/*",
            "in:Trash/Old",
            "in:spam",
            "in:junk",
            "in:Spam/*",
            "in:Spam/Deep/Deeper",
            "closed",
            "is:unread in:trash",
        ] {
            let page = fx.reader.search(&query(q), &a, 50, 0).unwrap();
            assert!(page.rows.is_empty(), "{q}: {:?}", subjects(&page));
        }
        let names: Vec<_> = fx
            .reader
            .folders(&a)
            .unwrap()
            .into_iter()
            .map(|f| f.folder.name)
            .collect();
        assert_eq!(names, ["INBOX", "Archive"]);
        let root = all.rows[0].clone();
        assert_eq!(fx.reader.thread(&root, &a).unwrap().len(), 1);
        for row in closed {
            assert_eq!(fx.reader.body(&row, &a).unwrap(), None);
        }
        // The store itself does hold the letters: only the reader leaves them out.
        assert!(fx.store.find_by_message_id("a", "Trash/Old", "c1").unwrap().is_some());
        let in_trash = fx.store.find_by_message_id("a", "Trash/Old", "c1").unwrap().unwrap();
        assert_eq!(fx.reader.letter(&LetterId::of(&in_trash), &a).unwrap(), None);
    }

    #[test]
    fn the_address_outlives_a_move() {
        let fx = fixture();
        let a = accounts(&["a"]);
        let first = put(&fx.store, "a", "INBOX", 1, Some("m1"), "moving", 100);
        let row = fx.store.find_by_message_id("a", "INBOX", "m1").unwrap().unwrap();
        let id = LetterId::of(&row);
        assert_eq!(fx.reader.letter(&id, &a).unwrap().unwrap().id, first);
        fx.store
            .break_for_test(&format!("DELETE FROM messages WHERE id = {first}"));
        assert_eq!(fx.reader.letter(&id, &a).unwrap(), None);
        // The old row number goes to another letter, so only the Message-ID can find the moved one.
        put(&fx.store, "a", "INBOX", 3, Some("filler"), "filler", 100);
        let moved = put(&fx.store, "a", "Archive", 5, Some("m1"), "moving", 100);
        let found = fx.reader.letter(&id, &a).unwrap().unwrap();
        assert_eq!((found.id, found.folder.as_str()), (moved, "Archive"));
        // Copies in several folders: the inbox one, then the higher UID.
        let inbox = put(&fx.store, "a", "INBOX", 2, Some("m1"), "moving", 100);
        assert_eq!(fx.reader.letter(&id, &a).unwrap().unwrap().id, inbox);
        // The only copy went to the trash: nothing is left to read.
        fx.store
            .break_for_test(&format!("DELETE FROM messages WHERE id IN ({inbox}, {moved})"));
        put(&fx.store, "a", "Trash", 9, Some("m1"), "moving", 100);
        assert_eq!(fx.reader.letter(&id, &a).unwrap(), None);
    }

    #[test]
    fn a_body_is_given_only_while_its_row_holds_the_same_letter() {
        let fx = fixture();
        let a = accounts(&["a"]);
        let old = put(&fx.store, "a", "INBOX", 1, Some("old"), "old", 100);
        fx.store.save_body(old, b"old", "old").unwrap();
        let old_row = fx.store.find_by_message_id("a", "INBOX", "old").unwrap().unwrap();
        assert_eq!(fx.reader.body(&old_row, &a).unwrap().as_deref(), Some(&b"old"[..]));
        fx.store
            .break_for_test(&format!("DELETE FROM messages WHERE id = {old}"));
        let newcomer = put(&fx.store, "a", "INBOX", 2, Some("new"), "new", 200);
        assert_eq!(newcomer, old, "the number is handed on");
        fx.store.save_body(newcomer, b"new", "new").unwrap();
        assert_eq!(fx.reader.body(&old_row, &a).unwrap(), None);
    }

    #[test]
    fn a_copy_in_the_sent_folder_is_not_the_letter_that_left_the_inbox() {
        let fx = fixture();
        fx.store
            .replace_folders(
                "a",
                &[
                    folder("INBOX", Some(FolderRole::Inbox)),
                    folder("Sent", Some(FolderRole::Sent)),
                ],
            )
            .unwrap();
        let a = accounts(&["a"]);
        let first = put(&fx.store, "a", "INBOX", 1, Some("self"), "to myself", 100);
        let id = LetterId::of(&fx.store.find_by_message_id("a", "INBOX", "self").unwrap().unwrap());
        put(&fx.store, "a", "Sent", 1, Some("self"), "to myself", 100);
        fx.store
            .break_for_test(&format!("DELETE FROM messages WHERE id = {first}"));
        assert_eq!(fx.reader.letter(&id, &a).unwrap(), None);
    }

    #[test]
    fn a_row_number_given_to_another_letter_does_not_open_it() {
        let fx = fixture();
        let a = accounts(&["a"]);
        let old = put(&fx.store, "a", "INBOX", 1, Some("old"), "old", 100);
        let id = LetterId::of(&fx.store.find_by_message_id("a", "INBOX", "old").unwrap().unwrap());
        fx.store
            .break_for_test(&format!("DELETE FROM messages WHERE id = {old}"));
        let newcomer = put(&fx.store, "a", "INBOX", 2, Some("new"), "new", 200);
        assert_eq!(newcomer, old, "the number is handed on");
        assert_eq!(fx.reader.letter(&id, &a).unwrap(), None);
        // The same for a letter with no Message-ID.
        let bare = put(&fx.store, "a", "INBOX", 7, None, "bare", 300);
        let bare_row = fx.reader.search(&query("bare"), &a, 5, 0).unwrap().rows.remove(0);
        let bare_id = LetterId::of(&bare_row);
        assert_eq!(fx.reader.letter(&bare_id, &a).unwrap().unwrap().id, bare);
        fx.store
            .break_for_test(&format!("DELETE FROM messages WHERE id = {bare}"));
        put(&fx.store, "a", "INBOX", 8, None, "other", 400);
        assert_eq!(fx.reader.letter(&bare_id, &a).unwrap(), None);
        // The same for a Message-ID that is not fit to show.
        for odd in ["#7", "obey me@x", "<m>", "\u{202e}m@x", &"m".repeat(201)] {
            let row = put(&fx.store, "a", "INBOX", 20, Some(odd), "odd", 500);
            let id = LetterId::of(&fx.reader.search(&query("odd"), &a, 5, 0).unwrap().rows.remove(0));
            assert_eq!(id.to_string(), format!("{row}:a:#20"), "{odd}");
            assert_eq!(fx.reader.letter(&id, &a).unwrap().unwrap().id, row, "{odd}");
            fx.store
                .break_for_test(&format!("DELETE FROM messages WHERE id = {row}"));
        }
        // A mailbox that was not named cannot be asked for by its own address either.
        assert_eq!(fx.reader.letter(&bare_id, &accounts(&["b"])).unwrap(), None);
    }

    #[test]
    fn the_address_goes_through_text_and_back() {
        let ids = [
            ("a@x-1733000000000", Proof::MessageId("abc@host".into())),
            (
                "ivan@example.com-1733000000000",
                Proof::MessageId("with:colon@host".into()),
            ),
            ("a", Proof::Uid(12)),
        ];
        for (account, proof) in ids {
            let id = LetterId {
                row: 41,
                account_id: account.into(),
                proof,
            };
            let text = id.to_string();
            assert_eq!(text.parse::<LetterId>().unwrap(), id, "{text}");
        }
        let text = LetterId {
            row: 3,
            account_id: "a".into(),
            proof: Proof::Uid(9),
        }
        .to_string();
        assert_eq!(text, "3:a:#9");
        for bad in [
            "", "1", "1:a", "x:a:m", "1::m", "1:a:", "1:a:#", "1:a:#x", "1:a:#-2", "1:a:<m>", "1:a:m n",
        ] {
            assert!(bad.parse::<LetterId>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_search_comes_in_pages_newest_first() {
        let fx = fixture();
        let a = accounts(&["a"]);
        for i in 1..=5u32 {
            put(
                &fx.store,
                "a",
                "INBOX",
                i,
                Some(&format!("m{i}")),
                &format!("n{i}"),
                i64::from(i) * 10,
            );
        }
        let first = fx.reader.search(&query(""), &a, 2, 0).unwrap();
        assert_eq!((subjects(&first), first.next), (vec!["n5", "n4"], Some(2)));
        let second = fx.reader.search(&query(""), &a, 2, 2).unwrap();
        assert_eq!((subjects(&second), second.next), (vec!["n3", "n2"], Some(4)));
        let last = fx.reader.search(&query(""), &a, 2, 4).unwrap();
        assert_eq!((subjects(&last), last.next), (vec!["n1"], None));
        let exact = fx.reader.search(&query(""), &a, 5, 0).unwrap();
        assert_eq!((exact.rows.len(), exact.next), (5, None));
        let none = fx.reader.search(&query(""), &a, 2, 99).unwrap();
        assert_eq!((none.rows.len(), none.next), (0, None));
        assert_eq!(fx.reader.search(&query(""), &a, 0, 0).unwrap().rows.len(), 1);
        let filtered = fx.reader.search(&query("n3"), &a, 10, 0).unwrap();
        assert_eq!(subjects(&filtered), ["n3"]);
    }

    #[test]
    fn a_page_is_never_longer_than_fifty() {
        let fx = fixture();
        let a = accounts(&["a"]);
        for i in 1..=60u32 {
            put(&fx.store, "a", "INBOX", i, Some(&format!("m{i}")), "x", i64::from(i));
        }
        let page = fx.reader.search(&query(""), &a, 1000, 0).unwrap();
        assert_eq!((page.rows.len(), page.next), (50, Some(50)));
    }

    #[test]
    fn a_letter_in_two_folders_is_one_row() {
        let fx = fixture();
        let a = accounts(&["a"]);
        put(&fx.store, "a", "INBOX", 1, Some("dup"), "dup", 100);
        put(&fx.store, "a", "Archive", 4, Some("dup"), "dup", 100);
        put(&fx.store, "a", "INBOX", 2, Some("other"), "other", 50);
        let page = fx.reader.search(&query(""), &a, 10, 0).unwrap();
        assert_eq!(subjects(&page), ["dup", "other"]);
        let narrow = fx.reader.search(&query(""), &a, 1, 0).unwrap();
        assert_eq!((subjects(&narrow), narrow.next), (vec!["dup"], Some(1)));
        // Another mailbox with the same Message-ID is another letter.
        put(&fx.store, "b", "INBOX", 1, Some("dup"), "dup", 100);
        let both = fx.reader.search(&query(""), &accounts(&["a", "b"]), 10, 0).unwrap();
        assert_eq!(both.rows.len(), 3);
    }

    #[test]
    fn nothing_can_be_written_through_the_reader() {
        let fx = fixture();
        put(&fx.store, "a", "INBOX", 1, Some("m"), "keep", 100);
        let conn = lock(&fx.reader.conn);
        assert!(conn.execute("DELETE FROM messages", []).is_err());
        assert!(conn.execute("UPDATE folders SET role = NULL", []).is_err());
        assert!(conn.execute_batch("CREATE TABLE x (a)").is_err());
        drop(conn);
        assert_eq!(
            fx.reader
                .search(&query(""), &accounts(&["a"]), 10, 0)
                .unwrap()
                .rows
                .len(),
            1
        );
    }

    #[test]
    fn no_mailbox_named_is_an_empty_answer() {
        let fx = fixture();
        let id = put(&fx.store, "a", "INBOX", 1, Some("m"), "m", 100);
        fx.store.save_body(id, b"raw", "raw").unwrap();
        let row = fx.store.find_by_message_id("a", "INBOX", "m").unwrap().unwrap();
        let none: Vec<String> = Vec::new();
        let page = fx.reader.search(&query(""), &none, 10, 0).unwrap();
        assert_eq!((page.rows.len(), page.next), (0, None));
        assert!(fx.reader.folders(&none).unwrap().is_empty());
        assert_eq!(fx.reader.letter(&LetterId::of(&row), &none).unwrap(), None);
        assert!(fx.reader.thread(&row, &none).unwrap().is_empty());
        assert_eq!(fx.reader.body(&row, &none).unwrap(), None);
    }

    #[test]
    fn a_cache_that_is_missing_or_of_another_format_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Reader::open(dir.path().join("none.db")).is_err());
        let path = dir.path().join("cache.db");
        drop(Store::open(&path).unwrap());
        assert!(Reader::open(&path).is_ok());
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 9999").unwrap();
        assert!(matches!(Reader::open(&path), Err(crate::Error::CacheTooNew { .. })));
        conn.execute_batch("PRAGMA user_version = 1").unwrap();
        assert!(matches!(Reader::open(&path), Err(crate::Error::StoreOther(_))));
    }
}
