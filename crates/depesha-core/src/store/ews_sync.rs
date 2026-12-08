//! How far the sync of an Exchange folder has got: its `SyncState`, and the letters listed there
//! that the server did not give.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use super::{ModSeqMark, Store, add_column, json_list, missed};
use crate::Result;

/// 34: `sync_state` is the server's, empty before the first; `sync_ready` says the cached window
/// agreed with the server after the state was given; `listed_at` is when the folder was last
/// listed, in unix seconds.
pub(super) fn v34_ews_sync_state(conn: &Connection) -> Result<()> {
    add_column(conn, "ews_folders", "sync_state", "TEXT NOT NULL DEFAULT ''")?;
    add_column(conn, "ews_folders", "sync_ready", "INTEGER NOT NULL DEFAULT 0")?;
    add_column(conn, "ews_folders", "listed_at", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EwsSync {
    pub state: String,
    /// The changes since `state` are all the cache lacks.
    pub ready: bool,
    pub listed_at: i64,
}

/// Not a mod-sequence: Exchange has none, and any but 0 says the folder owes no listing.
const LISTED: ModSeqMark = ModSeqMark {
    modseq: 1,
    exists: 0,
    uid_next: 0,
};

impl Store {
    pub(crate) fn ews_sync(&self, account_id: &str, name: &str) -> Result<EwsSync> {
        let sync = self
            .conn()
            .query_row(
                "SELECT sync_state, sync_ready, listed_at FROM ews_folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, name],
                |r| {
                    Ok(EwsSync {
                        state: r.get(0)?,
                        ready: r.get(1)?,
                        listed_at: r.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(sync.unwrap_or_default())
    }

    pub(crate) fn ews_set_sync_state(&self, account_id: &str, name: &str, state: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE ews_folders SET sync_state = ?3 WHERE account_id = ?1 AND name = ?2",
            params![account_id, name, state],
        )?;
        Ok(())
    }

    pub(crate) fn ews_forget_sync(&self, account_id: &str, name: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE ews_folders SET sync_state = '', sync_ready = 0 WHERE account_id = ?1 AND name = ?2",
            params![account_id, name],
        )?;
        Ok(())
    }

    /// Whether the folder is to be listed though the server has no change to tell of: a flag
    /// changed here was refused or never confirmed, or the window has grown.
    pub(crate) fn ews_listing_due(&self, account_id: &str, folder: &str) -> Result<bool> {
        Ok(self.modseq_mark(account_id, folder)?.modseq == 0)
    }

    /// Ends a listing that started with `begin_flags_reconcile`. `ready`: see `EwsSync`.
    pub(crate) fn ews_listed(&self, account_id: &str, folder: &str, ready: bool, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE ews_folders SET sync_ready = ?3, listed_at = ?4 WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder, ready, now],
        )?;
        // Last: a listing whose outcome was not kept is taken again.
        self.set_modseq_mark(account_id, folder, LISTED)
    }

    /// Moves the window into the past. What it now takes in may lack letters and hold outdated
    /// ones (a letter of the same second, one cached by a search), so a listing is owed.
    pub(crate) fn ews_grow_window(&self, account_id: &str, folder: &str, window_date: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE ews_folders SET window_date = ?3 WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder, window_date],
        )?;
        tx.execute(
            "UPDATE folders SET highest_modseq = 0 WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The UIDs of those of `item_ids` that have one.
    pub(crate) fn ews_uids_of(
        &self,
        account_id: &str,
        folder: &str,
        item_ids: &[&str],
    ) -> Result<HashMap<String, u32>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT e.item_id, e.uid FROM json_each(?3) j
             CROSS JOIN ews_items e ON e.account_id = ?1 AND e.folder = ?2 AND e.item_id = j.value",
        )?;
        let rows = stmt.query_map(params![account_id, folder, json_list(item_ids)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// For an item that left the folder and came back: the server knows it by another id now.
    pub(crate) fn ews_set_item_id(&self, account_id: &str, folder: &str, uid: u32, item_id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE ews_items SET item_id = ?4 WHERE account_id = ?1 AND folder = ?2 AND uid = ?3",
            params![account_id, folder, uid, item_id],
        )?;
        Ok(())
    }

    /// The highest UID an item of the folder has: a pass broken off leaves it above `last_uid`.
    pub(crate) fn ews_max_uid(&self, account_id: &str, folder: &str) -> Result<u32> {
        let max: Option<u32> = self.conn().query_row(
            "SELECT MAX(uid) FROM ews_items WHERE account_id = ?1 AND folder = ?2",
            params![account_id, folder],
            |r| r.get(0),
        )?;
        Ok(max.unwrap_or(0))
    }

    pub(crate) fn count_above(&self, account_id: &str, folder: &str, uid: u32) -> Result<usize> {
        let count: u32 = self.conn().query_row(
            "SELECT COUNT(*) FROM messages WHERE account_id = ?1 AND folder = ?2 AND uid > ?3",
            params![account_id, folder, uid],
            |r| r.get(0),
        )?;
        Ok(count as usize)
    }

    /// Items that did not come get their UID all the same, and are asked for again under it.
    pub(crate) fn ews_miss_items(
        &self,
        account_id: &str,
        folder: &str,
        items: &[(u32, &str, i64)],
        now: i64,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (uid, item_id, received) in items {
            tx.prepare_cached(
                "INSERT OR REPLACE INTO ews_items (account_id, folder, uid, item_id, received)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![account_id, folder, uid, item_id, received])?;
            missed::miss(&tx, account_id, folder, *uid, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Read marks from the server; the other flags stay as they are cached.
    pub(crate) fn update_seen(&self, account_id: &str, folder: &str, seen: &[(u32, bool)]) -> Result<usize> {
        let marks: HashMap<u32, bool> = seen.iter().copied().collect();
        let uids: Vec<u32> = marks.keys().copied().collect();
        let mut flags = super::cached_flags(&self.conn(), account_id, folder, &uids)?;
        for (uid, f) in &mut flags {
            f.seen = marks.get(uid).copied().unwrap_or(f.seen);
        }
        self.update_flags(account_id, folder, &flags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Folder;

    const STARTED: &str = "state";

    fn cache() -> Store {
        let store = Store::open_in_memory().unwrap();
        let inbox = Folder {
            name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: None,
            role: None,
            selectable: true,
            hidden: false,
        };
        store.replace_folders("a", &[inbox]).unwrap();
        store.ews_set_folders("a", &[("INBOX".into(), "one".into())]).unwrap();
        store
    }

    fn start(store: &Store) {
        store.ews_set_window("a", "INBOX", 100).unwrap();
        store.ews_set_sync_state("a", "INBOX", STARTED).unwrap();
        store.ews_listed("a", "INBOX", true, 5).unwrap();
    }

    #[test]
    fn the_state_goes_with_the_cache_it_describes() {
        let store = cache();
        let resets: [&dyn Fn(); 3] = [
            &|| store.ews_clear_folder("a", "INBOX").unwrap(),
            &|| {
                store.ews_set_folders("a", &[("INBOX".into(), "two".into())]).unwrap();
            },
            &|| {
                store.ews_set_folders("a", &[]).unwrap();
                store.ews_set_folders("a", &[("INBOX".into(), "two".into())]).unwrap();
            },
        ];
        for reset in resets {
            start(&store);
            // The same folder listed again keeps it.
            let id = store.ews_folder_id("a", "INBOX").unwrap().unwrap();
            store.ews_set_folders("a", &[("INBOX".into(), id)]).unwrap();
            let sync = store.ews_sync("a", "INBOX").unwrap();
            assert_eq!((sync.state.as_str(), sync.ready), (STARTED, true));
            reset();
            let sync = store.ews_sync("a", "INBOX").unwrap();
            assert_eq!((sync.state.as_str(), sync.ready), ("", false));
            assert_eq!(store.ews_window("a", "INBOX").unwrap(), -1);
        }
        start(&store);
        store.forget_account("a").unwrap();
        assert_eq!(store.ews_sync("a", "INBOX").unwrap(), EwsSync::default());
    }

    #[test]
    fn a_window_does_not_grow_without_owing_a_listing() {
        let store = cache();
        start(&store);
        assert!(!store.ews_listing_due("a", "INBOX").unwrap());
        store.break_for_test(
            "CREATE TEMP TRIGGER broken BEFORE UPDATE ON folders BEGIN SELECT RAISE(ABORT, 'broken'); END;",
        );
        assert!(store.ews_grow_window("a", "INBOX", 50).is_err());
        assert_eq!(store.ews_window("a", "INBOX").unwrap(), 100);
        store.break_for_test("DROP TRIGGER broken;");
        store.ews_grow_window("a", "INBOX", 50).unwrap();
        assert_eq!(store.ews_window("a", "INBOX").unwrap(), 50);
        assert!(store.ews_listing_due("a", "INBOX").unwrap());
    }

    #[test]
    fn an_item_missed_and_removed_is_not_asked_for_again() {
        let store = cache();
        store
            .ews_miss_items("a", "INBOX", &[(7, "x", 5), (8, "y", 6)], 0)
            .unwrap();
        assert_eq!(store.missed_letters("a", "INBOX").unwrap(), [7, 8]);
        assert_eq!(store.ews_max_uid("a", "INBOX").unwrap(), 8);
        store.ews_items_remove("a", "INBOX", &[7]).unwrap();
        assert_eq!(store.missed_letters("a", "INBOX").unwrap(), [8]);
        let known = store.ews_uids_of("a", "INBOX", &["x", "y", "Y"]).unwrap();
        assert_eq!(known, HashMap::from([("y".to_owned(), 8)]));
    }

    #[test]
    fn a_cache_of_the_previous_version_starts_without_a_state_and_keeps_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            super::super::migrate(&mut conn, &super::super::MIGRATIONS[..33]).unwrap();
            conn.execute_batch(
                "INSERT INTO ews_folders (account_id, name, folder_id, window_date) VALUES ('a', 'INBOX', 'one', 100);
                 INSERT INTO ews_items (account_id, folder, uid, item_id, received) VALUES ('a', 'INBOX', 7, 'x', 200);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.ews_sync("a", "INBOX").unwrap(), EwsSync::default());
        assert_eq!(store.ews_window("a", "INBOX").unwrap(), 100);
        assert_eq!(store.ews_items("a", "INBOX").unwrap(), [(7, "x".into(), 200)]);
        start(&store);
        drop(store);
        assert!(Store::open(&path).unwrap().ews_sync("a", "INBOX").unwrap().ready);
    }
}
