//! The calendar's meetings of a mailbox as its server last gave them for a window, so that the
//! calendar shows them at once and while the server does not answer. The body is the calendar's
//! own text, which the core does not read. The table is made at open, as `snippets` is, so
//! `user_version` does not move.

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::Result;

// Times are unix seconds, `end` is exclusive.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS calendar_saved (
    account_id TEXT NOT NULL,
    start      INTEGER NOT NULL,
    end        INTEGER NOT NULL,
    saved_at   INTEGER NOT NULL,
    body       TEXT NOT NULL,
    PRIMARY KEY (account_id, start, end)
);";

pub(super) fn schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

// Windows kept per mailbox, the newest by `saved_at`: a page walks a few weeks back and forth,
// and a day, a week and a month are windows of their own.
const KEPT: i64 = 64;

pub(super) fn save(conn: &Connection, account_id: &str, start: i64, end: i64, saved_at: i64, body: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO calendar_saved (account_id, start, end, saved_at, body) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![account_id, start, end, saved_at, body],
    )?;
    // A row replaced gets a new rowid, so among rows saved at the same second the last one stays.
    conn.execute(
        "DELETE FROM calendar_saved WHERE account_id = ?1 AND rowid NOT IN
             (SELECT rowid FROM calendar_saved WHERE account_id = ?1 ORDER BY saved_at DESC, rowid DESC LIMIT ?2)",
        params![account_id, KEPT],
    )?;
    Ok(())
}

