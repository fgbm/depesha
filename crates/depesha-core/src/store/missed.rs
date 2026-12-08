//! Letters a folder holds on the server that did not come when asked for: the pass goes on
//! without them, and `sync` asks for each again.

use std::collections::HashSet;

use rusqlite::{Connection, params};

use super::{Store, json_list};
use crate::Result;

/// How many tries come one pass after another.
const PROMPT_TRIES: u32 = 3;
/// The pause after the prompt tries, in seconds; it doubles with each next one.
const PAUSE: i64 = 15 * 60;
const PAUSE_MAX: i64 = 24 * 60 * 60;

/// 31: the letters that did not come. `next_try` is in unix seconds, 0 is the next pass.
pub(super) fn v31_missed_letters(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS missed_letters (
             account_id TEXT NOT NULL,
             folder     TEXT NOT NULL,
             uid        INTEGER NOT NULL,
             tries      INTEGER NOT NULL DEFAULT 0,
             next_try   INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (account_id, folder, uid),
             FOREIGN KEY (account_id, folder) REFERENCES folders (account_id, name) ON DELETE CASCADE
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

pub(super) fn clear_folder(conn: &Connection, account_id: &str, folder: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM missed_letters WHERE account_id = ?1 AND folder = ?2",
        params![account_id, folder],
    )?;
    Ok(())
}

pub(super) fn miss(tx: &Connection, account_id: &str, folder: &str, uid: u32, now: i64) -> Result<()> {
    let tries: u32 = tx.query_row(
        "INSERT INTO missed_letters (account_id, folder, uid, tries) VALUES (?1, ?2, ?3, 1)
         ON CONFLICT (account_id, folder, uid) DO UPDATE SET tries = tries + 1
         RETURNING tries",
        params![account_id, folder, uid],
        |r| r.get(0),
    )?;
    let next_try = match tries.checked_sub(PROMPT_TRIES) {
        None => 0,
        Some(doublings) => now + (PAUSE << doublings.min(16)).min(PAUSE_MAX),
    };
    tx.execute(
        "UPDATE missed_letters SET next_try = ?4 WHERE account_id = ?1 AND folder = ?2 AND uid = ?3",
        params![account_id, folder, uid, next_try],
    )?;
    Ok(())
}

pub(super) fn settle(conn: &Connection, account_id: &str, folder: &str, uid: u32) -> Result<()> {
    conn.execute(
        "DELETE FROM missed_letters WHERE account_id = ?1 AND folder = ?2 AND uid = ?3",
        params![account_id, folder, uid],
    )?;
    Ok(())
}

impl Store {
    /// The UIDs of a folder that did not come, due or not.
    pub fn missed_letters(&self, account_id: &str, folder: &str) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare_cached("SELECT uid FROM missed_letters WHERE account_id = ?1 AND folder = ?2 ORDER BY uid")?;
        let uids = stmt.query_map(params![account_id, folder], |r| r.get(0))?;
        Ok(uids.collect::<rusqlite::Result<_>>()?)
    }

    /// Those to ask for again at `now`, the least tried first: a letter that fails every time
    /// must not stand before the others.
    pub(crate) fn missed_due(
        &self,
        account_id: &str,
        folder: &str,
        now: i64,
        except: &HashSet<u32>,
    ) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT uid FROM missed_letters WHERE account_id = ?1 AND folder = ?2 AND next_try <= ?3
             ORDER BY tries, uid",
        )?;
        let uids = stmt.query_map(params![account_id, folder, now], |r| r.get(0))?;
        let uids = uids.collect::<rusqlite::Result<Vec<u32>>>()?;
        Ok(uids.into_iter().filter(|u| !except.contains(u)).collect())
    }

    /// Letters one of which spoiled the answer to all: each is to be asked for alone.
    pub(crate) fn suspect_letters(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO missed_letters (account_id, folder, uid) SELECT ?1, ?2, value FROM json_each(?3)",
            params![account_id, folder, json_list(uids)],
        )?;
        Ok(())
    }

    /// Asked for alone at `now`, a letter did not come.
    pub(crate) fn miss_letter(&self, account_id: &str, folder: &str, uid: u32, now: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        miss(&tx, account_id, folder, uid, now)?;
        tx.commit()?;
        Ok(())
    }

    /// The letter came, or is gone from the server.
    pub(crate) fn settle_letter(&self, account_id: &str, folder: &str, uid: u32) -> Result<()> {
        settle(&self.conn(), account_id, folder, uid)
    }

    pub(crate) fn settle_letters(&self, account_id: &str, folder: &str) -> Result<()> {
        clear_folder(&self.conn(), account_id, folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Folder;

    const HOUR: i64 = 60 * 60;

    fn folders(names: &[&str]) -> Vec<Folder> {
        names
            .iter()
            .map(|name| Folder {
                name: (*name).into(),
                display_name: (*name).into(),
                delimiter: None,
                role: None,
                selectable: true,
                hidden: false,
            })
            .collect()
    }

    fn cache() -> Store {
        let store = Store::open_in_memory().unwrap();
        store.replace_folders("a", &folders(&["INBOX", "Work"])).unwrap();
        store
    }

    fn due(store: &Store, now: i64) -> Vec<u32> {
        store.missed_due("a", "INBOX", now, &HashSet::new()).unwrap()
    }

    #[test]
    fn the_first_tries_are_prompt_and_the_next_spread_out_to_a_day() {
        let store = cache();
        let mut now = 1_000_000;
        for _ in 1..PROMPT_TRIES {
            store.miss_letter("a", "INBOX", 7, now).unwrap();
            assert_eq!(due(&store, now), [7]);
        }
        let mut pause = HOUR / 4;
        for _ in 0..80 {
            store.miss_letter("a", "INBOX", 7, now).unwrap();
            assert_eq!(due(&store, now + pause - 1), [0; 0]);
            assert_eq!(due(&store, now + pause), [7]);
            now += pause;
            pause = (pause * 2).min(24 * HOUR);
        }
    }

    #[test]
    fn the_least_tried_letter_is_asked_for_first() {
        let store = cache();
        store.miss_letter("a", "INBOX", 1, 0).unwrap();
        store.suspect_letters("a", "INBOX", &[1, 2, 3]).unwrap();
        assert_eq!(due(&store, 0), [2, 3, 1]);
        assert_eq!(store.missed_due("a", "INBOX", 0, &HashSet::from([2])).unwrap(), [3, 1]);
    }

    #[test]
    fn a_letter_not_given_goes_with_its_folder() {
        let store = cache();
        let fill = || {
            store.suspect_letters("a", "INBOX", &[1, 2]).unwrap();
            store.suspect_letters("a", "Work", &[1]).unwrap();
        };
        let left = || ["INBOX", "Work"].map(|f| store.missed_letters("a", f).unwrap().len());
        fill();
        store.settle_letter("a", "INBOX", 1).unwrap();
        assert_eq!(left(), [1, 1]);
        store.clear_folder("a", "INBOX").unwrap();
        assert_eq!(left(), [0, 1]);
        fill();
        store.drop_folders("a", &["Work".to_owned()]).unwrap();
        assert_eq!(left(), [2, 0]);
        // Renamed on the server.
        store.replace_folders("a", &folders(&["Inbox"])).unwrap();
        assert_eq!(left(), [0, 0]);
    }

    #[test]
    fn a_cache_of_the_previous_version_gets_the_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            super::super::migrate(&mut conn, &super::super::MIGRATIONS[..30]).unwrap();
            conn.execute_batch(
                "INSERT INTO folders (account_id, name, display_name, selectable, uidvalidity, last_uid)
                     VALUES ('a', 'INBOX', 'INBOX', 1, 7, 9);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 9));
        store.miss_letter("a", "INBOX", 3, 0).unwrap();
        assert_eq!(store.missed_letters("a", "INBOX").unwrap(), [3]);
    }
}