pub(super) fn covering(conn: &Connection, account_id: &str, from: i64, to: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT body FROM calendar_saved WHERE account_id = ?1 AND start <= ?2 AND end >= ?3
             ORDER BY saved_at DESC, rowid DESC LIMIT 1",
            params![account_id, from, to],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn rewrite(
    conn: &Connection,
    account_id: &str,
    mut rewrite: impl FnMut(&str) -> Option<String>,
) -> Result<()> {
    let rows: Vec<(i64, i64, String)> = {
        let mut stmt = conn.prepare("SELECT start, end, body FROM calendar_saved WHERE account_id = ?1")?;
        let rows = stmt.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (start, end, body) in rows {
        if let Some(body) = rewrite(&body) {
            conn.execute(
                "UPDATE calendar_saved SET body = ?4 WHERE account_id = ?1 AND start = ?2 AND end = ?3",
                params![account_id, start, end, body],
            )?;
        }
    }
    Ok(())
}

pub(super) fn keep_only(conn: &Connection, account_ids: &[&str]) -> Result<()> {
    let marks = vec!["?"; account_ids.len()].join(",");
    conn.execute(
        &format!("DELETE FROM calendar_saved WHERE account_id NOT IN ({marks})"),
        params_from_iter(account_ids),
    )?;
    Ok(())
}

pub(super) fn forget(conn: &Connection, account_id: &str) -> Result<()> {
    conn.execute("DELETE FROM calendar_saved WHERE account_id = ?1", [account_id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::store::Store;

    const DAY: i64 = 86_400;
    const MONDAY: i64 = 1_765_152_000;

    fn windows(store: &Store, account_id: &str) -> Vec<(i64, i64, i64, String)> {
        let conn = store.conn();
        let mut stmt = conn
            .prepare("SELECT start, end, saved_at, body FROM calendar_saved WHERE account_id = ?1 ORDER BY start, end")
            .unwrap();
        stmt.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn a_week_covers_a_day_of_it() {
        let store = Store::open_in_memory().unwrap();
        store
            .save_calendar_window("a", MONDAY, MONDAY + 7 * DAY, 10, "week")
            .unwrap();
        assert_eq!(
            store
                .calendar_window("a", MONDAY + 2 * DAY, MONDAY + 3 * DAY)
                .unwrap()
                .as_deref(),
            Some("week")
        );
        assert_eq!(
            store.calendar_window("a", MONDAY, MONDAY + 7 * DAY).unwrap().as_deref(),
            Some("week"),
            "the window itself"
        );
        assert_eq!(
            store.calendar_window("b", MONDAY, MONDAY + DAY).unwrap(),
            None,
            "another mailbox"
        );
    }

    #[test]
    fn the_newest_covering_window_wins() {
        let store = Store::open_in_memory().unwrap();
        store
            .save_calendar_window("a", MONDAY, MONDAY + DAY, 20, "day")
            .unwrap();
        store
            .save_calendar_window("a", MONDAY, MONDAY + 7 * DAY, 10, "week")
            .unwrap();
        assert_eq!(
            store.calendar_window("a", MONDAY, MONDAY + DAY).unwrap().as_deref(),
            Some("day")
        );
        store
            .save_calendar_window("a", MONDAY, MONDAY + 7 * DAY, 30, "week again")
            .unwrap();
        assert_eq!(
            store.calendar_window("a", MONDAY, MONDAY + DAY).unwrap().as_deref(),
            Some("week again"),
            "the same window saved again replaces its row"
        );
        assert_eq!(windows(&store, "a").len(), 2);
    }

    #[test]
    fn a_window_not_covered_has_no_row() {
        let store = Store::open_in_memory().unwrap();
        store
            .save_calendar_window("a", MONDAY, MONDAY + DAY, 10, "day")
            .unwrap();
        assert_eq!(store.calendar_window("a", MONDAY, MONDAY + 2 * DAY).unwrap(), None);
        assert_eq!(store.calendar_window("a", MONDAY - DAY, MONDAY + DAY).unwrap(), None);
        assert_eq!(
            store.calendar_window("a", MONDAY + DAY, MONDAY + 2 * DAY).unwrap(),
            None
        );
    }

    #[test]
    fn only_the_64_newest_windows_of_a_mailbox_stay() {
        let store = Store::open_in_memory().unwrap();
        store.save_calendar_window("b", 0, DAY, 0, "other").unwrap();
        for n in 0..70 {
            let start = MONDAY + n * DAY;
            store.save_calendar_window("a", start, start + DAY, n, "day").unwrap();
        }
        let kept = windows(&store, "a");
        assert_eq!(kept.len(), 64);
        assert!(
            kept.iter().all(|(start, _, _, _)| *start >= MONDAY + 6 * DAY),
            "the oldest go"
        );
        assert_eq!(windows(&store, "b").len(), 1, "another mailbox keeps its own");
    }

    #[test]
    fn rewritten_windows_keep_their_time() {
        let store = Store::open_in_memory().unwrap();
        store
            .save_calendar_window("a", MONDAY, MONDAY + 7 * DAY, 10, "week")
            .unwrap();
        store
            .save_calendar_window("a", MONDAY, MONDAY + DAY, 20, "day")
            .unwrap();
        store
            .save_calendar_window("b", MONDAY, MONDAY + DAY, 30, "other")
            .unwrap();
        let mut seen = Vec::new();
        store
            .rewrite_calendar_windows("a", |body| {
                seen.push(body.to_owned());
                (body == "week").then(|| "week without one".to_owned())
            })
            .unwrap();
        seen.sort();
        assert_eq!(seen, ["day", "week"], "only the mailbox's own windows");
        assert_eq!(
            windows(&store, "a"),
            [
                (MONDAY, MONDAY + DAY, 20, "day".to_owned()),
                (MONDAY, MONDAY + 7 * DAY, 10, "week without one".to_owned()),
            ]
        );
        assert_eq!(
            store.calendar_window("a", MONDAY, MONDAY + DAY).unwrap().as_deref(),
            Some("day"),
            "the day saved later still wins"
        );
        assert_eq!(windows(&store, "b")[0].3, "other");
    }

    #[test]
    fn forgetting_a_mailbox_forgets_its_windows() {
        let store = Store::open_in_memory().unwrap();
        for account in ["a", "b"] {
            store
                .save_calendar_window(account, MONDAY, MONDAY + DAY, 10, "day")
                .unwrap();
        }
        store.forget_account("a").unwrap();
        assert!(windows(&store, "a").is_empty());
        assert_eq!(windows(&store, "b").len(), 1);
    }

    #[test]
    fn the_windows_of_mailboxes_gone_are_dropped() {
        let store = Store::open_in_memory().unwrap();
        for account in ["a", "b", "c"] {
            store
                .save_calendar_window(account, MONDAY, MONDAY + DAY, 10, "day")
                .unwrap();
        }
        store.keep_calendar_windows_of(&["a", "c"]).unwrap();
        assert_eq!(windows(&store, "a").len(), 1);
        assert!(windows(&store, "b").is_empty());
        assert_eq!(windows(&store, "c").len(), 1);
        store.keep_calendar_windows_of(&[]).unwrap();
        assert!(windows(&store, "a").is_empty(), "no mailbox left");
    }
}
