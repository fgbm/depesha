use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::domain::{Addr, Importance};
use crate::domain::{Draft, FlagChange, Flags, Folder, FolderRole};
use crate::lock::lock;
use crate::message::{Summary, Unsubscribe};
use crate::query::SearchQuery;

mod calendar_saved;
mod ews_sync;
mod followups;
mod json;
pub use followups::{
    DEFAULT_KEEP_DAYS, Followup, FollowupCounts, FollowupFilter, FollowupInfo, FollowupPlan, FollowupStatus,
};
mod labels;
mod marks;
pub use marks::{Done, Mark, Outgoing, marks_of};
mod missed;
mod people;
pub use people::{
    Added, AddressRow, Forgotten, HintCount, HintState, Merge, Merged, Person, PersonAddress, PersonRow, PersonRule,
    SAME_PERSON, Snapshot, Split, Suggestion,
};
mod reader;
pub use reader::{LetterId, Page, Reader};
mod sent_copies;
pub use sent_copies::{NewSentCopy, SentCopy, StuckCopy};
mod server;
pub use server::{EnableAnswer, FolderSizes, QuotaSeen, ServerCaps, ServerInfo};
mod meeting_answers;
pub use meeting_answers::PendingAnswer;
mod meeting_uids;
mod snippets;
mod waiting;

use json::{json_col, json_col_or_default, json_opt};
pub use waiting::{ParkJob, ParkKind, Parking, WaitFolder, moves, parks, waiting_folder};

/// Settings of the connection, made at every open: not part of the cache itself.
/// `synchronous = NORMAL`: in WAL mode a power cut may lose the last commits, never
/// corrupt the file, and commits are lost from the end only: folder states are written
/// after their mail, so they never run ahead of it, and the next sync fetches it again.
/// `busy_timeout`: a writer waits for a reader rather than failing at once.
/// `cache_size`: negative is KiB; the default 2 MiB is small for a mailbox.
const PRAGMAS: &str = "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; \
     PRAGMA busy_timeout = 5000; PRAGMA cache_size = -16384;";

/// The read connection: no `journal_mode` (a read-only connection cannot set it, and WAL is
/// already the file's), `query_only` so nothing here can write, and the same wait as the
/// writer for a lock held meanwhile.
const READ_PRAGMAS: &str =
    "PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA query_only = ON; PRAGMA cache_size = -16384;";

/// A change of the cache: run once, in one transaction with the new `user_version`.
type Step = fn(&Connection) -> Result<()>;

/// The cache's history, `PRAGMA user_version` counting the steps done. A released step
/// is never edited: a new change of tables or data is a new step at the end.
const MIGRATIONS: &[Step] = &[
    v1_tables_and_threads,
    v2_sort_keys,
    v3_unversioned_columns,
    v4_modseq,
    v5_lookups,
    followups::v6_followups_history,
    v7_size_index,
    server::v8_server_caps,
    followups::v9_followup_times,
    marks::v10_reply_marks,
    waiting::v11_waiting_folder,
    labels::v12_labels_and_rights,
    people::v13_people_and_hints,
    people::v14_hint_counts,
    labels::v15_folder_props_label_check,
    v16_folder_counters,
    v17_outbox_sending,
    labels::v18_label_stripping,
    sent_copies::v19_sent_copies,
    sent_copies::v20_stuck_copies,
    v21_outbox_archive,
    sent_copies::v22_copy_filed,
    people::v23_persons_and_addresses,
    v24_sender_verdict,
    v25_importance,
    v26_backfills,
    waiting::v27_stop_undo,
    labels::v28_local_labels,
    v29_ews_headers,
    v30_flags_state,
    missed::v31_missed_letters,
    v32_outbox_message_id,
    v33_outbox_possibly_sent,
    ews_sync::v34_ews_sync_state,
    v35_outbox_queued_by,
];

/// Tables as step 1 creates them; later columns are added by their steps. Caches of the
/// versions before numbered steps have these tables, maybe without the columns below.
const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS folders (
    account_id   TEXT NOT NULL,
    name         TEXT NOT NULL,
    display_name TEXT NOT NULL,
    delimiter    TEXT,
    role         TEXT,
    selectable   INTEGER NOT NULL,
    hidden       INTEGER NOT NULL DEFAULT 0,
    uidvalidity  INTEGER NOT NULL DEFAULT 0,
    last_uid     INTEGER NOT NULL DEFAULT 0,
    oldest_uid   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, name)
);

CREATE TABLE IF NOT EXISTS messages (
    id              INTEGER PRIMARY KEY,
    account_id      TEXT NOT NULL,
    folder          TEXT NOT NULL,
    uid             INTEGER NOT NULL,
    message_id      TEXT,
    in_reply_to     TEXT,
    refs            TEXT NOT NULL,
    subject         TEXT NOT NULL,
    from_addr       TEXT,
    to_addrs        TEXT NOT NULL,
    cc_addrs        TEXT NOT NULL,
    reply_to        TEXT NOT NULL,
    date            INTEGER NOT NULL,
    size            INTEGER NOT NULL,
    seen            INTEGER NOT NULL,
    answered        INTEGER NOT NULL,
    flagged         INTEGER NOT NULL,
    draft           INTEGER NOT NULL,
    has_attachments INTEGER NOT NULL,
    thread          TEXT NOT NULL DEFAULT '',
    bulk            INTEGER NOT NULL DEFAULT 0,
    unsubscribe     TEXT,
    UNIQUE (account_id, folder, uid),
    FOREIGN KEY (account_id, folder) REFERENCES folders (account_id, name) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS messages_by_date ON messages (date DESC);
CREATE INDEX IF NOT EXISTS messages_by_folder ON messages (account_id, folder, date DESC);

CREATE TABLE IF NOT EXISTS bodies (
    message_id INTEGER PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
    raw        BLOB NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5 (
    subject, sender, recipients, body,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS messages_search_delete AFTER DELETE ON messages BEGIN
    DELETE FROM search WHERE rowid = old.id;
END;

-- Messages waiting to be sent; they survive restarts and transient SMTP errors.
CREATE TABLE IF NOT EXISTS outbox (
    id            INTEGER PRIMARY KEY,
    account_id    TEXT NOT NULL,
    draft         TEXT NOT NULL,
    attempts      INTEGER NOT NULL DEFAULT 0,
    next_attempt  INTEGER NOT NULL,
    last_error    TEXT,
    failed        INTEGER NOT NULL DEFAULT 0,
    created       INTEGER NOT NULL,
    followup_secs INTEGER NOT NULL DEFAULT 0
);

-- Snoozed mail waits in the server's Snoozed folder; this says when and where it returns.
CREATE TABLE IF NOT EXISTS snoozed (
    account_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    folder     TEXT NOT NULL,
    return_to  TEXT NOT NULL,
    until      INTEGER NOT NULL,
    subject    TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (account_id, message_id)
);

-- Sent mail the user expects an answer to.
CREATE TABLE IF NOT EXISTS followups (
    account_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    subject    TEXT NOT NULL,
    recipients TEXT NOT NULL,
    sent       INTEGER NOT NULL,
    due        INTEGER NOT NULL,
    notified   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, message_id)
);

-- Senders whose remote images are always shown.
CREATE TABLE IF NOT EXISTS trusted_senders (
    email TEXT PRIMARY KEY
);

-- Sender pictures, found or not: `photo:<account>:<email>` from Exchange,
-- `bimi:<domain>` for brand logos. uri is NULL when there is none to show.
CREATE TABLE IF NOT EXISTS avatars (
    key     TEXT PRIMARY KEY,
    uri     TEXT,
    fetched INTEGER NOT NULL
);

-- Exchange Web Services accounts: EWS folder ids behind the folder names.
-- window_date: items received since then are all cached; 0 for the whole folder,
-- -1 before the first sync.
CREATE TABLE IF NOT EXISTS ews_folders (
    account_id  TEXT NOT NULL,
    name        TEXT NOT NULL,
    folder_id   TEXT NOT NULL,
    window_date INTEGER NOT NULL DEFAULT -1,
    PRIMARY KEY (account_id, name)
);

-- EWS item ids behind the UIDs that the cache uses for every account.
CREATE TABLE IF NOT EXISTS ews_items (
    account_id TEXT NOT NULL,
    folder     TEXT NOT NULL,
    uid        INTEGER NOT NULL,
    item_id    TEXT NOT NULL,
    received   INTEGER NOT NULL,
    PRIMARY KEY (account_id, folder, uid)
);
CREATE INDEX IF NOT EXISTS ews_items_by_id ON ews_items (account_id, folder, item_id);
"#;

/// Columns added at every start before the steps were numbered, in the order they came:
/// a cache of those versions may lack any of them.
const UNVERSIONED_COLUMNS: [(&str, &str, &str); 6] = [
    ("folders", "oldest_uid", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "thread", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "bulk", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "unsubscribe", "TEXT"),
    ("outbox", "followup_secs", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "topic", "TEXT NOT NULL DEFAULT ''"),
];

const SORT_COLUMNS: [(&str, &str, &str); 2] = [
    ("messages", "sort_sender", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "sort_subject", "TEXT NOT NULL DEFAULT ''"),
];

/// Rows of caches from before conversations: each is its own until resynced.
const THREADS: &str = "
UPDATE messages SET thread = COALESCE(message_id, folder || '/' || uid) WHERE thread = '';
CREATE INDEX IF NOT EXISTS messages_by_thread ON messages (account_id, thread);
CREATE INDEX IF NOT EXISTS messages_by_message_id ON messages (account_id, message_id);
CREATE INDEX IF NOT EXISTS messages_by_parent ON messages (account_id, in_reply_to);
CREATE INDEX IF NOT EXISTS messages_by_topic ON messages (account_id, topic, date);";

/// Adds a column unless the table has it. Returns whether it was added.
fn add_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<bool> {
    let exists = conn
        .prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?
        .exists([column])?;
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
    }
    Ok(!exists)
}

/// 1: the tables with the columns of the versions before numbered steps, and threads
/// linked again: they were keyed by the headers of each message alone and split apart
/// when a client dropped References.
fn v1_tables_and_threads(conn: &Connection) -> Result<()> {
    conn.execute_batch(TABLES)?;
    for (table, column, decl) in UNVERSIONED_COLUMNS {
        add_column(conn, table, column, decl)?;
    }
    conn.execute_batch(THREADS)?;
    rethread(conn)
}

/// 2: sort keys of sender and subject, filled for the mail cached before them.
fn v2_sort_keys(conn: &Connection) -> Result<()> {
    for (table, column, decl) in SORT_COLUMNS {
        add_column(conn, table, column, decl)?;
    }
    fill_sort_keys(conn)
}

/// 3: versions 1 and 2 were set by builds that also added columns at every start,
/// outside the count: a cache of number 1 or 2 is not sure to have them all.
fn v3_unversioned_columns(conn: &Connection) -> Result<()> {
    for (table, column, decl) in UNVERSIONED_COLUMNS {
        add_column(conn, table, column, decl)?;
    }
    let mut sort_added = false;
    for (table, column, decl) in SORT_COLUMNS {
        sort_added |= add_column(conn, table, column, decl)?;
    }
    if sort_added {
        fill_sort_keys(conn)?;
    }
    conn.execute_batch(THREADS)?;
    Ok(())
}

/// 4: where incremental sync of a folder resumes (`ModSeqMark`); zero, a full pass, for all.
fn v4_modseq(conn: &Connection) -> Result<()> {
    for column in ["highest_modseq", "modseq_exists", "modseq_uidnext"] {
        add_column(conn, "folders", column, "INTEGER NOT NULL DEFAULT 0")?;
    }
    Ok(())
}

/// Addresses of a message for completion: the sender and the To recipients, each as
/// `(email, name)`, name '' when there is none. `{0}` is `new` or `old`.
const MESSAGE_ADDRESSES: &str = "
    SELECT email, name FROM (
        SELECT json_extract({0}.from_addr, '$.email') AS email,
            COALESCE(json_extract({0}.from_addr, '$.name'), '') AS name
        WHERE json_valid({0}.from_addr)
        UNION ALL
        SELECT json_extract(j.value, '$.email'), COALESCE(json_extract(j.value, '$.name'), '')
        FROM json_each(CASE WHEN json_valid({0}.to_addrs) THEN {0}.to_addrs ELSE '[]' END) j
    ) WHERE email IS NOT NULL";

/// Message-IDs a message refers to in References. `{0}` is `new` or `old`.
const MESSAGE_REFS: &str = "
    SELECT j.value FROM json_each(CASE WHEN json_valid({0}.refs) THEN {0}.refs ELSE '[]' END) j
    WHERE j.type = 'text' AND j.value != ''";

/// 5: what the frequent questions look up kept beside the messages, so they are not
/// answered by reading every message: addresses for completion, References for the
/// answers awaited, the window of offline reading.
#[allow(
    clippy::too_many_lines,
    reason = "a migration step: its SQL, in the order it runs, is the function"
)]
fn v5_lookups(conn: &Connection) -> Result<()> {
    conn.execute_batch(&format!(
        "-- Senders and To recipients of cached mail, each spelling with the count of
         -- messages that carry it: completion reads these, not every message.
         CREATE TABLE addresses (
             email TEXT NOT NULL,
             name  TEXT NOT NULL,
             uses  INTEGER NOT NULL,
             PRIMARY KEY (email, name)
         ) WITHOUT ROWID;
         INSERT INTO addresses (email, name, uses)
             SELECT email, name, COUNT(*) FROM (
                 SELECT json_extract(from_addr, '$.email') AS email,
                     COALESCE(json_extract(from_addr, '$.name'), '') AS name
                 FROM messages WHERE json_valid(from_addr)
                 UNION ALL
                 SELECT json_extract(j.value, '$.email'), COALESCE(json_extract(j.value, '$.name'), '')
                 FROM messages m, json_each(CASE WHEN json_valid(m.to_addrs) THEN m.to_addrs ELSE '[]' END) j
             ) WHERE email IS NOT NULL GROUP BY email, name;

         -- The Message-IDs in References of each message: what it answers.
         CREATE TABLE message_refs (
             parent  TEXT NOT NULL,
             message INTEGER NOT NULL,
             PRIMARY KEY (parent, message)
         ) WITHOUT ROWID;
         INSERT OR IGNORE INTO message_refs (parent, message)
             SELECT j.value, m.id FROM messages m, json_each(CASE WHEN json_valid(m.refs) THEN m.refs ELSE '[]' END) j
             WHERE j.type = 'text' AND j.value != '';

         CREATE TRIGGER messages_lookups_insert AFTER INSERT ON messages BEGIN
             -- An upsert's SELECT needs a WHERE to be read as one.
             INSERT INTO addresses (email, name, uses) SELECT email, name, 1 FROM ({new_addresses}) WHERE 1
                 ON CONFLICT (email, name) DO UPDATE SET uses = uses + 1;
             INSERT OR IGNORE INTO message_refs (parent, message) SELECT value, new.id FROM ({new_refs});
         END;
         CREATE TRIGGER messages_lookups_delete AFTER DELETE ON messages BEGIN
             UPDATE addresses SET uses = uses - (
                 SELECT COUNT(*) FROM ({old_addresses}) o WHERE o.email = addresses.email AND o.name = addresses.name)
             WHERE (email, name) IN ({old_addresses});
             DELETE FROM addresses WHERE uses <= 0 AND (email, name) IN ({old_addresses});
             DELETE FROM message_refs WHERE message = old.id AND parent IN ({old_refs});
         END;

         -- The newest letters of each conversation, from every folder: what places it in
         -- a list. incoming: outside Sent, Drafts, Trash and Junk; latest: outside the last three.
         CREATE TABLE threads (
             account_id TEXT NOT NULL,
             thread     TEXT NOT NULL,
             incoming   INTEGER,
             latest     INTEGER,
             PRIMARY KEY (account_id, thread)
         ) WITHOUT ROWID;
         {count_all}

         -- A letter can only make its conversation newer.
         CREATE TRIGGER messages_threads_insert AFTER INSERT ON messages BEGIN
             INSERT INTO threads (account_id, thread, incoming, latest)
                 SELECT new.account_id, new.thread,
                     CASE WHEN COALESCE(f.role, '') NOT IN ('trash', 'junk', 'drafts', 'sent') THEN new.date END,
                     CASE WHEN COALESCE(f.role, '') NOT IN ('trash', 'junk', 'drafts') THEN new.date END
                 FROM folders f WHERE f.account_id = new.account_id AND f.name = new.folder
                 ON CONFLICT (account_id, thread) DO UPDATE SET
                     incoming = CASE WHEN incoming IS NULL OR excluded.incoming > incoming
                         THEN excluded.incoming ELSE incoming END,
                     latest = CASE WHEN latest IS NULL OR excluded.latest > latest
                         THEN excluded.latest ELSE latest END;
         END;
         -- Counted again only when the letter gone was the newest or the last.
         CREATE TRIGGER messages_threads_delete AFTER DELETE ON messages
         WHEN EXISTS (SELECT 1 FROM threads WHERE account_id = old.account_id AND thread = old.thread
                         AND (incoming = old.date OR latest = old.date))
             OR NOT EXISTS (SELECT 1 FROM messages WHERE account_id = old.account_id AND thread = old.thread)
         BEGIN
             {count_old}
         END;
         -- Conversations merged when a letter linking them comes.
         CREATE TRIGGER messages_threads_update AFTER UPDATE OF thread, folder, date ON messages
         WHEN old.thread IS NOT new.thread OR old.folder IS NOT new.folder OR old.date IS NOT new.date
         BEGIN
             {count_old}
             {count_new}
         END;
         CREATE TRIGGER folders_threads_role AFTER UPDATE OF role ON folders
         WHEN old.role IS NOT new.role
         BEGIN
             {count_folder}
         END;

         -- A conversation list groups a folder by conversation from the index alone.
         CREATE INDEX messages_by_folder_thread
             ON messages (account_id, folder, thread, date, seen, flagged, size, has_attachments, bulk);

         -- Offline reading: an account's mail by date, with what picks it.
         CREATE INDEX messages_by_account_date ON messages (account_id, date, folder, has_attachments, size);",
        new_addresses = MESSAGE_ADDRESSES.replace("{0}", "new"),
        new_refs = MESSAGE_REFS.replace("{0}", "new"),
        old_addresses = MESSAGE_ADDRESSES.replace("{0}", "old"),
        old_refs = MESSAGE_REFS.replace("{0}", "old"),
        count_all = count_threads("1"),
        count_old = count_threads("{0}account_id = old.account_id AND {0}thread = old.thread"),
        count_new = count_threads("{0}account_id = new.account_id AND {0}thread = new.thread"),
        count_folder = count_threads(
            "{0}account_id = new.account_id
             AND {0}thread IN (SELECT thread FROM messages WHERE account_id = new.account_id AND folder = new.name)"
        ),
    ))?;
    Ok(())
}

/// 7: large mail is found by size: the biggest first, or everything above a threshold,
/// counted and summed from the index alone. Sizes were cached from the start (RFC822.SIZE,
/// EWS Size), so nothing is fetched again.
fn v7_size_index(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS messages_by_size ON messages (size, date, account_id, folder, has_attachments, seen, flagged);",
    )?;
    Ok(())
}

/// 17: a letter whose sending has started is marked (`sending_started`). A quit in the
/// middle of a send leaves the mark: after a restart the letter is not taken for one that
/// never left, but waits for the user to check «Sent» (a second copy is never sent).
fn v17_outbox_sending(conn: &Connection) -> Result<()> {
    add_column(conn, "outbox", "sending_started", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

/// 21: an answer in the outbox says whether it takes its letter to the archive (#106),
/// apart from `followup_park`, the folder "Waiting for reply".
fn v21_outbox_archive(conn: &Connection) -> Result<()> {
    add_column(conn, "outbox", "followup_archive", "INTEGER")?;
    Ok(())
}

/// 24: whether the receiving server vouched for the sender with DMARC (#108), kept beside
/// the letter so the list can show a brand logo without opening the letter. Letters cached
/// before it say no until they are opened (`Store::note_verdict`).
fn v24_sender_verdict(conn: &Connection) -> Result<()> {
    add_column(conn, "messages", "dmarc", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

/// Whether the first bytes of a cached letter hold all of its headers: the blank line is
/// there, or the sample is the whole letter.
fn headers_ended(head: &[u8]) -> bool {
    head.len() < IMPORTANCE_HEAD || head.windows(4).any(|w| w == b"\r\n\r\n") || head.windows(2).any(|w| w == b"\n\n")
}

/// How much of a cached letter `Store::backfill_importance` reads to find its headers.
const IMPORTANCE_HEAD: usize = 16 * 1024;

/// 25: how much the sender wants the letter read first (#72): -1 low, 0 normal, 1 high,
/// NULL not read yet: a letter cached before this step has no importance until its headers
/// are read (`Store::backfill_importance`, opening it) and an unknown one is the only kind
/// a search by importance on the server may mark (`Store::set_importance`).
/// Only the column: reading the headers of the letters already cached is `Store::backfill_importance`,
/// run in small batches after the start, not here, where it would hold the window back.
fn v25_importance(conn: &Connection) -> Result<()> {
    add_column(conn, "messages", "importance", "INTEGER")?;
    Ok(())
}

/// 26: where a slow, once-only reading of the cache stopped (`Store::backfill_importance`).
/// A table of the cache, made by a step, not by the code that uses it.
fn v26_backfills(conn: &Connection) -> Result<()> {
    // A cache opened by a build of the #108 branch before the address book (#104) had an empty
    // step 23: it gets the book's tables here. The step does nothing where they exist.
    people::v23_persons_and_addresses(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS backfills (
            name   TEXT PRIMARY KEY,
            cursor INTEGER NOT NULL DEFAULT 0,
            done   INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    Ok(())
}

/// 29: the original headers of a letter of Exchange (0.8.13, ступень 4). Exchange in the
/// firm's own network assembles the letter again from its own store, so the body it hands over
/// is not the body the sender signed. The original headers it keeps aside
/// (`PR_TRANSPORT_MESSAGE_HEADERS`, `0x007D`) are: the signature over them still proves who
/// wrote the letter. Only the block up to the body is kept, and only when it carries a
/// `DKIM-Signature` — the check reads nothing else, and the cache has no room for more. The
/// column is empty for the letters of other servers, for Exchange Online (its server checks the
/// sender itself), and for the letters of Exchange that came before this step.
fn v29_ews_headers(conn: &Connection) -> Result<()> {
    add_column(conn, "messages", "ews_headers", "TEXT")?;
    Ok(())
}

/// 30: whether a flag changed here still waits for the server (`folders.flags_state`):
/// 0 nothing waits, 1 a local write the server has not confirmed, 2 a local write the
/// server refused, 3 a full pass over the flags is running. The mod-sequence alone cannot
/// ask for such a folder to be read again, so a dirty one is reconciled in full
/// (`Store::modseq_mark`).
fn v30_flags_state(conn: &Connection) -> Result<()> {
    add_column(conn, "folders", "flags_state", "INTEGER NOT NULL DEFAULT 0")?;
    // A cache from before this step may hold a flag written here that the server never
    // stored: every folder it has is read in full once, and clean folders cost that one pass.
    conn.execute_batch("UPDATE folders SET flags_state = 1 WHERE flags_state = 0;")?;
    Ok(())
}

/// 32: the Message-ID a queued letter goes out with, from its first attempt on.
fn v32_outbox_message_id(conn: &Connection) -> Result<()> {
    add_column(conn, "outbox", "message_id", "TEXT")?;
    Ok(())
}

/// 33: the outbox tells a letter that may have left from one that was refused. Until now only the
/// words of the failure did, so each one held before counts as possibly sent.
fn v33_outbox_possibly_sent(conn: &Connection) -> Result<()> {
    add_column(conn, "outbox", "possibly_sent", "INTEGER NOT NULL DEFAULT 0")?;
    conn.execute_batch("UPDATE outbox SET possibly_sent = 1 WHERE failed = 1;")?;
    Ok(())
}

/// 35: the name of an agent that queued a letter; the user's own letters have none.
fn v35_outbox_queued_by(conn: &Connection) -> Result<()> {
    add_column(conn, "outbox", "queued_by", "TEXT")?;
    Ok(())
}

/// Counts again the rows of `threads` that match `which`, `{0}` standing for the table.
fn count_threads(which: &str) -> String {
    let rows = which.replace("{0}", "");
    let which = which.replace("{0}", "x.");
    format!(
        "DELETE FROM threads WHERE {rows};
         INSERT INTO threads (account_id, thread, incoming, latest)
             SELECT x.account_id, x.thread,
                 MAX(CASE WHEN COALESCE(f.role, '') NOT IN ('trash', 'junk', 'drafts', 'sent') THEN x.date END),
                 MAX(CASE WHEN COALESCE(f.role, '') NOT IN ('trash', 'junk', 'drafts') THEN x.date END)
             FROM messages x JOIN folders f ON f.account_id = x.account_id AND f.name = x.folder
             WHERE {which} GROUP BY x.account_id, x.thread;"
    )
}

/// 16: the counts a folder shows (`total`, `unread`) are kept beside it and updated by
/// triggers, not counted over every message at each ask. `folders` is asked on every
/// change and by the tray, and the scan held the cache while it ran; on a large mailbox
/// that stalled the other mailboxes. The counters are recomputed once here.
fn v16_folder_counters(conn: &Connection) -> Result<()> {
    add_column(conn, "folders", "total", "INTEGER NOT NULL DEFAULT 0")?;
    add_column(conn, "folders", "unread", "INTEGER NOT NULL DEFAULT 0")?;
    conn.execute_batch(
        "UPDATE folders SET
             total = (SELECT COUNT(*) FROM messages m
                      WHERE m.account_id = folders.account_id AND m.folder = folders.name),
             unread = (SELECT COALESCE(SUM(m.seen = 0), 0) FROM messages m
                       WHERE m.account_id = folders.account_id AND m.folder = folders.name);

         -- A message cached, gone, or read elsewhere moves the folder's counters with it.
         -- `insert_message` upserts, so a new row fires the insert trigger and a changed
         -- one the `seen` trigger; deletes (expunges, moves, a cleared folder) fire theirs.
         CREATE TRIGGER IF NOT EXISTS messages_count_insert AFTER INSERT ON messages BEGIN
             UPDATE folders SET total = total + 1, unread = unread + (new.seen = 0)
             WHERE account_id = new.account_id AND name = new.folder;
         END;
         CREATE TRIGGER IF NOT EXISTS messages_count_delete AFTER DELETE ON messages BEGIN
             UPDATE folders SET total = total - 1, unread = unread - (old.seen = 0)
             WHERE account_id = old.account_id AND name = old.folder;
         END;
         CREATE TRIGGER IF NOT EXISTS messages_count_seen AFTER UPDATE OF seen ON messages BEGIN
             UPDATE folders SET unread = unread + (new.seen = 0) - (old.seen = 0)
             WHERE account_id = new.account_id AND name = new.folder;
         END;",
    )?;
    Ok(())
}

fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Runs the steps the cache has not had yet. A cache from a newer version is refused
/// and left as it is: this version does not know what its steps changed.
fn migrate(conn: &mut Connection, steps: &[Step]) -> Result<()> {
    let version = user_version(conn)?;
    let known = steps.len() as i64;
    if version > known {
        return Err(crate::Error::CacheTooNew { found: version, known });
    }
    for (done, step) in steps.iter().enumerate().skip(version.max(0) as usize) {
        let tx = conn.transaction()?;
        step(&tx)?;
        tx.pragma_update(None, "user_version", done as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// A folder as the last complete sync found it when selected (CONDSTORE, RFC 7162).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModSeqMark {
    /// HIGHESTMODSEQ: flags changed after it are fetched again. 0: the next pass is full.
    pub modseq: u64,
    /// Messages the folder had (EXISTS), all of them with UIDs below `uid_next`
    /// (UIDNEXT): fewer of those later means some were expunged.
    pub exists: u32,
    pub uid_next: u32,
}

// `folders.flags_state`: nothing local waits for the server (0), a flag was written here and
// the server has not answered (1), the server refused it (2), or a full pass over the flags
// of the folder is running (3). Only 3 means the pass now running has read them all.
const FLAGS_CLEAN: i64 = 0;
const FLAGS_UNCONFIRMED: i64 = 1;
const FLAGS_REFUSED: i64 = 2;
const FLAGS_RECONCILING: i64 = 3;

/// What taking a letter back out of the outbox came to.
#[derive(Debug)]
pub enum Withdrawn {
    Draft(Box<Draft>),
    /// Its send has started: it may have left.
    Sending,
    /// It is not in the outbox (it left, or was taken back already).
    Gone,
}

/// What «send now» did to the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requeued {
    /// Due at once.
    Now,
    /// The letter was on the wire when the row was looked at: the request must be remembered and
    /// honoured when that attempt settles. Holds only while the caller keeps its own memory of
    /// requests locked around the call: the attempt may settle right after the answer.
    InFlight,
    /// No such row: the letter already left or was discarded.
    Gone,
}

/// What the cache keeps as the failure of a queued letter whose draft cannot be read; the interface
/// words it itself (`outbox::Words::damaged`).
pub const DAMAGED_LETTER: &str = "the letter is damaged and cannot be read";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: String,
    pub draft: Draft,
    pub attempts: u32,
    pub next_attempt: i64,
    pub last_error: Option<String>,
    /// Permanent failure: waits for the user, not retried automatically.
    pub failed: bool,
    /// The draft does not parse (#146): `draft` is empty, the row is `failed` and waits for
    /// the user to discard it. It is never sent, and its letter is not hidden from the list.
    #[serde(default)]
    pub broken: bool,
    /// It may have left: only the user's word about this very letter sends it again.
    #[serde(default)]
    pub possibly_sent: bool,
    /// When the send of this letter started (0: it has not); a restart that finds it set
    /// cannot know whether the server took the letter.
    pub sending_started: i64,
    pub created: i64,
    /// Remind about a missing answer this long after sending; 0 for no reminder.
    pub followup_secs: i64,
    /// Remaining fields of the wait plan.
    pub followup: FollowupPlan,
    /// Name of the agent that queued the letter; `None` when the user did.
    #[serde(default)]
    pub by: Option<String>,
}

/// A queued letter taken to be sent.
#[derive(Debug, Clone)]
pub struct LetterToSend {
    pub draft: Draft,
    /// The same at every attempt, without the angle brackets.
    pub message_id: String,
    /// An earlier attempt had this letter: the server may hold it already.
    pub repeat: bool,
}

/// A snoozed message that is due to come back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Snooze {
    pub account_id: String,
    pub message_id: String,
    pub folder: String,
    pub return_to: String,
    pub until: i64,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FolderInfo {
    pub account_id: String,
    #[serde(flatten)]
    pub folder: Folder,
    pub total: u32,
    pub unread: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MessageRow {
    pub id: i64,
    pub account_id: String,
    pub folder: String,
    pub uid: u32,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: String,
    pub from: Option<Addr>,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub reply_to: Vec<Addr>,
    pub date: i64,
    pub size: u32,
    pub flags: Flags,
    /// The message's own keywords (labels) on the server, by their keyword names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    pub has_attachments: bool,
    pub thread: String,
    pub bulk: bool,
    /// Letters of the conversation, my answers in Sent included; 1 when the list is not grouped.
    pub thread_count: u32,
    /// The newest letter of the conversation, mine included; the row's own date otherwise.
    #[serde(default)]
    pub thread_date: i64,
    /// Bytes of the conversation's letters in the list; the row's own size otherwise.
    #[serde(default)]
    pub thread_size: u64,
    /// Who wrote in the conversation, in order of first appearance; empty when not grouped.
    #[serde(default)]
    pub thread_senders: Vec<Addr>,
    /// An answer is being written: the conversation has a saved draft.
    #[serde(default)]
    pub thread_draft: bool,
    pub snoozed_until: Option<i64>,
    /// The sender waits for an answer to this message: the next reminder.
    pub followup_due: Option<i64>,
    /// The wait for an answer to this message, also when it is over.
    #[serde(default)]
    pub followup: Option<FollowupInfo>,
    /// What was done with the letter: answered, answered to all, forwarded.
    #[serde(default)]
    pub marks: Vec<Mark>,
    /// My latest answer to it, when it is in the cache.
    #[serde(default)]
    pub my_answer: Option<i64>,
    /// An answer or forward of it waiting in the outbox.
    #[serde(default)]
    pub outgoing: Option<Outgoing>,
    /// It came back from waiting with the reply, not opened since; for a conversation's
    /// row, any letter of it.
    #[serde(default)]
    pub answer_came: bool,
    /// The receiving server vouched for the sender with DMARC (#108): a brand logo may show.
    #[serde(default)]
    pub dmarc: bool,
    /// How much the sender wants it read first (#72); only the high one is shown.
    #[serde(default)]
    pub importance: Importance,
    /// Who wrote in the conversation with the verdict on each, the newest writer last
    /// (#108: the avatar of a conversation is its last writer who is not me); empty when
    /// the list is not grouped.
    #[serde(default)]
    pub thread_voices: Vec<Voice>,
    /// The beginning of the letter's text, shown grey after the subject (#177); empty
    /// when none was read yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snippet: String,
    /// What the reader answered to the invitation this letter is, sent or about to be.
    #[serde(default)]
    pub meeting_answer: Option<crate::calendar::Answer>,
}

/// A writer of a conversation and whether the receiving server vouched for them (#108).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Voice {
    pub from: Addr,
    pub dmarc: bool,
    /// The letter of theirs the verdict is from: a logo is asked about by it (the backend
    /// reads the verdict and the folder itself).
    #[serde(default)]
    pub id: i64,
}

/// Largest message downloaded for offline reading with attachments, bytes. A product
/// setting: the offline window is not narrowed here. A letter that stalls the download
/// (a slow link, a timeout) is given up on by the prefetch itself.
const OFFLINE_MAX_SIZE: u32 = 25 * 1024 * 1024;

pub struct OfflineBatch {
    pub messages: Vec<(i64, String, u32, u32)>,
    pub has_more: bool,
}
/// Largest message without attachments downloaded for offline reading: bigger ones
/// carry files the server did not mark as attachments.
const OFFLINE_MAX_TEXT: u32 = 2 * 1024 * 1024;

/// What a list can be ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum SortField {
    Date,
    Unread,
    Flagged,
    /// Mail from people before newsletters and robots.
    People,
    Sender,
    Subject,
    Size,
    Attachments,
    /// The search engine's rank; only in a search with words.
    Relevance,
}

/// One step of the order. `desc`: newest, biggest, Я→А; for yes/no keys the "yes" first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SortKey {
    pub by: SortField,
    #[serde(default)]
    pub desc: bool,
}

/// How a row looked when it was changed in the open list: it keeps its place by that
/// state until the list changes, so reading the top message of "unread first" does
/// not throw it down under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Pin {
    pub id: i64,
    pub unread: bool,
    pub flagged: bool,
}

/// Pins beyond these are ignored: the expression grows with each one.
const MAX_PINS: usize = 500;

/// `CASE m.id WHEN … THEN … ELSE <now> END`: pinned rows keep their earlier state.
/// Ids and states are numbers, written into the SQL as literals.
fn pinned(pins: &[Pin], state: fn(&Pin) -> bool, now: &str) -> String {
    if pins.is_empty() {
        return now.to_owned();
    }
    let mut sql = String::from("(CASE m.id");
    for p in pins.iter().take(MAX_PINS) {
        sql.push_str(&format!(" WHEN {} THEN {}", p.id, u8::from(state(p))));
    }
    sql.push_str(&format!(" ELSE {now} END)"));
    sql
}

/// `expr` gives each key's SQL; the newest first and the id
/// break ties, so pages follow each other without gaps or repeats.
fn order_by(sort: &[SortKey], expr: impl Fn(SortField) -> Option<String>, date: &str, id: &str) -> String {
    let mut parts = Vec::new();
    let mut by_date = false;
    for k in sort {
        let Some(e) = expr(k.by) else { continue };
        by_date |= k.by == SortField::Date;
        // Relevance has one direction: the best match first (bm25 is lower for it).
        let desc = if k.by == SortField::Relevance { false } else { k.desc };
        parts.push(format!("{e} {}", if desc { "DESC" } else { "ASC" }));
    }
    if !by_date {
        parts.push(format!("{date} DESC"));
    }
    parts.push(format!("{id} DESC"));
    parts.join(", ")
}

/// The WHERE of a list over `messages m JOIN folders f`, with its parameters.
fn list_filter(q: &ListQuery) -> (String, Vec<rusqlite::types::Value>) {
    let mut cond = String::from("1");
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(account) = &q.account_id {
        cond.push_str(" AND m.account_id = ?");
        args.push(account.clone().into());
    }
    if q.snoozed_only {
        cond.push_str(
            " AND EXISTS (SELECT 1 FROM snoozed s WHERE s.account_id = m.account_id AND s.message_id = m.message_id AND s.folder = m.folder)",
        );
    } else if q.followups_only {
        cond.push_str(&followups::list_condition(q.followup_status));
    } else {
        match (&q.folder, q.role) {
            (Some(folder), _) => {
                cond.push_str(" AND m.folder = ?");
                args.push(folder.clone().into());
            }
            (None, role) => {
                cond.push_str(" AND f.role = ?");
                args.push(role.unwrap_or(FolderRole::Inbox).as_str().to_owned().into());
            }
        }
    }
    let mut only = Vec::new();
    if q.unread_only {
        only.push("m.seen = 0");
    }
    if q.flagged_only {
        only.push("m.flagged = 1");
    }
    if !only.is_empty() {
        let only = only.join(" AND ");
        if q.keep_ids.is_empty() {
            cond.push_str(&format!(" AND {only}"));
        } else {
            let marks = vec!["?"; q.keep_ids.len()].join(",");
            cond.push_str(&format!(" AND ({only} OR m.id IN ({marks}))"));
            args.extend(q.keep_ids.iter().map(|&id| id.into()));
        }
    }
    if let Some(bulk) = q.bulk {
        cond.push_str(if bulk { " AND m.bulk = 1" } else { " AND m.bulk = 0" });
    }
    (cond, args)
}

/// What a search found in the cache: letters and their bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SearchTotals {
    pub count: u64,
    pub size: u64,
}

/// A search as SQL over `messages m` and its folder `f`: the FROM, the WHERE and its
/// parameters, numbered. `None` when the query asks for nothing.
struct SearchSql {
    from: &'static str,
    cond: String,
    args: Vec<rusqlite::types::Value>,
    /// There are words to match: the FROM has the full-text table and its MATCH.
    words: bool,
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass over the parts of the query: every branch appends to the same conditions and arguments, so a piece taken out would have to share both"
)]
fn search_sql(q: &SearchQuery, account_id: Option<&str>) -> Option<SearchSql> {
    // `account:` is resolved to an id by the caller; without one it would be no filter.
    if q.account.is_some() && account_id.is_none() {
        return None;
    }
    let mut terms: Vec<String> = Vec::new();
    let column = |terms: &mut Vec<String>, col: Option<&str>, value: &str| {
        for w in value.split_whitespace() {
            let w = w.replace('"', "");
            if w.is_empty() {
                continue;
            }
            terms.push(match col {
                Some(c) => format!("{c} : \"{w}\"*"),
                None => format!("\"{w}\"*"),
            });
        }
    };
    q.words.iter().for_each(|w| column(&mut terms, None, w));
    for w in &q.from {
        // `from:a|b` is a letter from either: each alternative's words together, the
        // alternatives apart (FTS5: AND binds tighter than OR).
        let alts = crate::query::alternatives(w);
        if alts.len() < 2 {
            column(&mut terms, Some("sender"), w);
            continue;
        }
        let groups: Vec<String> = alts
            .iter()
            .filter_map(|alt| {
                let mut own = Vec::new();
                column(&mut own, Some("sender"), alt);
                (!own.is_empty()).then(|| own.join(" AND "))
            })
            .collect();
        if !groups.is_empty() {
            terms.push(format!("({})", groups.join(" OR ")));
        }
    }
    q.to.iter().for_each(|w| column(&mut terms, Some("recipients"), w));
    q.subject.iter().for_each(|w| column(&mut terms, Some("subject"), w));

    let mut cond = String::from("(?1 IS NULL OR m.account_id = ?1)");
    let mut args: Vec<rusqlite::types::Value> = vec![account_id.map(str::to_owned).into()];
    // A mailbox named in the query is a filter; one the caller picked is only the scope.
    let mut filtered = q.account.is_some();
    let mut push = |cond: &mut String, sql: &str| {
        cond.push_str(sql);
        filtered = true;
    };
    if q.has_attachment {
        push(&mut cond, " AND m.has_attachments = 1");
    }
    if q.unread {
        push(&mut cond, " AND m.seen = 0");
    }
    if q.flagged {
        push(&mut cond, " AND m.flagged = 1");
    }
    if q.important {
        push(&mut cond, " AND m.importance = 1");
    }
    if let Some(t) = q.after {
        args.push(t.into());
        push(&mut cond, &format!(" AND m.date >= ?{}", args.len()));
    }
    if let Some(t) = q.before {
        args.push(t.into());
        push(&mut cond, &format!(" AND m.date < ?{}", args.len()));
    }
    if let Some(n) = q.larger {
        args.push(i64::try_from(n).unwrap_or(i64::MAX).into());
        push(&mut cond, &format!(" AND m.size > ?{}", args.len()));
    }
    if let Some(n) = q.smaller {
        args.push(i64::try_from(n).unwrap_or(i64::MAX).into());
        push(&mut cond, &format!(" AND m.size < ?{}", args.len()));
    }
    match &q.folder {
        // The folder named, by its name or role, and with `/*` the folders inside it.
        Some(folder) if q.subfolders => {
            args.push(folder.clone().into());
            let n = args.len();
            let role = role_word(folder).map(FolderRole::as_str).unwrap_or("");
            args.push(role.to_owned().into());
            push(
                &mut cond,
                &format!(
                    " AND EXISTS (SELECT 1 FROM folders p WHERE p.account_id = m.account_id
                        AND (p.name = ?{n} COLLATE NOCASE OR p.display_name = ?{n} COLLATE NOCASE OR p.role = ?{})
                        AND (p.name = m.folder OR (COALESCE(p.delimiter, '') != ''
                            AND substr(m.folder, 1, length(p.name) + length(p.delimiter)) = p.name || p.delimiter)))",
                    n + 1
                ),
            );
        }
        Some(folder) => {
            args.push(folder.clone().into());
            let n = args.len();
            let role = role_word(folder).map(FolderRole::as_str).unwrap_or("");
            args.push(role.to_owned().into());
            push(
                &mut cond,
                &format!(
                    " AND (f.name = ?{n} COLLATE NOCASE OR f.display_name = ?{n} COLLATE NOCASE OR f.role = ?{})",
                    n + 1
                ),
            );
        }
        None => cond.push_str(" AND COALESCE(f.role, '') NOT IN ('trash', 'junk')"),
    }
    // A label by its name: the keyword that carries it is the mailbox's own (`labels`),
    // and the message's keywords are kept as JSON. The keyword is found as a JSON value
    // (`json_each`), so one holding `"` or `\` is matched as it stands and not by a quoted
    // substring of the encoded array.
    for name in &q.label {
        args.push(name.clone().into());
        let n = args.len();
        push(
            &mut cond,
            &format!(
                " AND EXISTS (SELECT 1 FROM labels l WHERE l.account_id = m.account_id
                    AND l.name = ?{n} COLLATE NOCASE
                    AND EXISTS (SELECT 1 FROM json_each(m.keywords) WHERE json_each.value = l.keyword))"
            ),
        );
    }
    if terms.is_empty() && !filtered {
        return None;
    }
    if terms.is_empty() {
        return Some(SearchSql {
            from: "messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder",
            cond,
            args,
            words: false,
        });
    }
    args.push(terms.join(" AND ").into());
    Some(SearchSql {
        from: "search s JOIN messages m ON m.id = s.rowid JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder",
        cond: format!("search MATCH ?{} AND {cond}", args.len()),
        args,
        words: true,
    })
}

/// A letter of a conversation for its row in a list: id, Message-ID, sender, a draft, back
/// from waiting with the reply and not opened since.
type Letter = (i64, Option<String>, Option<String>, bool, bool, bool);

/// The letters of the conversations `keys` name (account, thread), each with its conversation's key,
/// oldest first: drafts and letters that came back from waiting are told apart from the rest.
fn thread_letters(conn: &Connection, keys: &[(&str, &str)]) -> Result<Vec<((String, String), Letter)>> {
    Ok(conn
        .prepare_cached(
            "SELECT m.account_id, m.thread, m.id, m.message_id, m.from_addr, COALESCE(f.role, '') = 'drafts',
                EXISTS (SELECT 1 FROM followups fu WHERE fu.park = 'returned' AND fu.noticed = 0
                    AND fu.account_id = m.account_id AND (fu.anchor = m.message_id OR fu.answer_id = m.message_id)),
                m.dmarc
             FROM json_each(?1) k
             CROSS JOIN messages m ON m.account_id = k.value ->> 0 AND m.thread = k.value ->> 1
             JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
             WHERE COALESCE(f.role, '') NOT IN ('trash', 'junk')
             ORDER BY k.key, m.date, m.id",
        )?
        .query_map([json_list(keys)], |r| {
            Ok((
                (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                (
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, bool>(6)?,
                    r.get::<_, bool>(7)?,
                ),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// What a list row says of its conversation: how many letters, who wrote and in what order,
/// whether a draft is in it and whether an answer came back from waiting.
fn describe_thread(row: &mut MessageRow, found: Vec<Letter>) {
    let mut seen = HashSet::new();
    let (mut count, mut draft) = (0, false);
    let mut senders: Vec<Addr> = Vec::new();
    let mut voices: Vec<Voice> = Vec::new();
    for (id, mid, from, is_draft, came, dmarc) in found {
        // Back from waiting with the reply, not opened since: the conversation says so.
        row.answer_came |= came;
        if is_draft {
            draft = true;
            continue;
        }
        // A letter to oneself sits in Inbox and in Sent: one letter.
        if !seen.insert(mid.unwrap_or_else(|| format!("#{id}"))) {
            continue;
        }
        count += 1;
        if let Some(a) = json_opt::<Addr>("messages", "from_addr", id, from.as_deref()) {
            if !senders.iter().any(|s| s.email.eq_ignore_ascii_case(&a.email)) {
                senders.push(a.clone());
            }
            // Oldest first: a writer who wrote again moves to the end.
            voices.retain(|v| !v.from.email.eq_ignore_ascii_case(&a.email));
            voices.push(Voice { from: a, dmarc, id });
        }
    }
    row.thread_count = count.max(1);
    row.thread_senders = senders;
    row.thread_voices = voices;
    row.thread_draft = draft;
}

/// Keys that are a column of the message itself.
fn message_sort_column(by: SortField) -> Option<&'static str> {
    Some(match by {
        SortField::Date => "m.date",
        SortField::Unread => "(m.seen = 0)",
        SortField::Flagged => "m.flagged",
        SortField::People => "(m.bulk = 0)",
        SortField::Sender => "m.sort_sender",
        SortField::Subject => "m.sort_subject",
        SortField::Size => "m.size",
        SortField::Attachments => "m.has_attachments",
        SortField::Relevance => return None,
    })
}

/// Which messages to show. An empty query is the unified inbox of all accounts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ListQuery {
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub account_id: Option<String>,
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub folder: Option<String>,
    /// Folder role across all accounts, e.g. every inbox. Defaults to inbox
    /// when no folder is given.
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub role: Option<FolderRole>,
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub unread_only: bool,
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub flagged_only: bool,
    /// Messages that stay in an unread or flagged list although they no longer
    /// match: the ones read or unflagged while it is open, as in Gmail.
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<i64>>", optional))]
    pub keep_ids: Vec<i64>,
    /// Only mail from people (`false`) or only lists and notifications (`true`).
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub bulk: Option<bool>,
    /// One row per conversation: its newest message, with the count.
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub threads: bool,
    /// Snoozed mail of every account, wherever it waits.
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub snoozed_only: bool,
    /// Sent mail with a wait for an answer: those still waiting, or `followup_status`.
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub followups_only: bool,
    #[cfg_attr(feature = "ts", ts(as = "Option<FollowupFilter>", optional))]
    pub followup_status: FollowupFilter,
    /// The order, first key first; newest first when empty.
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<SortKey>>", optional))]
    pub sort: Vec<SortKey>,
    /// Rows changed in the open list: they sort by their earlier state.
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Pin>>", optional))]
    pub pins: Vec<Pin>,
    #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
    pub limit: u32,
    #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
    pub offset: u32,
}

/// A message header fetched from the server, ready for the cache.
#[derive(Debug, Clone)]
pub struct NewMessage<'a> {
    pub uid: u32,
    pub summary: &'a Summary,
    /// INTERNALDATE, used when the Date header is missing or broken.
    pub fallback_date: i64,
    pub size: u32,
    pub flags: Flags,
    /// The message's own IMAP keywords (labels) as the fetch reported them.
    pub keywords: Vec<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
    /// A second connection the heavy reads use (list, search, folders). In WAL mode it
    /// reads the cache while a sync writes it, so a long read never holds the writer's
    /// lock and the other mailboxes keep answering. None for an in-memory cache, which
    /// has no file to open again: its reads share the writer's connection.
    read: Option<Mutex<Connection>>,
    /// Flags changed here and not yet stored on the server: a sync in between
    /// must not bring the old value back.
    pending: Mutex<HashMap<(String, String, u32), PendingFlags>>,
    /// Folders whose flag refusal the cache could not write down: only the full pass
    /// `Store::begin_flags_reconcile` starts may take one out.
    refused: Mutex<HashSet<(String, String)>>,
    /// The longest the connection was held at once, nanoseconds: every other call waits
    /// that long. See `take_longest_lock`.
    longest_lock: AtomicU64,
}

/// The connection, held: the time it is held counts in `Store::longest_lock`.
struct ConnGuard<'a> {
    conn: MutexGuard<'a, Connection>,
    since: Instant,
    longest: &'a AtomicU64,
}

impl Deref for ConnGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl DerefMut for ConnGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

impl Drop for ConnGuard<'_> {
    fn drop(&mut self) {
        let held = u64::try_from(self.since.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.longest.fetch_max(held, Ordering::Relaxed);
    }
}

/// SQLite's lower() and LIKE fold only ASCII: "иван" would not find "Иван". Every
/// connection that runs a search needs it, the read one included.
fn register_fold(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "fold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| s.to_lowercase())),
    )?;
    Ok(())
}

/// The read connection: the same settings and the `fold` function, and nothing that writes.
fn prepare_read(conn: &Connection) -> Result<()> {
    conn.execute_batch(READ_PRAGMAS)?;
    register_fold(conn)
}

/// Values the user set on one message, and how many changes still wait for the server.
#[derive(Debug, Default)]
struct PendingFlags {
    seen: Option<bool>,
    flagged: Option<bool>,
    answered: Option<bool>,
    waiting: u32,
}

impl PendingFlags {
    fn set(&mut self, change: FlagChange) {
        match change {
            FlagChange::Seen(v) => self.seen = Some(v),
            FlagChange::Flagged(v) => self.flagged = Some(v),
            FlagChange::Answered(v) | FlagChange::AnsweredAll(v) => self.answered = Some(v),
            // Depesha's own mark of a forward is kept apart (`marks`): the server's may go.
            FlagChange::Forwarded(_) => {}
        }
    }

    fn apply(&self, f: &mut Flags) {
        f.seen = self.seen.unwrap_or(f.seen);
        f.flagged = self.flagged.unwrap_or(f.flagged);
        f.answered = self.answered.unwrap_or(f.answered);
    }
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut store = Self::init(Connection::open(path)?)?;
        // A second connection for the heavy reads. Opened after the migrations, so it
        // reads the current shape, and read-only, so a stray write cannot slip through it.
        // A failure is not fatal: reads then share the writer's.
        if let Ok(read) =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            && prepare_read(&read).is_ok()
        {
            store.read = Some(Mutex::new(read));
        }
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        // Before anything writes to the file: a newer cache is left untouched.
        let version = user_version(&conn)?;
        if version > MIGRATIONS.len() as i64 {
            return Err(crate::Error::CacheTooNew {
                found: version,
                known: MIGRATIONS.len() as i64,
            });
        }
        conn.execute_batch(PRAGMAS)?;
        register_fold(&conn)?;
        migrate(&mut conn, MIGRATIONS)?;
        // A flag written here that the server never answered left the mark right and the
        // cache wrong: the pass after a restart reads every flag of such a folder.
        conn.execute_batch("UPDATE folders SET highest_modseq = 0 WHERE flags_state != 0;")?;
        // The list's preview text (#177) lives in a table of its own, made here and not
        // counted as a migration: `user_version` does not move, so a cache with it opens
        // in 0.8.2, which never reads it.
        snippets::schema(&conn)?;
        meeting_answers::schema(&conn)?;
        meeting_uids::schema(&conn)?;
        calendar_saved::schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            read: None,
            pending: Mutex::new(HashMap::new()),
            refused: Mutex::new(HashSet::new()),
            longest_lock: AtomicU64::new(0),
        })
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<(String, String, u32), PendingFlags>> {
        lock(&self.pending)
    }

    /// Never held while waiting for `conn` or `pending`; both may be held when it is taken.
    fn refused(&self) -> MutexGuard<'_, HashSet<(String, String)>> {
        lock(&self.refused)
    }

    fn is_refused(&self, account_id: &str, folder: &str) -> bool {
        self.refused().contains(&(account_id.to_owned(), folder.to_owned()))
    }

    /// The connection the heavy reads use: a second one when the cache is a file (WAL
    /// lets it read while a sync writes), the writer's otherwise. Writes and the reads
    /// that must not race one stay on `conn()`.
    fn read(&self) -> MutexGuard<'_, Connection> {
        match &self.read {
            Some(read) => lock(read),
            None => lock(&self.conn),
        }
    }

    /// Asked before an `UPDATE` that usually changes nothing, so that it does not wait for the
    /// writer. The guard is gone on return: in memory it is the writer's own lock.
    fn any_row(&self, sql: &str, params: impl rusqlite::Params) -> Result<bool> {
        Ok(self.read().query_row(sql, params, |_| Ok(())).optional()?.is_some())
    }

    /// Runs `sql` on the cache to break it, for the tests of what the rules do when it fails.
    #[cfg(test)]
    pub(crate) fn break_for_test(&self, sql: &str) {
        self.conn().execute_batch(sql).unwrap();
    }

    fn conn(&self) -> ConnGuard<'_> {
        ConnGuard {
            // A panic while holding the lock leaves SQLite consistent: every write is a transaction.
            conn: lock(&self.conn),
            since: Instant::now(),
            longest: &self.longest_lock,
        }
    }

    /// The longest one call held the cache since the previous ask, the opening aside:
    /// how long opening a letter could have waited.
    pub fn take_longest_lock(&self) -> Duration {
        Duration::from_nanos(self.longest_lock.swap(0, Ordering::Relaxed))
    }

    /// Stores the folders the server listed, losing none: a list that may be cut short is
    /// no proof of a folder's absence (`sync::apply_folder_list` asks the server).
    pub fn upsert_folders(&self, account_id: &str, folders: &[Folder]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut upsert = tx.prepare(
                "INSERT INTO folders (account_id, name, display_name, delimiter, role, selectable, hidden)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (account_id, name) DO UPDATE SET
                    display_name = excluded.display_name, delimiter = excluded.delimiter,
                    role = excluded.role, selectable = excluded.selectable, hidden = excluded.hidden",
            )?;
            for f in folders {
                upsert.execute(params![
                    account_id,
                    f.name,
                    f.display_name,
                    f.delimiter,
                    f.role.map(FolderRole::as_str),
                    f.selectable,
                    f.hidden
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Names of the account's folders in the cache.
    pub fn cached_folder_names(&self, account_id: &str) -> Result<Vec<String>> {
        let conn = self.read();
        let names = conn
            .prepare("SELECT name FROM folders WHERE account_id = ?1")?
            .query_map([account_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(names)
    }

    /// Takes the folders out of the cache with their letters.
    pub fn drop_folders(&self, account_id: &str, names: &[String]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for name in names {
            tx.execute(
                "DELETE FROM folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, name],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores the server's folder list; folders gone from the server lose their cache.
    pub fn replace_folders(&self, account_id: &str, folders: &[Folder]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut upsert = tx.prepare(
                "INSERT INTO folders (account_id, name, display_name, delimiter, role, selectable, hidden)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (account_id, name) DO UPDATE SET
                    display_name = excluded.display_name, delimiter = excluded.delimiter,
                    role = excluded.role, selectable = excluded.selectable, hidden = excluded.hidden",
            )?;
            for f in folders {
                upsert.execute(params![
                    account_id,
                    f.name,
                    f.display_name,
                    f.delimiter,
                    f.role.map(FolderRole::as_str),
                    f.selectable,
                    f.hidden
                ])?;
            }
            let names: Vec<&str> = folders.iter().map(|f| f.name.as_str()).collect();
            let existing: Vec<String> = tx
                .prepare("SELECT name FROM folders WHERE account_id = ?1")?
                .query_map([account_id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for name in existing.iter().filter(|n| !names.contains(&n.as_str())) {
                tx.execute(
                    "DELETE FROM folders WHERE account_id = ?1 AND name = ?2",
                    params![account_id, name],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn folders(&self, account_id: Option<&str>) -> Result<Vec<FolderInfo>> {
        // The counts are kept in `folders` (v16): asking is a scan of the folder rows
        // alone, never of every message. Read on the read connection, so a sync writing
        // the cache does not hold it up.
        let conn = self.read();
        let mut stmt = conn.prepare(
            "SELECT f.account_id, f.name, f.display_name, f.delimiter, f.role, f.selectable, f.hidden,
                    f.total, f.unread
             FROM folders f
             WHERE ?1 IS NULL OR f.account_id = ?1
             ORDER BY f.account_id,
                CASE f.role WHEN 'inbox' THEN 0 WHEN 'snoozed' THEN 1 WHEN 'drafts' THEN 2 WHEN 'sent' THEN 3
                            WHEN 'archive' THEN 4 WHEN 'junk' THEN 5 WHEN 'trash' THEN 6 ELSE 7 END,
                f.display_name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([account_id], |r| {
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

    pub fn folder_by_role(&self, account_id: &str, role: FolderRole) -> Result<Option<String>> {
        Ok(self
            .read()
            .query_row(
                "SELECT name FROM folders WHERE account_id = ?1 AND role = ?2",
                params![account_id, role.as_str()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// `(uidvalidity, last_uid)` seen at the previous sync.
    pub fn folder_state(&self, account_id: &str, folder: &str) -> Result<(u32, u32)> {
        Ok(self
            .conn()
            .query_row(
                "SELECT uidvalidity, last_uid FROM folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, folder],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((0, 0)))
    }

    pub fn set_folder_state(&self, account_id: &str, folder: &str, uidvalidity: u32, last_uid: u32) -> Result<()> {
        self.conn().execute(
            "UPDATE folders SET uidvalidity = ?3, last_uid = ?4 WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder, uidvalidity, last_uid],
        )?;
        Ok(())
    }

    /// Where incremental sync of the folder resumes; `modseq == 0` when the next pass is full.
    pub fn modseq_mark(&self, account_id: &str, folder: &str) -> Result<ModSeqMark> {
        let conn = self.conn();
        let stored: Option<(i64, u32, u32, i64)> = conn
            .query_row(
                "SELECT highest_modseq, modseq_exists, modseq_uidnext, flags_state FROM folders
                 WHERE account_id = ?1 AND name = ?2",
                params![account_id, folder],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((modseq, exists, uid_next, state)) = stored else {
            return Ok(ModSeqMark::default());
        };
        let pending = self.pending();
        let waiting = pending.keys().any(|(a, f, _)| a == account_id && f == folder);
        // A waiting write keeps the mark and its optimistic flags. A refused folder, one whose
        // write nothing confirmed, and one a full pass is reading are all due a full pass.
        let full = match state {
            FLAGS_UNCONFIRMED => !waiting,
            FLAGS_REFUSED | FLAGS_RECONCILING => true,
            _ => false,
        };
        // A refusal the cache could not write down is no less a refusal.
        let full = full || self.is_refused(account_id, folder);
        Ok(ModSeqMark {
            modseq: if full { 0 } else { modseq as u64 },
            exists,
            uid_next,
        })
    }

    /// Saved after a pass has done all it read: an interrupted one is repeated. Only the pass
    /// that read every flag of the folder clears it, and only while nothing waits in it.
    pub fn set_modseq_mark(&self, account_id: &str, folder: &str, mark: ModSeqMark) -> Result<()> {
        // RFC 7162 keeps mod-sequences below 2^63; a larger one would read back negative.
        let modseq = i64::try_from(mark.modseq).unwrap_or(0);
        let conn = self.conn();
        // A change written after this pass is not what it read, and neither is a refusal it
        // never saw: its folder keeps what it asked for.
        let pending = self.pending();
        let refused = self.refused();
        let reconciled = !pending.keys().any(|(a, f, _)| a == account_id && f == folder)
            && !refused.contains(&(account_id.to_owned(), folder.to_owned()));
        conn.execute(
            "UPDATE folders SET highest_modseq = ?3, modseq_exists = ?4, modseq_uidnext = ?5,
                 flags_state = CASE WHEN ?6 AND flags_state = ?7 THEN ?8 ELSE flags_state END
             WHERE account_id = ?1 AND name = ?2",
            params![
                account_id,
                folder,
                modseq,
                mark.exists,
                mark.uid_next,
                reconciled,
                FLAGS_RECONCILING,
                FLAGS_CLEAN
            ],
        )?;
        Ok(())
    }

    /// The server stored a flag change: the folder is clean once no other change waits in it.
    pub fn confirm_flags(&self, account_id: &str, folder: &str) -> Result<()> {
        let conn = self.conn();
        // A change written after this look is not the one confirmed, nor is a refusal this
        // process could not write down: the folder stays dirty for both.
        let pending = self.pending();
        let refused = self.refused();
        if pending.keys().any(|(a, f, _)| a == account_id && f == folder)
            || refused.contains(&(account_id.to_owned(), folder.to_owned()))
        {
            return Ok(());
        }
        conn.execute(
            "UPDATE folders SET flags_state = ?3 WHERE account_id = ?1 AND name = ?2 AND flags_state = ?4",
            params![account_id, folder, FLAGS_CLEAN, FLAGS_UNCONFIRMED],
        )?;
        Ok(())
    }

    /// A full pass over the folder's flags is starting: a broken one repeats, and a refusal
    /// that comes while it runs is not cleared by its end.
    pub fn begin_flags_reconcile(&self, account_id: &str, folder: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE folders SET highest_modseq = 0,
                 flags_state = CASE WHEN flags_state IN (?3, ?4) THEN ?5 ELSE flags_state END
             WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder, FLAGS_UNCONFIRMED, FLAGS_REFUSED, FLAGS_RECONCILING],
        )?;
        // The pass that began reads every flag: what this process refused is its work now.
        self.refused().remove(&(account_id.to_owned(), folder.to_owned()));
        Ok(())
    }

    /// The server refused a flag change: only a pass over every flag can undo the local write.
    pub fn fail_flags(&self, account_id: &str, folder: &str) -> Result<()> {
        // Before the write: a cache that cannot take the refusal still owes a full pass.
        self.refused().insert((account_id.to_owned(), folder.to_owned()));
        self.conn().execute(
            "UPDATE folders SET flags_state = ?3 WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder, FLAGS_REFUSED],
        )?;
        Ok(())
    }

    /// Lowest and highest cached UID of the folder.
    pub fn uid_range(&self, account_id: &str, folder: &str) -> Result<Option<(u32, u32)>> {
        let (min, max): (Option<u32>, Option<u32>) = self.conn().query_row(
            "SELECT min(uid), max(uid) FROM messages WHERE account_id = ?1 AND folder = ?2",
            params![account_id, folder],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(min.zip(max))
    }

    /// Forgets the messages of a folder, all or none of them. Flags the user set on them
    /// no longer hold: a new message may come under the same UID.
    pub fn clear_folder(&self, account_id: &str, folder: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        clear_folder(&tx, account_id, folder)?;
        tx.commit()?;
        drop(conn);
        self.forget_flags(account_id, Some(folder));
        Ok(())
    }

    /// Forgets what the process holds about the flags of a folder, or of the whole account.
    fn forget_flags(&self, account_id: &str, folder: Option<&str>) {
        self.pending()
            .retain(|(a, f, _), _| a != account_id || folder.is_some_and(|folder| f != folder));
        self.refused()
            .retain(|(a, f)| a != account_id || folder.is_some_and(|folder| f != folder));
    }

    /// Lowest UID of the contiguous range synced from the newest end. Messages below it
    /// may be cached individually (server search) without closing the gap.
    pub fn window_start(&self, account_id: &str, folder: &str) -> Result<u32> {
        Ok(self
            .conn()
            .query_row(
                "SELECT oldest_uid FROM folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, folder],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn set_window_start(&self, account_id: &str, folder: &str, uid: u32) -> Result<()> {
        self.conn().execute(
            "UPDATE folders SET oldest_uid = ?3 WHERE account_id = ?1 AND name = ?2",
            params![account_id, folder, uid],
        )?;
        Ok(())
    }

    pub fn known_uids(&self, account_id: &str, folder: &str) -> Result<Vec<u32>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT uid FROM messages WHERE account_id = ?1 AND folder = ?2")?;
        let uids = stmt.query_map(params![account_id, folder], |r| r.get(0))?;
        Ok(uids.collect::<Result<_, _>>()?)
    }

    pub(crate) fn cached_headers(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<Vec<(u32, i64, bool)>> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(
            "SELECT m.uid, m.id, s.message_id IS NOT NULL FROM json_each(?3) j
             CROSS JOIN messages m ON m.account_id = ?1 AND m.folder = ?2 AND m.uid = j.value
             LEFT JOIN snippets s ON s.message_id = m.id",
        )?;
        let rows = stmt.query_map(params![account_id, folder, json_list(uids)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn insert_message(&self, account_id: &str, folder: &str, msg: &NewMessage<'_>) -> Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id = insert_message(&tx, account_id, folder, msg)?;
        // A letter that arrives by a move carries the labels remembered here (#201): the merge
        // a flags pass makes, in this transaction, or the list shows it without them.
        labels::merge_keywords(&tx, account_id, folder, &[(msg.uid, msg.keywords.clone())])?;
        tx.commit()?;
        Ok(id)
    }

    /// Headers of one fetch in one commit, all or none of them: a failure half way
    /// leaves no part of the batch, and the folder's state is written after it.
    pub fn insert_messages(&self, account_id: &str, folder: &str, msgs: &[NewMessage<'_>]) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let ids = msgs
            .iter()
            .map(|m| insert_message(&tx, account_id, folder, m))
            .collect::<Result<_>>()?;
        let keywords: Vec<(u32, Vec<String>)> = msgs.iter().map(|m| (m.uid, m.keywords.clone())).collect();
        labels::merge_keywords(&tx, account_id, folder, &keywords)?;
        tx.commit()?;
        Ok(ids)
    }

    /// Flags from the server. A change the user made here and the server has not
    /// stored yet keeps its value: the server's is the one from before it.
    pub fn update_flags(&self, account_id: &str, folder: &str, flags: &[(u32, Flags)]) -> Result<usize> {
        let flags = self.with_pending(account_id, folder, flags.iter().copied());
        let conn = self.conn();
        let flags = with_local_seen(&conn, account_id, folder, flags)?;
        write_flags(&conn, account_id, folder, &flags)
    }

    /// Flags with the changes still waiting for the server on top.
    fn with_pending(
        &self,
        account_id: &str,
        folder: &str,
        flags: impl Iterator<Item = (u32, Flags)>,
    ) -> Vec<(u32, Flags)> {
        let pending = self.pending();
        flags
            .map(|(uid, mut f)| {
                if let Some(p) = pending.get(&(account_id.to_owned(), folder.to_owned(), uid)) {
                    p.apply(&mut f);
                }
                (uid, f)
            })
            .collect()
    }

    /// A flag changed by the user: cached at once and held against syncs until
    /// `settle_flags` reports the server's answer.
    /// Nothing is held when the cache could not be written: the change never reaches
    /// the server, and syncs must not hide the server's flags.
    pub fn change_flags(&self, account_id: &str, folder: &str, uids: &[u32], change: FlagChange) -> Result<usize> {
        let written = self.hold_flags(account_id, folder, uids, change);
        if written.is_err() {
            self.settle_flags(account_id, folder, uids);
        }
        written
    }

    fn hold_flags(&self, account_id: &str, folder: &str, uids: &[u32], change: FlagChange) -> Result<usize> {
        {
            let mut pending = self.pending();
            for &uid in uids {
                let p = pending
                    .entry((account_id.to_owned(), folder.to_owned(), uid))
                    .or_default();
                p.set(change);
                p.waiting += 1;
            }
        }
        // Read and written under one hold of the cache, the UIDs in one query. The state of
        // the folder goes in with them: a write that could not be cached leaves neither.
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let cached = cached_flags(&tx, account_id, folder, uids)?;
        let flags = self.with_pending(account_id, folder, cached.into_iter());
        let written = write_flags(&tx, account_id, folder, &flags)?;
        if !uids.is_empty() {
            tx.execute(
                "UPDATE folders SET flags_state = MAX(flags_state, ?3) WHERE account_id = ?1 AND name = ?2",
                params![account_id, folder, FLAGS_UNCONFIRMED],
            )?;
        }
        tx.commit()?;
        Ok(written)
    }

    /// The server answered one `change_flags`: syncs bring its flags again.
    pub fn settle_flags(&self, account_id: &str, folder: &str, uids: &[u32]) {
        let mut pending = self.pending();
        for &uid in uids {
            let key = (account_id.to_owned(), folder.to_owned(), uid);
            if let Some(p) = pending.get_mut(&key) {
                p.waiting = p.waiting.saturating_sub(1);
                if p.waiting == 0 {
                    pending.remove(&key);
                }
            }
        }
    }

    pub fn remove_uids(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut removed = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM messages WHERE account_id = ?1 AND folder = ?2 AND uid = ?3")?;
            let mut labels =
                tx.prepare("DELETE FROM local_labels WHERE account_id = ?1 AND folder = ?2 AND uid = ?3")?;
            for uid in uids {
                removed += stmt.execute(params![account_id, folder, uid])?;
                labels.execute(params![account_id, folder, uid])?;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    pub fn list(&self, q: &ListQuery) -> Result<Vec<MessageRow>> {
        self.list_with_groups(q, None)
    }

    /// With local message IDs, return their conversations as they appear in this view, across all pages.
    pub fn list_with_groups(&self, q: &ListQuery, group_ids: Option<&[i64]>) -> Result<Vec<MessageRow>> {
        let (mut cond, mut args) = list_filter(q);
        if let Some(ids) = group_ids {
            cond.push_str(
                " AND (m.account_id, m.thread) IN (SELECT target.account_id, target.thread FROM json_each(?) j
                 CROSS JOIN messages target ON target.id = j.value)",
            );
            args.push(json_list(ids).into());
            args.push((-1_i64).into());
            args.push(0_i64.into());
        } else {
            args.push(i64::from(if q.limit == 0 { 100 } else { q.limit }).into());
            args.push(i64::from(q.offset).into());
        }
        // The list is the heaviest read: on the read connection, off the writer's lock.
        let conn = self.read();
        if q.threads || group_ids.is_some() {
            Self::list_threads(&conn, q, &cond, args)
        } else {
            Self::list_messages(&conn, q, &cond, args)
        }
    }

    /// How many letters the list would hold: a count of its own, without reading the rows.
    pub fn count(&self, q: &ListQuery) -> Result<u32> {
        let (cond, args) = list_filter(q);
        let from = "messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder";
        let sql = format!("SELECT COUNT(*) FROM {from} WHERE {cond}");
        let conn = self.read();
        let n: i64 = conn.query_row(&sql, params_from_iter(args), |r| r.get(0))?;
        Ok(u32::try_from(n).unwrap_or(0))
    }

    /// The list as letters, one row each.
    fn list_messages(
        conn: &Connection,
        q: &ListQuery,
        cond: &str,
        args: Vec<rusqlite::types::Value>,
    ) -> Result<Vec<MessageRow>> {
        let from = "messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder";
        let unread = pinned(&q.pins, |p| p.unread, "(m.seen = 0)");
        let flagged = pinned(&q.pins, |p| p.flagged, "m.flagged");
        let order = order_by(
            &q.sort,
            |by| {
                Some(match by {
                    SortField::Date => "m.date".into(),
                    SortField::Unread => unread.clone(),
                    SortField::Flagged => flagged.clone(),
                    SortField::Relevance => return None,
                    other => message_sort_column(other)?.into(),
                })
            },
            "m.date",
            "m.id",
        );
        let sql = format!("SELECT {COLUMNS} FROM {from} WHERE {cond} ORDER BY {order} LIMIT ? OFFSET ?");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), message_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The list as conversations: one row for each, stood for by its newest letter.
    fn list_threads(
        conn: &Connection,
        q: &ListQuery,
        cond: &str,
        args: Vec<rusqlite::types::Value>,
    ) -> Result<Vec<MessageRow>> {
        let unread = pinned(&q.pins, |p| p.unread, "(m.seen = 0)");
        let flagged = pinned(&q.pins, |p| p.flagged, "m.flagged");
        // The newest message stands for its conversation: SQLite takes bare columns
        // from the row that holds the MAX, as long as it is the only MIN/MAX in the
        // query (hence SUM for flags). The row is unread or flagged when any message is.
        // A conversation stands where its last incoming letter puts it: my answer does not
        // move it up. In Sent my letters date it; where nothing counts as incoming (Trash,
        // Junk, Drafts), its newest letter does.
        // Sorting looks at the whole conversation: unread or flagged when any letter is,
        // its size is the sum; sender and subject are the newest letter's.
        // The newest letters of the conversation in every folder come from `threads`,
        // one lookup per conversation; the folder itself is grouped from its index.
        // Ordering needs every conversation of the folder: the newest letter elsewhere
        // can put any of them on top. Columns of the message itself are read only when
        // the order looks at them, and for the page alone.
        let by_message = q
            .sort
            .iter()
            .any(|k| matches!(k.by, SortField::Sender | SortField::Subject | SortField::People));
        let order = order_by(
            &q.sort,
            |by| {
                Some(match by {
                    SortField::Date => "last".into(),
                    SortField::Unread => "(g.s_unread > 0)".into(),
                    SortField::Flagged => "(g.s_flagged > 0)".into(),
                    SortField::Size => "g.s_size".into(),
                    SortField::Attachments => "(g.s_files > 0)".into(),
                    SortField::Relevance => return None,
                    other => message_sort_column(other)?.into(),
                })
            },
            "last",
            "g.id",
        );
        let message = if by_message {
            "JOIN messages m ON m.id = g.id"
        } else {
            ""
        };
        // Folders first: each folder's messages come from the index that has every column
        // the grouping reads, not row by row from the table.
        let sql = format!(
            "WITH g AS (
                SELECT m.id AS id, m.account_id AS account_id, m.thread AS thread, f.role AS role,
                    MAX(m.date) AS date, SUM(m.seen = 0) AS unread, SUM(m.flagged) AS flagged,
                    SUM({unread}) AS s_unread, SUM({flagged}) AS s_flagged, SUM(m.size) AS s_size,
                    SUM(m.has_attachments) AS s_files
                FROM folders f CROSS JOIN messages m ON m.account_id = f.account_id AND m.folder = f.name
                WHERE {cond} GROUP BY m.account_id, m.thread
             )
             SELECT g.id, g.unread, g.flagged,
                CASE WHEN COALESCE(g.role, '') = 'sent' THEN g.date
                     ELSE COALESCE(t.incoming, t.latest, g.date) END AS last, g.s_size
             FROM g LEFT JOIN threads t ON t.account_id = g.account_id AND t.thread = g.thread
                {message}
             ORDER BY {order} LIMIT ? OFFSET ?"
        );
        let page: Vec<(i64, i64, i64, i64, u64)> = conn
            .prepare(&sql)?
            .query_map(params_from_iter(args), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, unsigned(r.get(4)?)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let ids: Vec<i64> = page.iter().map(|p| p.0).collect();
        let mut rows: Vec<MessageRow> = conn
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM json_each(?1) j CROSS JOIN messages m ON m.id = j.value ORDER BY j.key"
            ))?
            .query_map([json_list(&ids)], message_row)?
            .collect::<rusqlite::Result<_>>()?;
        for (row, &(_, unread, flagged, last, size)) in rows.iter_mut().zip(&page) {
            row.flags.seen = unread == 0;
            row.flags.flagged = flagged > 0;
            row.thread_date = last;
            row.thread_size = size;
        }

        // The letters of every conversation on the page, in one query.
        let keys: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.account_id.as_str(), r.thread.as_str()))
            .collect();
        let mut letters: HashMap<(String, String), Vec<Letter>> = HashMap::new();
        let found = thread_letters(conn, &keys)?;
        for (key, letter) in found {
            letters.entry(key).or_default().push(letter);
        }
        for row in &mut rows {
            let found = letters
                .remove(&(row.account_id.clone(), row.thread.clone()))
                .unwrap_or_default();
            describe_thread(row, found);
        }
        Ok(rows)
    }

    /// The whole conversation, oldest first, from every folder but the trash and spam.
    pub fn thread(&self, account_id: &str, thread: &str) -> Result<Vec<MessageRow>> {
        let conn = self.read();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
             WHERE m.account_id = ?1 AND m.thread = ?2 AND COALESCE(f.role, '') NOT IN ('trash', 'junk')
             ORDER BY m.date, m.id"
        ))?;
        // A letter to oneself sits in Inbox and Sent with one Message-ID: both are
        // returned, actions need every copy; the GUI shows one.
        let rows = stmt.query_map(params![account_id, thread], message_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn unsubscribe_of(&self, id: i64) -> Result<Option<Unsubscribe>> {
        let json: Option<String> = self
            .conn()
            .query_row("SELECT unsubscribe FROM messages WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .flatten();
        json.map(|j| json_col("messages", "unsubscribe", id, &j).map_err(|_| crate::Error::Unreadable))
            .transpose()
    }

    /// The letter of the folder with this Message-ID; of duplicates the newest (the highest UID).
    pub fn find_by_message_id(&self, account_id: &str, folder: &str, message_id: &str) -> Result<Option<MessageRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM messages m WHERE m.account_id = ?1 AND m.folder = ?2 AND m.message_id = ?3
                     ORDER BY m.uid DESC LIMIT 1"
                ),
                params![account_id, folder, message_id.trim_matches(['<', '>'])],
                message_row,
            )
            .optional()?)
    }

    /// The id of a cached letter with this Message-ID anywhere in the account. A waiting
    /// for a reply is countable and cancellable only while its letter is in the cache
    /// (`followups_count`), so after a copy into Sent this is the check that it landed.
    pub fn find_any_by_message_id(&self, account_id: &str, message_id: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 LIMIT 1",
                params![account_id, message_id.trim_matches(['<', '>'])],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// A cached letter with this Message-ID and the folder it is in. A letter kept in
    /// several folders (a copy to oneself) has one copy in each: `folder` names the one
    /// to prefer, so a notification opens the copy it was about rather than any other.
    pub fn find_by_message_id_any(
        &self,
        account_id: &str,
        message_id: &str,
        folder: Option<&str>,
    ) -> Result<Option<(i64, String)>> {
        let mid = message_id.trim_matches(['<', '>']);
        let row = |r: &Row<'_>| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?));
        if let Some(folder) = folder {
            let in_folder = self
                .read()
                .query_row(
                    "SELECT id, folder FROM messages WHERE account_id = ?1 AND message_id = ?2 AND folder = ?3 LIMIT 1",
                    params![account_id, mid, folder],
                    row,
                )
                .optional()?;
            if in_folder.is_some() {
                return Ok(in_folder);
            }
        }
        Ok(self
            .read()
            .query_row(
                "SELECT id, folder FROM messages WHERE account_id = ?1 AND message_id = ?2 LIMIT 1",
                params![account_id, mid],
                row,
            )
            .optional()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<MessageRow>> {
        Ok(self
            .read()
            .query_row(
                &format!("SELECT {COLUMNS} FROM messages m WHERE m.id = ?1"),
                [id],
                message_row,
            )
            .optional()?)
    }

    /// A message with the UIDVALIDITY of its folder, read at once: a sync renumbering the
    /// folder cannot come between them. For actions on the server by UID.
    pub fn get_at(&self, id: i64) -> Result<Option<(MessageRow, u32)>> {
        Ok(self
            .read()
            .query_row(
                &format!(
                    "SELECT {COLUMNS}, f.uidvalidity FROM messages m
                     JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
                     WHERE m.id = ?1"
                ),
                [id],
                |r| Ok((message_row(r)?, r.get(COLUMN_COUNT)?)),
            )
            .optional()?)
    }

    /// `get_at` of many messages in one query, in the order of `ids`; unknown ids are skipped.
    pub fn get_many_at(&self, ids: &[i64]) -> Result<Vec<(MessageRow, u32)>> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {COLUMNS}, f.uidvalidity FROM json_each(?1) j
             CROSS JOIN messages m ON m.id = j.value
             JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
             ORDER BY j.key"
        ))?;
        let rows = stmt.query_map([json_list(ids)], |r| Ok((message_row(r)?, r.get(COLUMN_COUNT)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn find_by_uid(&self, account_id: &str, folder: &str, uid: u32) -> Result<Option<MessageRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM messages m WHERE m.account_id = ?1 AND m.folder = ?2 AND m.uid = ?3"),
                params![account_id, folder, uid],
                message_row,
            )
            .optional()?)
    }

    pub fn body(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .read()
            .query_row("SELECT raw FROM bodies WHERE message_id = ?1", [id], |r| r.get(0))
            .optional()?)
    }

    /// Queues an answer to the invitation with this Message-ID, to leave at `due`; false when
    /// the one queued is being sent just now.
    pub fn queue_meeting_answer(
        &self,
        account_id: &str,
        message_id: &str,
        answer: crate::calendar::Answer,
        due: i64,
    ) -> Result<bool> {
        meeting_answers::queue(&self.conn(), account_id, message_id, answer, due)
    }

    /// Takes a queued answer back; false when none waits, or it is being sent.
    pub fn cancel_meeting_answer(&self, account_id: &str, message_id: &str) -> Result<bool> {
        meeting_answers::cancel(&self.conn(), account_id, message_id)
    }

    /// Queued answers that are not being sent, the earliest due first.
    pub fn waiting_meeting_answers(&self) -> Result<Vec<PendingAnswer>> {
        meeting_answers::waiting(&self.conn())
    }

    /// Answers that have not left, also those being sent.
    pub fn unsent_meeting_answers(&self) -> Result<Vec<PendingAnswer>> {
        meeting_answers::unsent(&self.conn())
    }

    /// Takes a queued answer to send it; false when it was cancelled or taken meanwhile.
    pub fn claim_meeting_answer(&self, account_id: &str, message_id: &str) -> Result<bool> {
        meeting_answers::claim(&self.conn(), account_id, message_id)
    }

    /// The answer left at `at`: it is what the reader answered now, and it no longer waits.
    pub fn meeting_answer_sent(
        &self,
        account_id: &str,
        message_id: &str,
        answer: crate::calendar::Answer,
        at: i64,
    ) -> Result<()> {
        meeting_answers::sent(&mut self.conn(), account_id, message_id, answer, at)
    }

    /// The answer due at `due` did not leave: the previous one stands again. False when it is
    /// not waiting any more: it left after all.
    pub fn meeting_answer_failed(&self, account_id: &str, message_id: &str, due: i64) -> Result<bool> {
        meeting_answers::failed(&self.conn(), account_id, message_id, due)
    }

    /// Takes out the answers a quit cut short; whether they left is not known.
    pub fn take_interrupted_meeting_answers(&self) -> Result<Vec<PendingAnswer>> {
        meeting_answers::take_interrupted(&self.conn())
    }

    /// What the reader answered to the invitation with this Message-ID, queued or sent.
    pub fn meeting_answer(&self, account_id: &str, message_id: &str) -> Result<Option<crate::calendar::Answer>> {
        meeting_answers::of(&self.read(), account_id, message_id)
    }

    /// The letter of the mailbox that brought the calendar's meeting `uid`, as `(id, Message-ID)`;
    /// see `meeting_uids::letter` for which one of several.
    pub fn meeting_letter(&self, account_id: &str, uid: &str) -> Result<Option<(i64, String)>> {
        meeting_uids::letter(&self.read(), account_id, uid)
    }

    /// Of the calendar's meetings `uids` of the mailbox, those its newest letter about them cancels,
    /// with that letter's `SEQUENCE`; see `meeting_uids::cancelled`.
    pub fn cancelled_meetings(&self, account_id: &str, uids: &[&str]) -> Result<HashMap<String, u32>> {
        meeting_uids::cancelled(&self.read(), account_id, uids)
    }

    /// One round of indexing the meetings of the bodies cached before the index: `batch` bodies
    /// are looked at. Returns how many letters it indexed and whether the cache is done.
    pub fn backfill_meeting_uids(&self, batch: u32) -> Result<(usize, bool)> {
        let Some(cursor) = meeting_uids::backfill_cursor(&self.conn())? else {
            return Ok((0, true));
        };
        // Bodies are read and parsed outside the writer's lock; the write is one short transaction.
        let found = meeting_uids::backfill_round(&self.read(), cursor, batch)?;
        let meetings: Vec<(i64, meeting_uids::About)> = found
            .iter()
            .filter_map(|(id, raw)| Some((*id, meeting_uids::uid_of(raw.as_deref()?)?)))
            .collect();
        let done = found.len() < batch as usize;
        let last = found.last().map_or(cursor, |f| f.0);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (id, meeting) in &meetings {
            meeting_uids::save(&tx, *id, Some(meeting))?;
        }
        meeting_uids::backfill_mark(&tx, last, done)?;
        tx.commit()?;
        Ok((meetings.len(), done))
    }

    /// Keeps the calendar's `body` of the mailbox's window `start`..`end` (unix seconds), saved at
    /// `saved_at`; only the mailbox's 64 newest windows stay.
    pub fn save_calendar_window(
        &self,
        account_id: &str,
        start: i64,
        end: i64,
        saved_at: i64,
        body: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        calendar_saved::save(&tx, account_id, start, end, saved_at, body)?;
        tx.commit()?;
        Ok(())
    }

    /// The body of the mailbox's newest saved window that covers `from`..`to` (unix seconds).
    pub fn calendar_window(&self, account_id: &str, from: i64, to: i64) -> Result<Option<String>> {
        calendar_saved::covering(&self.read(), account_id, from, to)
    }

    /// Rewrites the bodies of the mailbox's saved windows in one transaction: `rewrite` gets each
    /// body and gives the new one, or none to leave it. The windows keep their time.
    pub fn rewrite_calendar_windows(
        &self,
        account_id: &str,
        rewrite: impl FnMut(&str) -> Option<String>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        calendar_saved::rewrite(&tx, account_id, rewrite)?;
        tx.commit()?;
        Ok(())
    }

    /// Drops the saved windows of every mailbox not in `account_ids`.
    pub fn keep_calendar_windows_of(&self, account_ids: &[&str]) -> Result<()> {
        calendar_saved::keep_only(&self.conn(), account_ids)
    }

    /// The letter's text for the list (#177), or none when it was never read.
    pub fn snippet(&self, id: i64) -> Result<Option<String>> {
        snippets::of(&self.read(), id)
    }

    /// Stores one letter's text for the list (#177).
    pub fn save_snippet(&self, id: i64, text: &str) -> Result<()> {
        snippets::save(&self.conn(), id, text)
    }

    /// Stores the texts a sync read, all of them or none.
    pub fn save_snippets(&self, items: &[(i64, String)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (id, text) in items {
            snippets::save(&tx, *id, text)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Letters of a folder with no text read yet, newest first: what the background
    /// backfill asks the server for. `limit` bounds one round.
    pub fn snippets_missing(&self, account_id: &str, folder: &str, limit: u32) -> Result<Vec<(i64, u32)>> {
        snippets::missing(&self.read(), account_id, folder, limit)
    }

    /// How many letters of a folder have no text read yet.
    pub fn snippets_missing_count(&self, account_id: &str, folder: &str) -> Result<u64> {
        snippets::missing_count(&self.read(), account_id, folder)
    }

    /// Messages to keep for offline reading: newer than `since`, outside Trash and
    /// Spam, without attachments unless `attachments`. Read from the index of the
    /// account's mail by date alone; Trash and Spam are looked up once, not per message.
    fn offline_cond(attachments: bool) -> String {
        let files = if attachments {
            format!("m.size <= {OFFLINE_MAX_SIZE}")
        } else {
            format!("m.has_attachments = 0 AND m.size <= {OFFLINE_MAX_TEXT}")
        };
        format!(
            "m.account_id = ?1 AND m.date >= ?2 AND {files}
             AND m.folder NOT IN (SELECT name FROM folders WHERE account_id = ?1 AND role IN ('trash', 'junk'))"
        )
    }

    pub fn bodies_missing(
        &self,
        account_id: &str,
        since: i64,
        attachments: bool,
        limit: u32,
    ) -> Result<Vec<(i64, String, u32, u32)>> {
        Ok(self
            .select_offline_batch(account_id, since, attachments, (limit, u64::MAX), &HashSet::new())?
            .messages)
    }

    pub fn offline_batch(
        &self,
        account_id: &str,
        since: i64,
        attachments: bool,
        stalled: &HashSet<i64>,
    ) -> Result<OfflineBatch> {
        self.select_offline_batch(account_id, since, attachments, (25, 20 * 1024 * 1024), stalled)
    }

    fn select_offline_batch(
        &self,
        account_id: &str,
        since: i64,
        attachments: bool,
        (count, byte_limit): (u32, u64),
        stalled: &HashSet<i64>,
    ) -> Result<OfflineBatch> {
        let sql = format!(
            "SELECT m.id, m.folder, m.uid, m.size FROM messages m
             WHERE {} AND NOT EXISTS (SELECT 1 FROM bodies b WHERE b.message_id = m.id)
             ORDER BY m.date DESC",
            Self::offline_cond(attachments)
        );
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![account_id, since])?;
        let mut batch = OfflineBatch {
            messages: Vec::new(),
            has_more: false,
        };
        let mut bytes = 0u64;
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            if stalled.contains(&id) {
                continue;
            }
            let size: u32 = row.get(3)?;
            if batch.messages.len() == count as usize
                || (!batch.messages.is_empty() && bytes + u64::from(size) > byte_limit)
            {
                batch.has_more = true;
                break;
            }
            bytes += u64::from(size);
            batch.messages.push((id, row.get(1)?, row.get(2)?, size));
        }
        Ok(batch)
    }

    /// Offline messages with their text downloaded, and all of them. The downloaded
    /// are counted from the texts, all of them from the index.
    pub fn offline_progress(&self, account_id: &str, since: i64, attachments: bool) -> Result<(u64, u64)> {
        let cond = Self::offline_cond(attachments);
        let sql = format!(
            "SELECT (SELECT COUNT(*) FROM bodies b CROSS JOIN messages m ON m.id = b.message_id WHERE {cond}),
                    (SELECT COUNT(*) FROM messages m WHERE {cond})"
        );
        let (done, total): (i64, i64) = self
            .read()
            .prepare_cached(&sql)?
            .query_row(params![account_id, since], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((done as u64, total as u64))
    }

    pub fn save_body(&self, id: i64, raw: &[u8], text: &str) -> Result<()> {
        // Parsed before the lock: a letter that names no calendar is not parsed at all.
        let meeting = meeting_uids::uid_of(raw);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO bodies (message_id, raw) VALUES (?1, ?2)",
            params![id, raw],
        )?;
        tx.execute("UPDATE search SET body = ?2 WHERE rowid = ?1", params![id, text])?;
        // The list's preview (#177): a letter whose body is here needs no fetch for it.
        snippets::save(&tx, id, &crate::snippet::normalize(text))?;
        meeting_uids::save(&tx, id, meeting.as_ref())?;
        // The headers came with the letter: a letter cached before the importance was kept, or
        // left unknown by the backfill because the body came after it, says it now (#72). Normal
        // fills only an unknown one.
        let importance = crate::message::parse_summary(raw).importance;
        tx.execute(
            "UPDATE messages SET importance = ?2 WHERE id = ?1 AND (importance IS NULL OR ?2 != 0)",
            params![id, importance.to_db()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The original headers of a letter of Exchange (0.8.13, ступень 4): the block
    /// `PR_TRANSPORT_MESSAGE_HEADERS` (`0x007D`) that Exchange keeps aside of the letter it
    /// assembles again. `None` for a letter of another server, or one Exchange did not keep.
    pub fn ews_headers(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .read()
            .query_row("SELECT ews_headers FROM messages WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    /// When Exchange received a letter (its own `DateTimeReceived`) — the time a letter of
    /// another time is measured against (0.8.13, ступень 4). `None` for a letter that came by
    /// IMAP: its date is all there is.
    pub fn ews_received(&self, account_id: &str, folder: &str, uid: u32) -> Result<Option<i64>> {
        Ok(self
            .read()
            .query_row(
                "SELECT received FROM ews_items WHERE account_id = ?1 AND folder = ?2 AND uid = ?3",
                params![account_id, folder, uid],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Keeps the original headers of a letter of Exchange (0.8.13, ступень 4). An empty block
    /// is not kept: a letter whose headers are not there is a letter without them.
    pub fn save_ews_headers(&self, id: i64, headers: &str) -> Result<()> {
        if headers.trim().is_empty() {
            return Ok(());
        }
        self.conn().execute(
            "UPDATE messages SET ews_headers = ?2 WHERE id = ?1 AND ews_headers IS NULL",
            params![id, headers],
        )?;
        Ok(())
    }

    /// Keeps the original headers of many letters of Exchange (0.8.13, ступень 4), in one
    /// commit.
    pub fn save_ews_headers_batch(&self, headers: &[(i64, &str)]) -> Result<()> {
        if headers.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (id, headers) in headers {
            if headers.trim().is_empty() {
                continue;
            }
            tx.execute(
                "UPDATE messages SET ews_headers = ?2 WHERE id = ?1 AND ews_headers IS NULL",
                params![id, headers],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Search over subject, addresses and the bodies already downloaded, with
    /// operators (see `query`). Trash and spam only with `in:`. Newest first unless `sort` says otherwise.
    pub fn search(
        &self,
        text: &str,
        account_id: Option<&str>,
        limit: u32,
        sort: &[SortKey],
    ) -> Result<Vec<MessageRow>> {
        let Some(SearchSql {
            from,
            cond,
            mut args,
            words,
        }) = search_sql(&SearchQuery::parse(text), account_id)
        else {
            return Ok(Vec::new());
        };
        args.push(i64::from(if limit == 0 { 100 } else { limit }).into());
        let limit_arg = args.len();
        let order = order_by(
            sort,
            |by| match by {
                SortField::Relevance => words.then(|| "bm25(search)".into()),
                other => message_sort_column(other).map(Into::into),
            },
            "m.date",
            "m.id",
        );
        let sql = format!("SELECT {COLUMNS} FROM {from} WHERE {cond} ORDER BY {order} LIMIT ?{limit_arg}");
        let conn = self.read();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), message_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// How many letters the search finds in the cache and their size, beyond the
    /// rows `search` returns.
    pub fn search_totals(&self, text: &str, account_id: Option<&str>) -> Result<SearchTotals> {
        let Some(SearchSql { from, cond, args, .. }) = search_sql(&SearchQuery::parse(text), account_id) else {
            return Ok(SearchTotals::default());
        };
        let sql = format!("SELECT COUNT(*), COALESCE(SUM(m.size), 0) FROM {from} WHERE {cond}");
        Ok(self.read().query_row(&sql, params_from_iter(args), |r| {
            Ok(SearchTotals {
                count: unsigned(r.get(0)?),
                size: unsigned(r.get(1)?),
            })
        })?)
    }

    pub fn snooze_add(&self, s: &Snooze) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO snoozed (account_id, message_id, folder, return_to, until, subject)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![s.account_id, s.message_id, s.folder, s.return_to, s.until, s.subject],
        )?;
        Ok(())
    }

    /// Snoozes a series of letters in one commit: "Snooze" on a hundred letters wrote a
    /// hundred transactions. `rows` are `(message_id, subject)`; `folder` is where they are
    /// now, `snoozed` where they wait. A letter snoozed again keeps where it first came from,
    /// and a letter already waiting in `snoozed` goes back where it was (`snooze_home`).
    pub fn snooze_add_batch(
        &self,
        account_id: &str,
        snoozed: &str,
        folder: &str,
        until: i64,
        rows: &[(String, String)],
    ) -> Result<()> {
        let home = self.snooze_home(account_id, snoozed, folder)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut previous = tx.prepare("SELECT return_to FROM snoozed WHERE account_id = ?1 AND message_id = ?2")?;
            let mut put = tx.prepare(
                "INSERT OR REPLACE INTO snoozed (account_id, message_id, folder, return_to, until, subject)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (message_id, subject) in rows {
                let was: Option<String> = previous
                    .query_row(params![account_id, message_id], |r| r.get(0))
                    .optional()?;
                let return_to = was.filter(|r| r != snoozed).unwrap_or_else(|| home.clone());
                put.execute(params![account_id, message_id, snoozed, return_to, until, subject])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Where a letter that waits in `snoozed` comes back to: `from`, or the inbox when that is
    /// `snoozed` itself (another client put it there).
    pub(crate) fn snooze_home(&self, account_id: &str, snoozed: &str, from: &str) -> Result<String> {
        if from != snoozed {
            return Ok(from.to_owned());
        }
        let inbox = self.folder_by_role(account_id, FolderRole::Inbox)?;
        Ok(inbox.unwrap_or_else(|| "INBOX".to_owned()))
    }

    pub fn snooze_remove(&self, account_id: &str, message_id: &str) -> Result<Option<Snooze>> {
        Ok(self
            .conn()
            .query_row(
                "DELETE FROM snoozed WHERE account_id = ?1 AND message_id = ?2
                 RETURNING account_id, message_id, folder, return_to, until, subject",
                params![account_id, message_id],
                snooze_row,
            )
            .optional()?)
    }

    /// The snoozes of letters waiting in `folder`, left in place: the caller drops them
    /// (`snooze_drop_in_folder`) once the letters have really moved.
    pub fn snoozes_in_folder(&self, account_id: &str, folder: &str, message_ids: &[String]) -> Result<Vec<Snooze>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT account_id, message_id, folder, return_to, until, subject FROM snoozed
             WHERE account_id = ?1 AND message_id = ?2 AND folder = ?3",
        )?;
        let mut found = Vec::new();
        for message_id in message_ids {
            if let Some(s) = stmt
                .query_row(params![account_id, message_id, folder], snooze_row)
                .optional()?
            {
                found.push(s);
            }
        }
        Ok(found)
    }

    /// Forgets the snoozes of letters that waited in `folder` and were moved out of it by
    /// hand: they do not come back on their own at the set time. Returns what was dropped,
    /// so an undo can set it again.
    pub fn snooze_drop_in_folder(&self, account_id: &str, folder: &str, message_ids: &[String]) -> Result<Vec<Snooze>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut dropped = Vec::new();
        {
            let mut stmt = tx.prepare(
                "DELETE FROM snoozed WHERE account_id = ?1 AND message_id = ?2 AND folder = ?3
                 RETURNING account_id, message_id, folder, return_to, until, subject",
            )?;
            for message_id in message_ids {
                if let Some(s) = stmt
                    .query_row(params![account_id, message_id, folder], snooze_row)
                    .optional()?
                {
                    dropped.push(s);
                }
            }
        }
        tx.commit()?;
        Ok(dropped)
    }

    pub fn snoozes_due(&self, now: i64) -> Result<Vec<Snooze>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT account_id, message_id, folder, return_to, until, subject FROM snoozed WHERE until <= ?1 ORDER BY until",
        )?;
        let rows = stmt.query_map([now], snooze_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Snoozed messages, or conversations with `threads`: a snoozed conversation is one.
    pub fn snoozed_count(&self, threads: bool) -> Result<u32> {
        let sql = if threads {
            "SELECT COUNT(DISTINCT s.account_id || char(0) || COALESCE(m.thread, '#' || s.message_id))
             FROM snoozed s LEFT JOIN messages m
               ON m.account_id = s.account_id AND m.message_id = s.message_id AND m.folder = s.folder"
        } else {
            "SELECT COUNT(*) FROM snoozed"
        };
        Ok(self.read().query_row(sql, [], |r| r.get(0))?)
    }

    /// Everything cached for an account, all or none of it; shared data (trusted senders,
    /// brand logos) stays.
    pub fn forget_account(&self, account_id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        // Messages, bodies and search go with their folders.
        tx.execute("DELETE FROM folders WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM outbox WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM sent_copies WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM snoozed WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM followups WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM marks WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM ews_folders WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM ews_items WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM labels WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM folder_props WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM namespaces WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM local_seen WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM local_labels WHERE account_id = ?1", [account_id])?;
        tx.execute("DELETE FROM archived_by_answer WHERE account_id = ?1", [account_id])?;
        meeting_answers::forget(&tx, account_id)?;
        calendar_saved::forget(&tx, account_id)?;
        Self::forget_server(&tx, account_id)?;
        tx.execute(
            "DELETE FROM avatars WHERE substr(key, 1, length(?1) + 7) = 'photo:' || ?1 || ':'",
            [account_id],
        )?;
        tx.commit()?;
        drop(conn);
        self.forget_flags(account_id, None);
        Ok(())
    }

    /// Records the EWS id of every folder name. A folder whose id changed was deleted and
    /// created again: its cache no longer matches the server and is cleared with the new
    /// id at once, so an interruption cannot keep the old cache under the new id.
    /// Returns the names of the cleared folders.
    pub fn ews_set_folders(&self, account_id: &str, folders: &[(String, String)]) -> Result<Vec<String>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut changed = Vec::new();
        {
            let mut get = tx.prepare("SELECT folder_id FROM ews_folders WHERE account_id = ?1 AND name = ?2")?;
            let mut upsert = tx.prepare(
                "INSERT INTO ews_folders (account_id, name, folder_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account_id, name) DO UPDATE SET folder_id = excluded.folder_id",
            )?;
            for (name, id) in folders {
                let old: Option<String> = get.query_row(params![account_id, name], |r| r.get(0)).optional()?;
                upsert.execute(params![account_id, name, id])?;
                if old.as_ref().is_some_and(|o| o != id) {
                    ews_clear_folder(&tx, account_id, name)?;
                    changed.push(name.clone());
                }
            }
            let names: Vec<&str> = folders.iter().map(|(n, _)| n.as_str()).collect();
            let existing: Vec<String> = tx
                .prepare("SELECT name FROM ews_folders WHERE account_id = ?1")?
                .query_map([account_id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for name in existing.iter().filter(|n| !names.contains(&n.as_str())) {
                tx.execute(
                    "DELETE FROM ews_folders WHERE account_id = ?1 AND name = ?2",
                    params![account_id, name],
                )?;
                tx.execute(
                    "DELETE FROM ews_items WHERE account_id = ?1 AND folder = ?2",
                    params![account_id, name],
                )?;
            }
        }
        tx.commit()?;
        drop(conn);
        for name in &changed {
            self.forget_flags(account_id, Some(name));
        }
        Ok(changed)
    }

    pub fn ews_folder_id(&self, account_id: &str, name: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT folder_id FROM ews_folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn ews_window(&self, account_id: &str, name: &str) -> Result<i64> {
        Ok(self
            .conn()
            .query_row(
                "SELECT window_date FROM ews_folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, name],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(-1))
    }

    pub fn ews_set_window(&self, account_id: &str, name: &str, window_date: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE ews_folders SET window_date = ?3 WHERE account_id = ?1 AND name = ?2",
            params![account_id, name, window_date],
        )?;
        Ok(())
    }

    /// Forgets the cache of a folder, all or none of it: messages, item ids and the
    /// synced window. UIDs start again from the bottom and name other items, so the
    /// folder gets a new UIDVALIDITY, as IMAP would give it: actions on the old UIDs
    /// still waiting in the queue are refused.
    pub fn ews_clear_folder(&self, account_id: &str, name: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        ews_clear_folder(&tx, account_id, name)?;
        tx.commit()?;
        drop(conn);
        self.forget_flags(account_id, Some(name));
        Ok(())
    }

    /// `(uid, item id, received)` of every cached item of the folder.
    pub fn ews_items(&self, account_id: &str, folder: &str) -> Result<Vec<(u32, String, i64)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT uid, item_id, received FROM ews_items WHERE account_id = ?1 AND folder = ?2")?;
        let rows = stmt.query_map(params![account_id, folder], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn ews_item_add(&self, account_id: &str, folder: &str, uid: u32, item_id: &str, received: i64) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO ews_items (account_id, folder, uid, item_id, received) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account_id, folder, uid, item_id, received],
        )?;
        Ok(())
    }

    /// Exchange items with their ids `(message, item id, received)`, in one commit as
    /// `insert_messages`: a message is never cached without the id that reaches it.
    pub fn ews_insert_items(
        &self,
        account_id: &str,
        folder: &str,
        items: &[(NewMessage<'_>, &str, i64, &str, Option<&str>)],
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (msg, item_id, received, _preview, _headers) in items {
            insert_message(&tx, account_id, folder, msg)?;
            tx.prepare_cached(
                "INSERT OR REPLACE INTO ews_items (account_id, folder, uid, item_id, received) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![account_id, folder, msg.uid, item_id, received])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The cache ids of the messages with these UIDs in a folder, `(uid, id)`; for the
    /// previews an EWS sync just read (#177).
    pub fn ids_of_uids(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<Vec<(u32, i64)>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT m.uid, m.id FROM json_each(?3) j
             CROSS JOIN messages m ON m.account_id = ?1 AND m.folder = ?2 AND m.uid = j.value",
        )?;
        let rows = stmt.query_map(params![account_id, folder, json_list(uids)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn ews_items_remove(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare("DELETE FROM ews_items WHERE account_id = ?1 AND folder = ?2 AND uid = ?3")?;
            for uid in uids {
                stmt.execute(params![account_id, folder, uid])?;
                missed::settle(&tx, account_id, folder, *uid)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Item ids with their UIDs for a folder, `(uid, item id)`: what the background
    /// preview backfill asks Exchange about (#177).
    pub fn ews_item_ids_by_uid(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<Vec<(u32, String)>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT e.uid, e.item_id FROM json_each(?3) j
             CROSS JOIN ews_items e ON e.account_id = ?1 AND e.folder = ?2 AND e.uid = j.value",
        )?;
        let rows = stmt.query_map(params![account_id, folder, json_list(uids)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Item ids for UIDs, in the same order; unknown UIDs are skipped.
    pub fn ews_item_ids(&self, account_id: &str, folder: &str, uids: &[u32]) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT e.item_id FROM json_each(?3) j
             CROSS JOIN ews_items e ON e.account_id = ?1 AND e.folder = ?2 AND e.uid = j.value
             ORDER BY j.key",
        )?;
        let rows = stmt.query_map(params![account_id, folder, json_list(uids)], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Item ids of cached messages by their Message-IDs, `(message id, item id)`; the ids
    /// are compared without their angle brackets, as the cache stores them. Lets an
    /// action find the items it knows without a server round-trip per message.
    pub fn ews_item_ids_by_message_id(
        &self,
        account_id: &str,
        folder: &str,
        message_ids: &[String],
    ) -> Result<Vec<(String, String)>> {
        if message_ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT m.message_id, e.item_id FROM json_each(?3) j
             CROSS JOIN messages m ON m.account_id = ?1 AND m.folder = ?2 AND m.message_id = j.value
             CROSS JOIN ews_items e ON e.account_id = ?1 AND e.folder = ?2 AND e.uid = m.uid",
        )?;
        let rows = stmt.query_map(params![account_id, folder, json_list(message_ids)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn ews_uid_of(&self, account_id: &str, folder: &str, item_id: &str) -> Result<Option<u32>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT uid FROM ews_items WHERE account_id = ?1 AND folder = ?2 AND item_id = ?3",
                params![account_id, folder, item_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn ews_min_uid(&self, account_id: &str, folder: &str) -> Result<Option<u32>> {
        Ok(self.conn().query_row(
            "SELECT MIN(uid) FROM ews_items WHERE account_id = ?1 AND folder = ?2",
            params![account_id, folder],
            |r| r.get(0),
        )?)
    }

    /// Queues a message to go out at `at` (now, after the undo delay, or a scheduled time).
    /// `followup_secs`: wait for an answer and remind that long after sending, as `followup` asks.
    /// `by`: the agent that queues it, `None` for the user.
    #[allow(clippy::too_many_arguments, reason = "one queued letter, each argument a column")]
    pub fn outbox_add(
        &self,
        account_id: &str,
        draft: &Draft,
        now: i64,
        at: i64,
        followup_secs: i64,
        followup: &FollowupPlan,
        by: Option<&str>,
    ) -> Result<i64> {
        let json = serde_json::to_string(draft).map_err(|e| crate::Error::Compose(e.to_string()))?;
        let acts = draft.acts_on.as_ref().filter(|a| a.account_id == account_id);
        Ok(self.conn().query_row(
            "INSERT INTO outbox (account_id, draft, next_attempt, created, followup_secs,
                followup_deadline_secs, followup_repeat_secs, followup_expect, followup_kind,
                followup_due_at, followup_deadline_at, acts_on, acts_kind, followup_park, followup_archive, queued_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) RETURNING id",
            params![
                account_id,
                json,
                at.max(now),
                now,
                followup_secs,
                followup.deadline_secs,
                followup.repeat_secs,
                followup.expect,
                followup.kind,
                followup.due_at,
                followup.deadline_at,
                acts.map(|a| a.message_id.trim_matches(['<', '>'])),
                acts.map(|a| a.act.as_str()),
                followup.park,
                followup.archive,
                by
            ],
            |r| r.get(0),
        )?)
    }

    pub fn outbox(&self) -> Result<Vec<OutboxItem>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, account_id, draft, attempts, next_attempt, last_error, failed, sending_started, created, followup_secs,
                followup_deadline_secs, followup_repeat_secs, followup_expect, followup_kind,
                followup_due_at, followup_deadline_at, followup_park, followup_archive, possibly_sent, queued_by
             FROM outbox ORDER BY next_attempt, id",
        )?;
        // A draft that does not parse is not sent as a blank letter and is not hidden: the row
        // is made `failed` once (which also returns its letter to the list, see `outgoing`)
        // and listed `broken`, for the user to discard. One bad row does not stop the queue.
        let mut unread: Vec<(i64, String)> = Vec::new();
        let mut items: Vec<OutboxItem> = stmt
            .query_map([], |r| {
                let id: i64 = r.get(0)?;
                let raw: String = r.get(2)?;
                let draft = serde_json::from_str(&raw);
                let broken = draft.is_err();
                if broken {
                    unread.push((id, raw));
                }
                Ok(OutboxItem {
                    id,
                    account_id: r.get(1)?,
                    draft: draft.unwrap_or_default(),
                    broken,
                    possibly_sent: r.get(18)?,
                    attempts: r.get(3)?,
                    next_attempt: r.get(4)?,
                    last_error: r.get(5)?,
                    failed: r.get(6)?,
                    sending_started: r.get(7)?,
                    created: r.get(8)?,
                    followup_secs: r.get(9)?,
                    followup: FollowupPlan {
                        deadline_secs: r.get(10)?,
                        repeat_secs: r.get(11)?,
                        expect: r.get(12)?,
                        kind: r.get(13)?,
                        due_at: r.get(14)?,
                        deadline_at: r.get(15)?,
                        park: r.get(16)?,
                        archive: r.get(17)?,
                    },
                    by: r.get(19)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (id, raw) in unread {
            let why = DAMAGED_LETTER;
            // Only the first pass changes the row, so only it writes to the log.
            let first = conn.execute(
                "UPDATE outbox SET failed = 1, last_error = ?2 WHERE id = ?1 AND failed = 0",
                params![id, why],
            )? == 1;
            if first {
                // Reading it logs a row that is not valid JSON; the value itself is not needed here.
                drop(json_col::<Draft>("outbox", "draft", id, &raw));
            }
            if let Some(item) = items.iter_mut().find(|i| i.id == id) {
                item.failed = true;
                item.last_error.get_or_insert(why.to_owned());
            }
        }
        Ok(items)
    }

    /// The user throws away a damaged letter of the outbox: a `failed` row whose draft does not
    /// parse. A letter that can be read is never deleted here. Whether a row went.
    pub fn outbox_discard(&self, id: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let draft: Option<String> = tx
            .query_row(
                "SELECT draft FROM outbox WHERE id = ?1 AND failed = 1 AND sending_started = 0",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        // Only a draft that really does not parse goes: a healthy letter that failed for good is
        // the user's to edit or send again, and one call of this must not lose it.
        let Some(draft) = draft else { return Ok(false) };
        if serde_json::from_str::<Draft>(&draft).is_ok() {
            return Ok(false);
        }
        let gone = tx.execute("DELETE FROM outbox WHERE id = ?1", [id])? == 1;
        tx.commit()?;
        Ok(gone)
    }

    /// Takes the letter `id` to send: marks that its send has started (`started`) and gives
    /// the draft as the cache has it now, in one step, with the Message-ID all its attempts
    /// share. A send cut short by a quit leaves the mark, and the restart offers no automatic
    /// repeat. `None`: the letter is not there to
    /// take (the user took it back after the round read the queue), is being sent already, or
    /// waits for the user. Two rounds, or a round and a cancel, cannot both have the letter.
    pub fn outbox_sending(&self, id: i64, started: i64) -> Result<Option<LetterToSend>> {
        // A draft that does not parse is not sent as a blank letter: the mark is rolled back,
        // the row stays, and the caller hears why.
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let taken: Option<(String, Option<String>)> = tx
            .query_row(
                "UPDATE outbox SET sending_started = ?2
                 WHERE id = ?1 AND sending_started = 0 AND failed = 0 RETURNING draft, message_id",
                params![id, started],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((draft, known)) = taken else { return Ok(None) };
        let draft: Draft = json_col("outbox", "draft", id, &draft)?;
        let repeat = known.is_some();
        let message_id = known.unwrap_or_else(|| crate::smtp::new_message_id(&draft));
        if !repeat {
            tx.execute(
                "UPDATE outbox SET message_id = ?2 WHERE id = ?1",
                params![id, message_id],
            )?;
        }
        tx.commit()?;
        Ok(Some(LetterToSend {
            draft,
            message_id,
            repeat,
        }))
    }

    /// Settles a failed attempt: `next_attempt` is when it is tried again (the caller's
    /// backoff, or `now` itself when the caller is honouring a «send now» that landed while
    /// this letter was on the wire — see `AppState::resend_requested`, which keeps that request
    /// in memory, not here: this always clears `sending_started` and applies the schedule it
    /// is given, without judging it).
    pub fn outbox_retry_later(&self, id: i64, next_attempt: i64, error: &str, permanent: bool) -> Result<()> {
        self.conn().execute(
            "UPDATE outbox SET attempts = attempts + 1, next_attempt = ?2, last_error = ?3, failed = ?4, sending_started = 0 WHERE id = ?1",
            params![id, next_attempt, error, permanent],
        )?;
        Ok(())
    }

    /// Settles an attempt after which the letter may have left: it waits for the user.
    pub fn outbox_possibly_sent(&self, id: i64, now: i64, error: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE outbox SET attempts = attempts + 1, next_attempt = ?2, last_error = ?3, failed = 1, possibly_sent = 1, sending_started = 0 WHERE id = ?1",
            params![id, now, error],
        )?;
        Ok(())
    }

    /// «Send now»: due at once, unless the letter is already on the wire. A send marks
    /// `sending_started` before it leaves and only its own settling clears it
    /// (`outbox_sending`, `outbox_retry_later`); resetting it here too, underneath that
    /// attempt, would let it and a next round both claim the letter, so when one is under way
    /// this does not touch the row at all. `InFlight`: the caller remembers the request in
    /// memory (`AppState::resend_requested`) and asks again once that attempt settles.
    pub fn outbox_requeue(&self, id: i64, now: i64) -> Result<Requeued> {
        let conn = self.conn();
        let updated = conn.execute(
            "UPDATE outbox SET failed = 0, possibly_sent = 0, next_attempt = ?2, sending_started = 0 WHERE id = ?1 AND sending_started = 0",
            params![id, now],
        )? == 1;
        if updated {
            return Ok(Requeued::Now);
        }
        // The row leaves only by a delete, so a second look tells a letter on the wire from
        // one that is gone. Safe against the attempt settling between the two statements (the
        // store has one writer), but not against it settling after them: the caller keeps the
        // answer meaningful by holding its memory of requests across this call.
        let there = conn
            .query_row("SELECT 1 FROM outbox WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some();
        Ok(if there { Requeued::InFlight } else { Requeued::Gone })
    }

    /// Replaces the words of a letter's last failure after the fact (the user's language, a
    /// clearer reason once a kind of failure repeats): the row itself is untouched otherwise.
    pub fn outbox_set_last_error(&self, id: i64, text: &str) -> Result<()> {
        self.conn()
            .execute("UPDATE outbox SET last_error = ?2 WHERE id = ?1", params![id, text])?;
        Ok(())
    }

    /// Takes a letter out of the outbox back into editing, unless its send has started: then
    /// the letter may have left, and it stays for the round that holds it to settle.
    pub fn outbox_withdraw(&self, id: i64) -> Result<Withdrawn> {
        let mut conn = self.conn();
        // Parsed before the row goes: a draft that cannot be read is not deleted on the way.
        let tx = conn.transaction()?;
        let draft: Option<String> = tx
            .query_row(
                "DELETE FROM outbox WHERE id = ?1 AND sending_started = 0 RETURNING draft",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(draft) = draft {
            let draft: Draft = json_col("outbox", "draft", id, &draft)?;
            tx.commit()?;
            return Ok(Withdrawn::Draft(Box::new(draft)));
        }
        drop(tx);
        let there = conn
            .query_row("SELECT 1 FROM outbox WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some();
        Ok(if there { Withdrawn::Sending } else { Withdrawn::Gone })
    }

    pub fn outbox_remove(&self, id: i64) -> Result<Option<Draft>> {
        let mut conn = self.conn();
        // Parsed before the row goes: a draft that cannot be read stays in the outbox.
        let tx = conn.transaction()?;
        let draft: Option<String> = tx
            .query_row("DELETE FROM outbox WHERE id = ?1 RETURNING draft", [id], |r| r.get(0))
            .optional()?;
        let draft = draft.map(|d| json_col("outbox", "draft", id, &d)).transpose()?;
        tx.commit()?;
        Ok(draft)
    }

    pub fn trust_sender(&self, email: &str) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO trusted_senders (email) VALUES (lower(?1))",
            [email],
        )?;
        Ok(())
    }

    pub fn is_trusted_sender(&self, email: &str) -> Result<bool> {
        Ok(self
            .read()
            .query_row("SELECT 1 FROM trusted_senders WHERE email = lower(?1)", [email], |_| {
                Ok(())
            })
            .optional()?
            .is_some())
    }

    /// A cached sender picture: `Some((uri, fetched))`, uri `None` when there was none.
    pub fn avatar(&self, key: &str) -> Result<Option<(Option<String>, i64)>> {
        Ok(self
            .read()
            .query_row("SELECT uri, fetched FROM avatars WHERE key = ?1", [key], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?)
    }

    /// Whether a brand logo may be asked about for the sender of a cached letter (#108): the
    /// receiving server vouched for it (`dmarc`), the sender is the one named, and the letter
    /// is not in Spam or Trash. The network is let in on this word and not on the caller's.
    pub fn logo_allowed(&self, message_id: i64, email: &str) -> Result<bool> {
        let found: Option<(bool, Option<String>, Option<String>)> = self
            .read()
            .query_row(
                "SELECT m.dmarc, m.from_addr, f.role FROM messages m
                 LEFT JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
                 WHERE m.id = ?1",
                [message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(found.is_some_and(|(dmarc, from, role)| {
            dmarc
                && !matches!(role.as_deref(), Some("trash" | "junk"))
                && from
                    .and_then(|s| json_opt::<Addr>("messages", "from_addr", message_id, Some(&s)))
                    .is_some_and(|a| a.email.eq_ignore_ascii_case(email))
        }))
    }

    /// What opening a letter learned about it (#108): letters cached before the column
    /// had no verdict, and a re-sync does not bring headers of a letter already cached.
    /// True when the verdict changed: the list shows a logo by it.
    pub fn note_verdict(&self, id: i64, dmarc: bool) -> Result<bool> {
        if !self.any_row(
            "SELECT 1 FROM messages WHERE id = ?1 AND dmarc != ?2",
            params![id, dmarc],
        )? {
            return Ok(false);
        }
        let changed = self.conn().execute(
            "UPDATE messages SET dmarc = ?2 WHERE id = ?1 AND dmarc != ?2",
            params![id, dmarc],
        )?;
        Ok(changed > 0)
    }

    /// One batch of reading the importance from the cached letters' headers (#72): the
    /// letters whose bytes are cached before the column existed. The place it stopped at and
    /// the end are kept (`backfills`), so a restart goes on and a finished one is not redone.
    /// Returns true when there is nothing left.
    pub fn backfill_importance(&self, batch: u32) -> Result<bool> {
        // Under the lock only the choice of the batch: the first 16 KB of each letter hold its
        // headers. Reading them takes no lock, and the write is one short transaction.
        let (cursor, found) = {
            let conn = self.conn();
            let (cursor, done): (i64, bool) = conn
                .query_row(
                    "SELECT cursor, done FROM backfills WHERE name = 'importance'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .unwrap_or((0, false));
            if done {
                return Ok(true);
            }
            let found: Vec<(i64, Vec<u8>)> = conn
                .prepare(
                    "SELECT message_id, substr(raw, 1, ?3) FROM bodies WHERE message_id > ?1
                     ORDER BY message_id LIMIT ?2",
                )?
                .query_map(params![cursor, batch, IMPORTANCE_HEAD as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            (cursor, found)
        };
        // A head that stops before the headers end says nothing about Normal: the header may come
        // below (Microsoft 365 puts `Importance` after kilobytes of `Received` and `X-Microsoft-*`).
        // Such a letter keeps NULL, the "not known" that the server's search may still mark.
        let high_or_low: Vec<(i64, i64)> = found
            .iter()
            .filter_map(|(id, head)| {
                let importance = crate::message::parse_summary(head).importance;
                (importance != Importance::Normal || headers_ended(head)).then(|| (*id, importance.to_db()))
            })
            .collect();
        let finished = found.len() < batch as usize;
        let last = found.last().map_or(cursor, |f| f.0);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut set = tx.prepare("UPDATE messages SET importance = ?2 WHERE id = ?1 AND importance IS NULL")?;
            for (id, importance) in high_or_low {
                set.execute(params![id, importance])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO backfills (name, cursor, done) VALUES ('importance', ?1, ?2)",
            params![last, finished],
        )?;
        tx.commit()?;
        Ok(finished)
    }

    /// A letter as cached before importance was read (tests of other modules).
    #[cfg(test)]
    pub(crate) fn forget_importance(&self, id: i64) {
        self.conn()
            .execute("UPDATE messages SET importance = NULL WHERE id = ?1", [id])
            .unwrap();
    }

    /// What opening a letter learned about its importance (#72). A letter whose MIME says
    /// nothing keeps what the cache knows: Exchange tells its importance by a property the
    /// MIME of an opened letter may not carry.
    pub fn note_importance(&self, id: i64, importance: Importance) -> Result<()> {
        if importance == Importance::Normal
            || !self.any_row(
                "SELECT 1 FROM messages WHERE id = ?1 AND importance IS NOT ?2",
                params![id, importance.to_db()],
            )?
        {
            return Ok(());
        }
        self.conn().execute(
            "UPDATE messages SET importance = ?2 WHERE id = ?1 AND importance IS NOT ?2",
            params![id, importance.to_db()],
        )?;
        Ok(())
    }

    /// Letters the server found by their importance (`is:important`) are high (#72). With
    /// `only_unknown` — IMAP, which searches the headers by a substring — only letters whose
    /// headers the cache has not read are marked: a summary that was read is believed over
    /// a substring (`X-Priority: 1` is also in «10»). Without it — Exchange, which found them
    /// by the property itself — the word of the server is the importance.
    pub fn set_high(&self, account_id: &str, folder: &str, uids: &[u32], only_unknown: bool) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut set = tx.prepare(&format!(
                "UPDATE messages SET importance = 1 WHERE account_id = ?1 AND folder = ?2 AND uid = ?3 AND {}",
                if only_unknown {
                    "importance IS NULL"
                } else {
                    "importance IS NOT 1"
                }
            ))?;
            for uid in uids {
                set.execute(params![account_id, folder, uid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_avatar(&self, key: &str, uri: Option<&str>, fetched: i64) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO avatars (key, uri, fetched) VALUES (?1, ?2, ?3)",
            params![key, uri, fetched],
        )?;
        Ok(())
    }

    /// Distinct addresses from cached mail for recipient completion, most frequent first.
    /// Reads the table of addresses the cache keeps: as long as the number of people,
    /// not of messages.
    pub fn known_addresses(&self, prefix: &str, limit: u32) -> Result<Vec<Addr>> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(
            "SELECT email, MAX(NULLIF(name, '')) FROM addresses
             WHERE fold(email) LIKE ?1 || '%' ESCAPE '\\' OR fold(name) LIKE '%' || ?1 || '%' ESCAPE '\\'
             GROUP BY fold(email) ORDER BY SUM(uses) DESC LIMIT ?2",
        )?;
        let escaped = prefix
            .to_lowercase()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let rows = stmt.query_map(params![escaped, limit], |r| {
            Ok(Addr {
                email: r.get(0)?,
                // Names accumulated before the quotes were stripped are cleaned on the way out.
                name: r.get::<_, Option<String>>(1)?.map(|n| crate::message::clean_name(&n)),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn insert_message(tx: &Connection, account_id: &str, folder: &str, msg: &NewMessage<'_>) -> Result<i64> {
    let NewMessage {
        uid,
        summary,
        fallback_date,
        size,
        flags,
        ..
    } = *msg;
    let json = |v: &Vec<Addr>| serde_json::to_string(v).unwrap_or_else(|_| "[]".into());
    let date = summary.date.unwrap_or(fallback_date);
    let links = Links::of(summary, date);
    let fallback = summary.thread_key().unwrap_or_else(|| format!("{folder}/{uid}"));
    let thread = link_thread(tx, account_id, &links, fallback)?;
    let id: i64 = tx
        .prepare_cached(
            "INSERT INTO messages (account_id, folder, uid, message_id, in_reply_to, refs, subject, from_addr,
                to_addrs, cc_addrs, reply_to, date, size, seen, answered, flagged, draft, has_attachments,
                thread, bulk, unsubscribe, topic, sort_sender, sort_subject, forwarded, answered_all, keywords, dmarc, importance)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22,
                ?23, ?24, ?25, ?26, ?27, ?28, ?29)
             -- A later read of the head may know less (no receiver yet, no `Importance` in the head):
             -- a verdict given stays, and a Normal importance does not wipe High or Low.
             ON CONFLICT (account_id, folder, uid) DO UPDATE SET
                seen = excluded.seen, answered = excluded.answered,
                flagged = excluded.flagged, draft = excluded.draft,
                forwarded = excluded.forwarded, answered_all = excluded.answered_all,
                keywords = excluded.keywords, dmarc = MAX(dmarc, excluded.dmarc),
                importance = CASE WHEN excluded.importance = 0 THEN COALESCE(importance, 0) ELSE excluded.importance END
             RETURNING id",
        )?
        .query_row(
            params![
                account_id,
                folder,
                uid,
                summary.message_id,
                summary.in_reply_to,
                serde_json::to_string(&summary.references).unwrap_or_else(|_| "[]".into()),
                summary.subject,
                summary.from.as_ref().and_then(|a| serde_json::to_string(a).ok()),
                json(&summary.to),
                json(&summary.cc),
                json(&summary.reply_to),
                date,
                size,
                flags.seen,
                flags.answered,
                flags.flagged,
                flags.draft,
                summary.has_attachments,
                thread,
                summary.bulk,
                summary.unsubscribe.as_ref().and_then(|u| serde_json::to_string(u).ok()),
                links.topic,
                crate::message::sender_sort_key(summary.from.as_ref()),
                crate::message::subject_sort_key(&summary.subject),
                flags.forwarded,
                flags.answered_all,
                serde_json::to_string(&msg.keywords).unwrap_or_else(|_| "[]".into()),
                summary.dmarc,
                summary.importance.to_db(),
            ],
            |r| r.get(0),
        )?;
    let sender = summary.from.as_ref().map(addr_text).unwrap_or_default();
    let recipients: Vec<String> = summary.to.iter().chain(&summary.cc).map(addr_text).collect();
    tx.prepare_cached(
        "INSERT OR REPLACE INTO search (rowid, subject, sender, recipients, body)
         VALUES (?1, ?2, ?3, ?4, COALESCE((SELECT body FROM search WHERE rowid = ?1), ''))",
    )?
    .execute(params![id, summary.subject, sender, recipients.join(", ")])?;
    Ok(id)
}

/// Answers matched by subject alone are looked for this close to the original.
const TOPIC_WINDOW: i64 = 30 * 86_400;

/// What ties a message to the rest of its conversation.
struct Links {
    message_id: Option<String>,
    /// References and In-Reply-To: the messages this one answers.
    parents: Vec<String>,
    topic: String,
    is_reply: bool,
    from: Option<String>,
    /// Sender and recipients, lower-cased.
    people: Vec<String>,
    date: i64,
}

impl Links {
    fn of(s: &Summary, date: i64) -> Self {
        let mut parents: Vec<String> = s.references.iter().filter(|r| !r.is_empty()).cloned().collect();
        if let Some(p) = s.in_reply_to.as_ref().filter(|p| !p.is_empty() && !parents.contains(p)) {
            parents.push(p.clone());
        }
        Self {
            message_id: s.message_id.clone().filter(|m| !m.is_empty()),
            parents,
            topic: crate::message::topic(&s.subject),
            is_reply: s.is_reply(),
            from: s.from.as_ref().map(|a| a.email.to_lowercase()),
            people: people(s.from.as_ref(), &s.to, &s.cc),
            date,
        }
    }
}

fn people(from: Option<&Addr>, to: &[Addr], cc: &[Addr]) -> Vec<String> {
    from.into_iter()
        .chain(to)
        .chain(cc)
        .map(|a| a.email.to_lowercase())
        .collect()
}

/// The conversation of a new message: the one of any cached message it answers or
/// that answers it, else an earlier letter with the same subject between the same
/// people (Outlook and phones often send answers without References). Conversations
/// the message turns out to join are merged into one.
fn link_thread(conn: &Connection, account_id: &str, l: &Links, fallback: String) -> Result<String> {
    let mut found: Vec<String> = Vec::new();
    fn add(found: &mut Vec<String>, t: String) {
        if !t.is_empty() && !found.contains(&t) {
            found.push(t);
        }
    }
    {
        let mut by_id = conn
            .prepare_cached("SELECT thread FROM messages WHERE account_id = ?1 AND message_id = ?2 AND thread != ''")?;
        // Nearest parent first: its conversation is the one the others merge into.
        for p in l.parents.iter().rev().chain(&l.message_id) {
            for t in by_id.query_map(params![account_id, p], |r| r.get(0))? {
                add(&mut found, t?);
            }
        }
        if let Some(mid) = &l.message_id {
            // Answers that arrived before this message.
            let mut children = conn.prepare_cached(
                "SELECT thread FROM messages WHERE account_id = ?1 AND in_reply_to = ?2 AND thread != ''",
            )?;
            for t in children.query_map(params![account_id, mid], |r| r.get(0))? {
                add(&mut found, t?);
            }
        }
    }
    if found.is_empty()
        && l.is_reply
        && !l.topic.is_empty()
        && let Some(from) = &l.from
    {
        let mut same = conn.prepare_cached(
            "SELECT id, thread, from_addr, to_addrs, cc_addrs FROM messages
             WHERE account_id = ?1 AND topic = ?2 AND date BETWEEN ?3 AND ?4 AND thread != ''
             ORDER BY ABS(date - ?5) LIMIT 20",
        )?;
        let rows = same.query_map(
            params![
                account_id,
                l.topic,
                l.date - TOPIC_WINDOW,
                l.date + TOPIC_WINDOW,
                l.date
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )?;
        for row in rows {
            let (id, thread, f, to, cc) = row?;
            let f: Option<Addr> = json_opt("messages", "from_addr", id, f.as_deref());
            let to: Vec<Addr> = json_col_or_default("messages", "to_addrs", id, &to);
            let cc: Vec<Addr> = json_col_or_default("messages", "cc_addrs", id, &cc);
            // An answer goes between the same people: each side wrote to the other.
            let theirs = people(f.as_ref(), &to, &cc);
            let their_from = f.map(|a| a.email.to_lowercase());
            if theirs.contains(from) && their_from.is_some_and(|tf| l.people.contains(&tf)) {
                add(&mut found, thread);
                break;
            }
        }
    }
    let Some(thread) = found.first().cloned() else {
        return Ok(fallback);
    };
    let mut merge = conn.prepare_cached("UPDATE messages SET thread = ?3 WHERE account_id = ?1 AND thread = ?2")?;
    for other in &found[1..] {
        merge.execute(params![account_id, other, thread])?;
    }
    Ok(thread)
}

/// Values as one JSON array: a set of any size is one parameter, read by `json_each`.
/// Queries take it as the left side of a CROSS JOIN, which SQLite keeps as the outer
/// loop: each item is found by an index, not each row of a folder matched to the list.
fn json_list<T: Serialize>(items: &[T]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".into())
}

/// Flags of many UIDs in one statement, rows already holding them untouched.
/// Returns how many changed.
/// The rows whose read state is kept only here (#42): the server's value is overridden
/// with "read", so a sync does not unread them.
fn with_local_seen(
    conn: &Connection,
    account_id: &str,
    folder: &str,
    flags: Vec<(u32, Flags)>,
) -> Result<Vec<(u32, Flags)>> {
    let local: std::collections::HashSet<u32> = conn
        .prepare_cached("SELECT uid FROM local_seen WHERE account_id = ?1 AND folder = ?2")?
        .query_map(params![account_id, folder], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if local.is_empty() {
        return Ok(flags);
    }
    Ok(flags
        .into_iter()
        .map(|(uid, mut f)| {
            if local.contains(&uid) {
                f.seen = true;
            }
            (uid, f)
        })
        .collect())
}

fn cached_flags(conn: &Connection, account_id: &str, folder: &str, uids: &[u32]) -> Result<Vec<(u32, Flags)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.uid, m.seen, m.answered, m.flagged, m.draft, m.forwarded, m.answered_all FROM json_each(?3) j
         CROSS JOIN messages m ON m.account_id = ?1 AND m.folder = ?2 AND m.uid = j.value",
    )?;
    let rows = stmt.query_map(params![account_id, folder, json_list(uids)], |r| {
        Ok((
            r.get(0)?,
            Flags {
                seen: r.get(1)?,
                answered: r.get(2)?,
                flagged: r.get(3)?,
                draft: r.get(4)?,
                deleted: false,
                forwarded: r.get(5)?,
                answered_all: r.get(6)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn write_flags(conn: &Connection, account_id: &str, folder: &str, flags: &[(u32, Flags)]) -> Result<usize> {
    if flags.is_empty() {
        return Ok(0);
    }
    let rows: Vec<[u32; 7]> = flags
        .iter()
        .map(|(uid, f)| {
            [
                *uid,
                f.seen.into(),
                f.answered.into(),
                f.flagged.into(),
                f.draft.into(),
                f.forwarded.into(),
                f.answered_all.into(),
            ]
        })
        .collect();
    // Each listed UID found by the index; left to itself the planner reads the whole
    // folder once per UID.
    Ok(conn
        .prepare_cached(
            "WITH s AS MATERIALIZED (
                SELECT m.id AS id, j.value ->> 1 AS seen, j.value ->> 2 AS answered, j.value ->> 3 AS flagged,
                    j.value ->> 4 AS draft, j.value ->> 5 AS forwarded, j.value ->> 6 AS answered_all
                FROM json_each(?3) j CROSS JOIN messages m
                    ON m.account_id = ?1 AND m.folder = ?2 AND m.uid = j.value ->> 0
             )
             UPDATE messages SET seen = s.seen, answered = s.answered, flagged = s.flagged, draft = s.draft,
                forwarded = s.forwarded, answered_all = s.answered_all
             FROM s WHERE messages.id = s.id
               AND (messages.seen, messages.answered, messages.flagged, messages.draft, messages.forwarded,
                    messages.answered_all)
                   IS NOT (s.seen, s.answered, s.flagged, s.draft, s.forwarded, s.answered_all)",
        )?
        .execute(params![account_id, folder, json_list(&rows)])?)
}

fn clear_folder(tx: &Connection, account_id: &str, folder: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM messages WHERE account_id = ?1 AND folder = ?2",
        params![account_id, folder],
    )?;
    // The read marks are kept by UID: a new UIDVALIDITY makes them name other messages.
    tx.execute(
        "DELETE FROM local_seen WHERE account_id = ?1 AND folder = ?2",
        params![account_id, folder],
    )?;
    // So are the labels remembered here (#112).
    tx.execute(
        "DELETE FROM local_labels WHERE account_id = ?1 AND folder = ?2",
        params![account_id, folder],
    )?;
    missed::clear_folder(tx, account_id, folder)?;
    // The flags written here went with the messages: nothing is left to reconcile.
    tx.execute(
        "UPDATE folders SET oldest_uid = 0, highest_modseq = 0, flags_state = 0
         WHERE account_id = ?1 AND name = ?2",
        params![account_id, folder],
    )?;
    Ok(())
}

fn ews_clear_folder(tx: &Connection, account_id: &str, name: &str) -> Result<()> {
    clear_folder(tx, account_id, name)?;
    tx.execute(
        "DELETE FROM ews_items WHERE account_id = ?1 AND folder = ?2",
        params![account_id, name],
    )?;
    tx.execute(
        "UPDATE ews_folders SET window_date = -1, sync_state = '', sync_ready = 0 WHERE account_id = ?1 AND name = ?2",
        params![account_id, name],
    )?;
    tx.execute(
        "UPDATE folders SET last_uid = 0, uidvalidity = uidvalidity + 1 WHERE account_id = ?1 AND name = ?2",
        params![account_id, name],
    )?;
    Ok(())
}

/// Links every cached message again, oldest first, as if it had just arrived.
fn rethread(conn: &Connection) -> Result<()> {
    struct Old {
        id: i64,
        account_id: String,
        summary: Summary,
        date: i64,
        thread: String,
    }
    let old: Vec<Old> = {
        let mut stmt = conn.prepare(
            "SELECT id, account_id, message_id, in_reply_to, refs, subject, from_addr, to_addrs, cc_addrs, date, thread
             FROM messages ORDER BY date, id",
        )?;
        stmt.query_map([], |r| {
            let id: i64 = r.get(0)?;
            Ok(Old {
                id,
                account_id: r.get(1)?,
                summary: Summary {
                    message_id: r.get(2)?,
                    in_reply_to: r.get(3)?,
                    references: json_col_or_default("messages", "refs", id, &r.get::<_, String>(4)?),
                    subject: r.get(5)?,
                    from: json_opt("messages", "from_addr", id, r.get::<_, Option<String>>(6)?.as_deref()),
                    to: json_col_or_default("messages", "to_addrs", id, &r.get::<_, String>(7)?),
                    cc: json_col_or_default("messages", "cc_addrs", id, &r.get::<_, String>(8)?),
                    ..Default::default()
                },
                date: r.get(9)?,
                thread: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    conn.execute("UPDATE messages SET thread = ''", [])?;
    let mut set = conn.prepare("UPDATE messages SET thread = ?2, topic = ?3 WHERE id = ?1")?;
    for m in old {
        let links = Links::of(&m.summary, m.date);
        // The key stored before knew Exchange's thread index, which the cache does not keep.
        let thread = link_thread(conn, &m.account_id, &links, m.thread)?;
        set.execute(params![m.id, thread, links.topic])?;
    }
    Ok(())
}

/// Sort keys of every cached message, from its sender and subject.
fn fill_sort_keys(conn: &Connection) -> Result<()> {
    let rows: Vec<(i64, String, Option<String>)> = conn
        .prepare("SELECT id, subject, from_addr FROM messages")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut set = conn.prepare("UPDATE messages SET sort_sender = ?2, sort_subject = ?3 WHERE id = ?1")?;
    for (id, subject, from) in rows {
        let from: Option<Addr> = json_opt("messages", "from_addr", id, from.as_deref());
        set.execute(params![
            id,
            crate::message::sender_sort_key(from.as_ref()),
            crate::message::subject_sort_key(&subject)
        ])?;
    }
    Ok(())
}

const COLUMNS: &str = "m.id, m.account_id, m.folder, m.uid, m.message_id, m.in_reply_to, m.refs, m.subject,
    m.from_addr, m.to_addrs, m.cc_addrs, m.reply_to, m.date, m.size,
    m.seen, m.answered, m.flagged, m.draft, m.has_attachments, m.thread, m.bulk,
    (SELECT s.until FROM snoozed s WHERE s.account_id = m.account_id AND s.message_id = m.message_id
        AND s.folder = m.folder),
    (SELECT json_object('status', fu.status, 'due', fu.due,
            'deadline', fu.deadline, 'own_deadline', json(CASE WHEN fu.own_deadline THEN 'true' ELSE 'false' END),
            'repeat_secs', fu.repeat_secs, 'expect', fu.expect, 'kind', fu.kind,
            'ended', fu.ended, 'answered_by', CASE WHEN json_valid(fu.answered_by) THEN json(fu.answered_by) END,
            'answer', (SELECT a.id FROM messages a WHERE a.account_id = fu.account_id AND a.message_id = fu.answer_id LIMIT 1),
            'reminded', CASE WHEN json_valid(fu.reminded) THEN json(fu.reminded) ELSE json('[]') END,
            'sent', fu.sent, 'park', fu.park, 'park_folder', fu.park_folder, 'auto_reply', fu.auto_reply)
        FROM followups fu WHERE fu.account_id = m.account_id AND (fu.message_id = m.message_id OR fu.anchor = m.message_id)
        ORDER BY fu.status = 'waiting' DESC, fu.sent DESC LIMIT 1),
    m.forwarded, m.answered_all, m.keywords,
    (SELECT json_array(k.reply, k.reply_all, k.forward,
            (SELECT a.id FROM messages a WHERE a.account_id = k.account_id AND a.message_id = k.answer LIMIT 1))
        FROM marks k WHERE k.account_id = m.account_id AND k.message_id = m.message_id),
    (SELECT json_object('act', o.acts_kind, 'at', o.next_attempt, 'park', json(CASE WHEN o.followup_park THEN 'true' ELSE 'false' END),
            'queued', o.created)
        FROM outbox o WHERE o.account_id = m.account_id AND o.acts_on = m.message_id AND o.failed = 0
        ORDER BY o.id DESC LIMIT 1),
    EXISTS (SELECT 1 FROM followups fu WHERE fu.account_id = m.account_id AND fu.anchor = m.message_id
        AND fu.park = 'returned' AND fu.noticed = 0),
    m.dmarc, COALESCE(m.importance, 0),
    (SELECT sn.text FROM snippets sn WHERE sn.message_id = m.id),
    COALESCE(
        (SELECT p.answer FROM meeting_pending p WHERE p.account_id = m.account_id AND p.message_id = m.message_id),
        (SELECT a.answer FROM meeting_answers a WHERE a.account_id = m.account_id AND a.message_id = m.message_id))";
const COLUMN_COUNT: usize = 33;

fn snooze_row(r: &Row<'_>) -> rusqlite::Result<Snooze> {
    Ok(Snooze {
        account_id: r.get(0)?,
        message_id: r.get(1)?,
        folder: r.get(2)?,
        return_to: r.get(3)?,
        until: r.get(4)?,
        subject: r.get(5)?,
    })
}

/// `in:` accepts role words in both languages.
fn role_word(word: &str) -> Option<FolderRole> {
    Some(match word.to_lowercase().as_str() {
        "inbox" | "входящие" => FolderRole::Inbox,
        "sent" | "отправленные" => FolderRole::Sent,
        "drafts" | "черновики" => FolderRole::Drafts,
        "archive" | "архив" => FolderRole::Archive,
        "trash" | "корзина" => FolderRole::Trash,
        "spam" | "junk" | "спам" => FolderRole::Junk,
        "snoozed" | "отложенные" => FolderRole::Snoozed,
        _ => return None,
    })
}

fn message_row(r: &Row<'_>) -> rusqlite::Result<MessageRow> {
    let id: i64 = r.get(0)?;
    let addrs = |column: &'static str, i: usize| -> rusqlite::Result<Vec<Addr>> {
        Ok(json_col_or_default("messages", column, id, &r.get::<_, String>(i)?))
    };
    let followup = followups::info_of(id, r.get(22)?);
    let flags = Flags {
        seen: r.get(14)?,
        answered: r.get(15)?,
        flagged: r.get(16)?,
        draft: r.get(17)?,
        deleted: false,
        forwarded: r.get(23)?,
        answered_all: r.get(24)?,
    };
    let (done, my_answer) = marks::done_of(id, r.get(26)?);
    let outgoing = marks::outgoing_of(id, r.get(27)?);
    Ok(MessageRow {
        id,
        account_id: r.get(1)?,
        folder: r.get(2)?,
        uid: r.get(3)?,
        message_id: r.get(4)?,
        in_reply_to: r.get(5)?,
        references: json_col_or_default("messages", "refs", id, &r.get::<_, String>(6)?),
        subject: r.get(7)?,
        from: json_opt("messages", "from_addr", id, r.get::<_, Option<String>>(8)?.as_deref()),
        to: addrs("to_addrs", 9)?,
        cc: addrs("cc_addrs", 10)?,
        reply_to: addrs("reply_to", 11)?,
        date: r.get(12)?,
        size: r.get(13)?,
        marks: marks::marks_of(&flags, &done, outgoing.as_ref()),
        flags,
        keywords: json_col_or_default("messages", "keywords", id, &r.get::<_, String>(25)?),
        has_attachments: r.get(18)?,
        thread: r.get(19)?,
        bulk: r.get(20)?,
        thread_count: 1,
        thread_date: r.get(12)?,
        thread_size: unsigned(r.get(13)?),
        thread_senders: Vec::new(),
        thread_draft: false,
        snoozed_until: r.get(21)?,
        followup_due: followups::waiting_due(followup.as_ref()),
        followup,
        my_answer,
        outgoing,
        answer_came: r.get(28)?,
        dmarc: r.get(29)?,
        importance: Importance::from_db(r.get(30)?),
        thread_voices: Vec::new(),
        snippet: r.get::<_, Option<String>>(31)?.unwrap_or_default(),
        meeting_answer: r
            .get::<_, Option<String>>(32)?
            .and_then(|w| meeting_answers::answer_of(&w)),
    })
}

/// A count or a sum of sizes, never negative.
fn unsigned(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

fn addr_text(a: &Addr) -> String {
    match &a.name {
        Some(name) => format!("{name} {}", a.email),
        None => a.email.clone(),
    }
}

#[cfg(test)]
#[allow(
    clippy::too_many_lines,
    reason = "a test reads from its first line to its last: its steps are its length"
)]
mod tests {
    use super::*;

    pub(super) fn folder(name: &str, role: Option<FolderRole>) -> Folder {
        Folder {
            name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role,
            selectable: true,
            hidden: false,
        }
    }

    fn summary(subject: &str, date: i64) -> Summary {
        Summary {
            subject: subject.into(),
            from: Some(Addr {
                name: Some("Иван Петров".into()),
                email: "ivan@example.org".into(),
            }),
            date: Some(date),
            ..Default::default()
        }
    }

    /// The time Exchange received a letter is the server's own `DateTimeReceived`, not the date
    /// the sender wrote into the letter (0.8.13, ступень 4).
    #[test]
    fn the_time_of_receipt_of_a_letter_of_exchange_is_the_servers_own() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let mail = summary("Привет", 100);
        let msg = NewMessage {
            uid: 7,
            summary: &mail,
            fallback_date: 0,
            size: 10,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        store.insert_message("a", "INBOX", &msg).unwrap();
        // A letter that came by IMAP has no receipt time of its own.
        assert_eq!(store.ews_received("a", "INBOX", 7).unwrap(), None);
        store.ews_item_add("a", "INBOX", 7, "item-1", 1_800_000_000).unwrap();
        assert_eq!(store.ews_received("a", "INBOX", 7).unwrap(), Some(1_800_000_000));
        // Another mailbox, another folder, another letter: nothing.
        assert_eq!(store.ews_received("b", "INBOX", 7).unwrap(), None);
        assert_eq!(store.ews_received("a", "Archive", 7).unwrap(), None);
        assert_eq!(store.ews_received("a", "INBOX", 8).unwrap(), None);
    }

    #[test]
    fn a_row_of_the_list_shows_the_meeting_answer_that_stands() {
        use crate::calendar::Answer;
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let mail = Summary {
            message_id: Some("m@x".into()),
            ..summary("Встреча", 100)
        };
        let msg = NewMessage {
            uid: 1,
            summary: &mail,
            fallback_date: 0,
            size: 10,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        let id = store.insert_message("a", "INBOX", &msg).unwrap();
        assert_eq!(store.get(id).unwrap().unwrap().meeting_answer, None);
        store.meeting_answer_sent("a", "m@x", Answer::Accepted, 1).unwrap();
        assert_eq!(store.get(id).unwrap().unwrap().meeting_answer, Some(Answer::Accepted));
        store.queue_meeting_answer("a", "m@x", Answer::Declined, 5).unwrap();
        assert_eq!(store.get(id).unwrap().unwrap().meeting_answer, Some(Answer::Declined));
        store.cancel_meeting_answer("a", "m@x").unwrap();
        assert_eq!(store.get(id).unwrap().unwrap().meeting_answer, Some(Answer::Accepted));
    }

    #[test]
    fn known_addresses_ignore_case_in_any_alphabet() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let mail = summary("Привет", 100);
        let msg = NewMessage {
            uid: 1,
            summary: &mail,
            fallback_date: 0,
            size: 10,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        store.insert_message("a", "INBOX", &msg).unwrap();
        for prefix in ["иван", "ИВАН", "пЕт", "IVAN", "Ivan@"] {
            let found = store.known_addresses(prefix, 8).unwrap();
            assert_eq!(found.len(), 1, "{prefix}");
            assert_eq!(found[0].email, "ivan@example.org");
        }
        assert!(store.known_addresses("сидор", 8).unwrap().is_empty());
    }

    /// The folder's counts are kept by triggers (v16), not counted at each ask.
    #[test]
    fn folder_counters_follow_inserts_reads_and_deletes() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let counts = |store: &Store| {
            let f = store.folders(Some("a")).unwrap();
            let f = f.iter().find(|f| f.folder.name == "INBOX").unwrap();
            (f.total, f.unread)
        };
        let mail = summary("Привет", 100);
        let msg = |uid: u32, seen: bool| NewMessage {
            uid,
            summary: &mail,
            fallback_date: 0,
            size: 10,
            flags: Flags {
                seen,
                ..Default::default()
            },
            keywords: Vec::new(),
        };
        assert_eq!(counts(&store), (0, 0));

        store.insert_message("a", "INBOX", &msg(1, false)).unwrap();
        store.insert_message("a", "INBOX", &msg(2, true)).unwrap();
        assert_eq!(counts(&store), (2, 1));

        let seen = |seen: bool| Flags {
            seen,
            ..Default::default()
        };
        store.update_flags("a", "INBOX", &[(1, seen(true))]).unwrap();
        assert_eq!(counts(&store), (2, 0), "read: unread drops, total stays");
        store.update_flags("a", "INBOX", &[(1, seen(false))]).unwrap();
        assert_eq!(counts(&store), (2, 1), "unread again");

        store.remove_uids("a", "INBOX", &[1]).unwrap();
        assert_eq!(counts(&store), (1, 0), "gone: both drop");

        // A UID cached again is an upsert, not a second message.
        store.insert_message("a", "INBOX", &msg(2, false)).unwrap();
        assert_eq!(counts(&store), (1, 1));

        store.clear_folder("a", "INBOX").unwrap();
        assert_eq!(counts(&store), (0, 0), "a cleared folder");
    }

    /// A file cache has a second connection for the heavy reads; a write on the writer is
    /// visible to it (WAL), so the list, search and folder counts stay right.
    #[test]
    fn a_file_cache_reads_through_its_own_connection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("mail.sqlite")).unwrap();
        assert!(store.read.is_some(), "a file cache opens a read connection");
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let mail = summary("Привет", 100);
        let msg = NewMessage {
            uid: 1,
            summary: &mail,
            fallback_date: 0,
            size: 10,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        store.insert_message("a", "INBOX", &msg).unwrap();
        assert_eq!(store.list(&ListQuery::default()).unwrap().len(), 1);
        assert_eq!(store.folders(Some("a")).unwrap()[0].total, 1);
        assert_eq!(store.search("привет", None, 0, &[]).unwrap().len(), 1);
        // The second connection is read-only: it reads the writer's commit, and a stray write
        // through it is refused by the database rather than silently changing the cache.
        let read = store.read.as_ref().unwrap().lock().unwrap();
        assert!(read.is_readonly("main").unwrap(), "the read connection is read-only");
        let query_only: i64 = read.query_row("PRAGMA query_only", [], |r| r.get(0)).unwrap();
        assert_eq!(query_only, 1);
        let busy: i64 = read.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(busy, 5000);
        for conn in [&*read, &*store.conn()] {
            let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0)).unwrap();
            assert_eq!(cache, -16384);
        }
        assert!(
            read.execute("CREATE TABLE probe (x)", []).is_err(),
            "a write is refused"
        );
    }

    #[test]
    fn what_the_window_reads_does_not_wait_for_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("mail.sqlite")).unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let id = put(&store, "INBOX", 1, &with_ids("Привет", 100, "m@x", None), false);
        let thread = store.get(id).unwrap().unwrap().thread;
        store
            .save_person(&crate::store::people::Person {
                email: "ivan@example.org".into(),
                note: "заметка".into(),
                ..Default::default()
            })
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let held = store.conn();
        let answered = std::thread::scope(|scope| {
            let store = &store;
            scope.spawn(move || {
                store.label_counts("a").unwrap();
                assert_eq!(store.thread("a", &thread).unwrap().len(), 1);
                store.folder_by_role("a", FolderRole::Drafts).unwrap();
                assert!(
                    store
                        .find_by_message_id_any("a", "m@x", Some("INBOX"))
                        .unwrap()
                        .is_some()
                );
                store.is_trusted_sender("ivan@example.org").unwrap();
                store.avatar("key").unwrap();
                store.meeting_answer("a", "m@x").unwrap();
                assert!(!store.people("").unwrap().is_empty());
                assert!(store.person("ivan@example.org").unwrap().is_some());
                store.labels("a").unwrap();
                store.folder_prop("a", "INBOX").unwrap();
                store.folder_props("a").unwrap();
                store.hints().unwrap();
                store.snoozed_count(false).unwrap();
                store.snoozed_count(true).unwrap();
                store.followups_count().unwrap();
                assert_eq!(store.offline_progress("a", 0, false).unwrap(), (0, 1));
                // Nothing to change: the writer is not asked.
                assert!(!store.note_verdict(id, false).unwrap());
                store.note_importance(id + 1, Importance::High).unwrap();
                assert!(!store.followup_noticed("a", "<m@x>").unwrap());
                tx.send(()).unwrap();
            });
            let answered = rx.recv_timeout(Duration::from_secs(10));
            // Freed before the scope joins, or a waiting reader would hang the test.
            drop(held);
            answered
        });
        answered.expect("a read waited for the writer's lock");
    }

    /// "Snooze" on a series is one commit; a letter snoozed again keeps where it first came
    /// from, and one already waiting in Snoozed goes back where it was.
    #[test]
    fn snoozing_a_series_is_one_commit_and_keeps_the_first_destination() {
        let store = Store::open_in_memory().unwrap();
        let return_to = |store: &Store, now: i64, mid: &str| {
            store
                .snoozes_due(now)
                .unwrap()
                .into_iter()
                .find(|s| s.message_id == mid)
                .unwrap()
                .return_to
        };
        store
            .snooze_add_batch("a", "Snoozed", "INBOX", 100, &[("m1".into(), "Письмо".into())])
            .unwrap();
        assert_eq!(return_to(&store, 100, "m1"), "INBOX");
        // Snoozed again while it waits in Snoozed: the first destination stays.
        store
            .snooze_add_batch("a", "Snoozed", "Snoozed", 200, &[("m1".into(), "Письмо".into())])
            .unwrap();
        assert_eq!(return_to(&store, 200, "m1"), "INBOX", "the first destination stays");
        // From Sent it goes back to Sent.
        store
            .snooze_add_batch("a", "Snoozed", "Sent", 300, &[("m2".into(), "Ответ".into())])
            .unwrap();
        assert_eq!(return_to(&store, 300, "m2"), "Sent");
        // Put into Snoozed by another client: back to Snoozed it would never come to the user.
        store
            .snooze_add_batch("a", "Snoozed", "Snoozed", 350, &[("m3".into(), String::new())])
            .unwrap();
        assert_eq!(return_to(&store, 350, "m3"), "INBOX", "with no folder list yet");
        let mut inbox = folder("Inbox", Some(FolderRole::Inbox));
        inbox.display_name = "Входящие".into();
        store.replace_folders("a", &[inbox]).unwrap();
        store
            .snooze_add_batch("a", "Snoozed", "Snoozed", 350, &[("m3".into(), String::new())])
            .unwrap();
        assert_eq!(return_to(&store, 350, "m3"), "INBOX", "the first destination stays");
        store
            .snooze_add_batch("a", "Snoozed", "Snoozed", 350, &[("m4".into(), String::new())])
            .unwrap();
        assert_eq!(return_to(&store, 350, "m4"), "Inbox");
        // A whole series lands in one call.
        let batch: Vec<(String, String)> = (0..50).map(|i| (format!("b{i}"), format!("S{i}"))).collect();
        store.snooze_add_batch("a", "Snoozed", "INBOX", 400, &batch).unwrap();
        assert_eq!(store.snoozes_due(1000).unwrap().len(), 54, "m1 to m4 and the fifty");
    }

    /// The GUI sends only the fields it sets; a folder query without `unread_only` once failed.
    #[test]
    fn list_query_accepts_partial_json() {
        let q: ListQuery =
            serde_json::from_str(r#"{"account_id":"a","folder":"INBOX","limit":200,"offset":0}"#).unwrap();
        assert_eq!(q.folder.as_deref(), Some("INBOX"));
        assert!(!q.unread_only);
    }

    #[test]
    fn unified_inbox_search_and_flags() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders(
                "a",
                &[
                    folder("INBOX", Some(FolderRole::Inbox)),
                    folder("Sent", Some(FolderRole::Sent)),
                ],
            )
            .unwrap();
        store
            .replace_folders("b", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();

        fn msg(uid: u32, summary: &Summary, seen: bool) -> NewMessage<'_> {
            NewMessage {
                uid,
                summary,
                fallback_date: 0,
                size: 10,
                flags: Flags {
                    seen,
                    ..Default::default()
                },
                keywords: Vec::new(),
            }
        }
        let id1 = store
            .insert_message("a", "INBOX", &msg(1, &summary("Счёт за октябрь", 100), false))
            .unwrap();
        store
            .insert_message("b", "INBOX", &msg(7, &summary("Отчёт", 200), true))
            .unwrap();
        store
            .insert_message("a", "Sent", &msg(3, &summary("Ответ", 300), false))
            .unwrap();

        let inbox = store.list(&ListQuery::default()).unwrap();
        assert_eq!(
            inbox.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(),
            ["Отчёт", "Счёт за октябрь"]
        );
        let unread = store
            .list(&ListQuery {
                unread_only: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(unread.len(), 1);

        assert_eq!(store.search("счёт", None, 0, &[]).unwrap().len(), 1);
        assert_eq!(store.search("петров", None, 0, &[]).unwrap().len(), 3);
        store.save_body(id1, b"raw", "оплатить до пятницы").unwrap();
        assert_eq!(store.search("пятниц", None, 0, &[]).unwrap()[0].id, id1);
        assert!(store.search("\"", None, 0, &[]).unwrap().is_empty());

        assert_eq!(
            store
                .update_flags(
                    "a",
                    "INBOX",
                    &[(
                        1,
                        Flags {
                            seen: true,
                            ..Default::default()
                        }
                    )]
                )
                .unwrap(),
            1
        );
        assert!(store.get(id1).unwrap().unwrap().flags.seen);
        // Read while the unread list is open: it stays there until the list changes.
        let unread = |keep_ids: Vec<i64>, threads: bool| {
            store
                .list(&ListQuery {
                    unread_only: true,
                    keep_ids,
                    threads,
                    ..Default::default()
                })
                .unwrap()
        };
        assert!(unread(vec![], false).is_empty());
        for threads in [false, true] {
            let kept = unread(vec![id1], threads);
            assert_eq!(kept.len(), 1);
            assert!(kept[0].flags.seen);
        }

        let folders = store.folders(Some("a")).unwrap();
        assert_eq!(folders.iter().find(|f| f.folder.name == "INBOX").unwrap().unread, 0);

        store.remove_uids("a", "INBOX", &[1]).unwrap();
        assert!(store.get(id1).unwrap().is_none());
        assert!(store.search("пятниц", None, 0, &[]).unwrap().is_empty());

        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        assert!(
            store
                .list(&ListQuery {
                    role: Some(FolderRole::Sent),
                    ..Default::default()
                })
                .unwrap()
                .is_empty()
        );
    }

    pub(super) fn with_ids(subject: &str, date: i64, id: &str, parent: Option<&str>) -> Summary {
        Summary {
            message_id: Some(id.into()),
            in_reply_to: parent.map(Into::into),
            references: parent.map(|p| vec![p.to_owned()]).unwrap_or_default(),
            ..summary(subject, date)
        }
    }

    pub(super) fn put(store: &Store, folder: &str, uid: u32, s: &Summary, seen: bool) -> i64 {
        let msg = NewMessage {
            uid,
            summary: s,
            fallback_date: 0,
            size: 1,
            flags: Flags {
                seen,
                ..Default::default()
            },
            keywords: Vec::new(),
        };
        store.insert_message("a", folder, &msg).unwrap()
    }

    /// A label set elsewhere reaches the cache only if a later fetch of the same letter
    /// updates its keywords: `keywords` was written at the first insert and never again.
    #[test]
    fn a_later_fetch_updates_the_keywords_it_brought() {
        let store = mailbox();
        let s = summary("Отчёт", 100);
        let first = NewMessage {
            uid: 7,
            summary: &s,
            fallback_date: 0,
            size: 1,
            flags: Flags {
                seen: true,
                ..Default::default()
            },
            keywords: Vec::new(),
        };
        let id = store.insert_message("a", "INBOX", &first).unwrap();
        assert!(store.get(id).unwrap().unwrap().keywords.is_empty());

        let again = NewMessage {
            keywords: vec!["depesha-work".into()],
            ..first
        };
        store.insert_message("a", "INBOX", &again).unwrap();
        assert_eq!(store.get(id).unwrap().unwrap().keywords, ["depesha-work"]);
    }

    #[test]
    fn sync_keeps_flags_the_server_has_not_stored_yet() {
        let store = mailbox();
        let id = put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let seen = |store: &Store| store.get(id).unwrap().unwrap().flags.seen;
        let server = |seen| {
            [(
                7,
                Flags {
                    seen,
                    ..Default::default()
                },
            )]
        };

        // Opened here; a sync from before the server stored \Seen does not unread it.
        store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
        assert!(seen(&store));
        assert_eq!(store.update_flags("a", "INBOX", &server(false)).unwrap(), 0);
        assert!(seen(&store));

        // Two changes in flight: the later value holds until both are answered.
        store.change_flags("a", "INBOX", &[7], FlagChange::Seen(false)).unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.update_flags("a", "INBOX", &server(true)).unwrap();
        assert!(!seen(&store));

        // All answered: the server is right again, other clients' changes included.
        store.settle_flags("a", "INBOX", &[7]);
        store.update_flags("a", "INBOX", &server(true)).unwrap();
        assert!(seen(&store));
        store.settle_flags("a", "INBOX", &[7]);
        store.update_flags("a", "INBOX", &server(false)).unwrap();
        assert!(!seen(&store));
    }

    #[test]
    fn offline_batches_continue_past_the_byte_limit_and_stalled_letters() {
        let store = mailbox();
        let mut stalled = HashSet::new();
        for uid in 1..=28 {
            let item = NewMessage {
                uid,
                summary: &summary("Offline", i64::from(uid)),
                fallback_date: 0,
                size: 12 * 1024 * 1024,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            let id = store.insert_message("a", "INBOX", &item).unwrap();
            if uid > 3 {
                stalled.insert(id);
            }
        }
        for uid in [3, 2, 1] {
            let batch = store.offline_batch("a", 0, true, &stalled).unwrap();
            assert_eq!(batch.messages.len(), 1);
            let (id, _, actual, _) = batch.messages[0];
            assert_eq!(actual, uid);
            assert_eq!(batch.has_more, uid != 1);
            store.save_body(id, b"raw", "text").unwrap();
        }
        let empty = store.offline_batch("a", 0, true, &stalled).unwrap();
        assert!(empty.messages.is_empty() && !empty.has_more);
    }

    #[test]
    fn offline_batches_accept_exact_budget_and_single_larger_message() {
        let store = mailbox();
        for (uid, size) in [(1, 21), (2, 10), (3, 10)] {
            let item = NewMessage {
                uid,
                summary: &summary("Offline", i64::from(uid)),
                fallback_date: 0,
                size: size * 1024 * 1024,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            store.insert_message("a", "INBOX", &item).unwrap();
        }
        let first = store.offline_batch("a", 0, true, &HashSet::new()).unwrap();
        assert_eq!(first.messages.len(), 2);
        assert!(first.has_more);
        for (id, _, _, _) in first.messages {
            store.save_body(id, b"raw", "text").unwrap();
        }
        let last = store.offline_batch("a", 0, true, &HashSet::new()).unwrap();
        assert_eq!(last.messages.len(), 1);
        assert_eq!(last.messages[0].2, 1);
        assert!(!last.has_more);
    }

    #[test]
    fn offline_window_picks_recent_text_mail() {
        let store = mailbox();
        let old = put(&store, "INBOX", 1, &summary("Старое", 100), true);
        let fresh = put(&store, "INBOX", 2, &summary("Свежее", 1_000), true);
        let sent = put(&store, "Sent", 3, &summary("Ответ", 1_100), true);
        put(&store, "Trash", 4, &summary("Удалённое", 1_200), true);
        let files = Summary {
            has_attachments: true,
            ..summary("С файлом", 1_300)
        };
        let with_files = put(&store, "INBOX", 5, &files, true);

        let ids = |attachments| -> Vec<i64> {
            store
                .bodies_missing("a", 500, attachments, 10)
                .unwrap()
                .into_iter()
                .map(|(id, _, _, _)| id)
                .collect()
        };
        // Newest first; the old one, Trash and (by default) attachments stay out.
        assert_eq!(ids(false), [sent, fresh]);
        assert_eq!(ids(true), [with_files, sent, fresh]);
        assert_eq!(store.offline_progress("a", 500, false).unwrap(), (0, 2));

        store.save_body(fresh, b"raw", "text").unwrap();
        assert_eq!(ids(false), [sent]);
        assert_eq!(store.offline_progress("a", 500, false).unwrap(), (1, 2));
        assert_eq!(store.offline_progress("a", 0, false).unwrap(), (1, 3));
        assert!(!ids(false).contains(&old));
    }

    /// The offline window is a product setting: a letter bigger than the background
    /// prefetch's byte budget stays offline. A letter that stalls the download is given up
    /// on by the prefetch itself, not by narrowing the window.
    #[test]
    fn offline_window_keeps_large_attachments() {
        let store = mailbox();
        let big = Summary {
            has_attachments: true,
            ..summary("Большое", 1_000)
        };
        let msg = NewMessage {
            uid: 9,
            summary: &big,
            fallback_date: 0,
            size: 10 * 1024 * 1024,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        let id = store.insert_message("a", "INBOX", &msg).unwrap();
        let missing: Vec<i64> = store
            .bodies_missing("a", 500, true, 10)
            .unwrap()
            .into_iter()
            .map(|(id, _, _, _)| id)
            .collect();
        assert!(missing.contains(&id), "a 10 MiB letter stays in the offline window");
        assert_eq!(store.offline_progress("a", 500, true).unwrap(), (0, 1));
    }

    pub(super) fn mailbox() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders(
                "a",
                &[
                    folder("INBOX", Some(FolderRole::Inbox)),
                    folder("Sent", Some(FolderRole::Sent)),
                    folder("Trash", Some(FolderRole::Trash)),
                    folder("Snoozed", None),
                ],
            )
            .unwrap();
        store
    }

    #[test]
    fn a_send_started_is_remembered_until_it_ends() {
        let store = mailbox();
        let id = store
            .outbox_add("a", &Draft::default(), 100, 100, 0, &FollowupPlan::default(), None)
            .unwrap();
        // Marked as sending: a restart reading the cache can see the send was cut short.
        assert!(store.outbox_sending(id, 150).unwrap().is_some());
        assert_eq!(store.outbox().unwrap()[0].sending_started, 150);
        // A retry later ends the send and clears the mark.
        store.outbox_retry_later(id, 200, "network", false).unwrap();
        assert_eq!(store.outbox().unwrap()[0].sending_started, 0);
        // «Send now» succeeds once nothing is in flight.
        assert_eq!(store.outbox_requeue(id, 400).unwrap(), Requeued::Now);
        assert_eq!(store.outbox().unwrap()[0].sending_started, 0);
        // «Send now» landing while the letter is on the wire does not clear the mark from
        // under the attempt (that would let it and the attempt both claim the letter): the
        // caller is told it did not requeue (the app remembers the request in memory instead,
        // `AppState::resend_requested`), and the row is left exactly as the attempt has it.
        store.outbox_sending(id, 500).unwrap();
        assert_eq!(store.outbox_requeue(id, 600).unwrap(), Requeued::InFlight);
        assert_eq!(
            store.outbox().unwrap()[0].sending_started,
            500,
            "not cleared out from under the attempt"
        );
    }

    #[test]
    fn an_outbox_letter_keeps_the_agent_that_queued_it() {
        let store = mailbox();
        let plan = FollowupPlan::default();
        store
            .outbox_add("a", &Draft::default(), 100, 100, 0, &plan, Some("Claude Code"))
            .unwrap();
        store
            .outbox_add("a", &Draft::default(), 100, 200, 0, &plan, None)
            .unwrap();
        let by: Vec<Option<String>> = store.outbox().unwrap().into_iter().map(|i| i.by).collect();
        assert_eq!(by, [Some("Claude Code".to_owned()), None]);
    }

    /// A letter on the wire and a letter that is no longer there are told apart: only the
    /// first is worth remembering a «send now» for, since nothing will settle for the second.
    #[test]
    fn a_send_now_tells_a_letter_gone_from_one_on_the_wire() {
        let store = mailbox();
        let id = store
            .outbox_add("a", &Draft::default(), 100, 100, 0, &FollowupPlan::default(), None)
            .unwrap();
        assert_eq!(store.outbox_requeue(id + 1, 100).unwrap(), Requeued::Gone);
        store.outbox_sending(id, 100).unwrap();
        assert_eq!(store.outbox_requeue(id, 110).unwrap(), Requeued::InFlight);
        // The attempt settled and left the letter in the queue: «send now» takes it at once.
        store.outbox_retry_later(id, 200, "timeout", false).unwrap();
        assert_eq!(store.outbox_requeue(id, 210).unwrap(), Requeued::Now);
        // The letter left or was discarded: the row is gone, not on the wire.
        store.outbox_remove(id).unwrap();
        assert_eq!(store.outbox_requeue(id, 300).unwrap(), Requeued::Gone);
    }

    #[test]
    fn a_letter_is_found_in_the_folder_named() {
        let store = mailbox();
        // The same letter copied to oneself: Inbox and Sent share one Message-ID.
        let inbox = put(&store, "INBOX", 1, &with_ids("Смета", 100, "q@x", None), true);
        let sent = put(&store, "Sent", 1, &with_ids("Смета", 100, "q@x", None), true);
        // The folder the notification named wins; another folder falls back to any copy.
        assert_eq!(
            store.find_by_message_id_any("a", "q@x", Some("Sent")).unwrap(),
            Some((sent, "Sent".to_owned()))
        );
        assert_eq!(
            store.find_by_message_id_any("a", "q@x", Some("INBOX")).unwrap(),
            Some((inbox, "INBOX".to_owned()))
        );
        assert_eq!(
            store.find_by_message_id_any("a", "q@x", Some("Trash")).unwrap(),
            Some((inbox, "INBOX".to_owned()))
        );
        assert!(store.find_by_message_id_any("a", "nope@x", None).unwrap().is_none());
    }

    #[test]
    fn conversations_group_into_one_row() {
        let store = mailbox();
        put(&store, "INBOX", 1, &with_ids("Договор", 100, "a@x", None), true);
        put(
            &store,
            "Sent",
            1,
            &with_ids("Re: Договор", 200, "b@x", Some("a@x")),
            true,
        );
        put(
            &store,
            "INBOX",
            2,
            &with_ids("Re: Договор", 300, "c@x", Some("a@x")),
            false,
        );
        put(&store, "INBOX", 3, &summary("Другое", 250), true);

        let q = ListQuery {
            threads: true,
            ..Default::default()
        };
        let rows = store.list(&q).unwrap();
        assert_eq!(rows.len(), 2);
        // My answer from Sent counts as a letter of the conversation.
        assert_eq!(
            (rows[0].subject.as_str(), rows[0].thread_count, rows[0].flags.seen),
            ("Re: Договор", 3, false)
        );
        assert_eq!(rows[1].thread_count, 1);

        // The conversation view includes my answer from Sent, oldest first.
        let conv = store.thread("a", &rows[0].thread).unwrap();
        assert_eq!(conv.iter().map(|m| m.date).collect::<Vec<_>>(), [100, 200, 300]);
    }

    #[test]
    fn selected_conversations_match_the_scoped_list() {
        let store = mailbox();
        let root = with_ids("План", 100, "root@x", None);
        let first = put(&store, "INBOX", 1, &root, false);
        let last = put(
            &store,
            "INBOX",
            2,
            &with_ids("Re: План", 200, "reply@x", Some("root@x")),
            true,
        );
        let unrelated = put(&store, "INBOX", 3, &summary("Другая тема", 300), true);
        store
            .replace_folders("b", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let other_account = store
            .insert_message(
                "b",
                "INBOX",
                &NewMessage {
                    uid: 1,
                    summary: &root,
                    fallback_date: 0,
                    size: 5,
                    flags: Flags::default(),
                    keywords: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(thread_of(&store, first), thread_of(&store, other_account));

        let query = ListQuery {
            threads: true,
            ..Default::default()
        };
        let selected = |q: &ListQuery, ids: &[i64]| store.list_with_groups(q, Some(ids)).unwrap();
        let expected = store.list(&query).unwrap().into_iter().find(|r| r.id == last).unwrap();
        assert_eq!(expected.thread_count, 2);
        assert!(!expected.flags.seen);
        assert_eq!(selected(&query, &[first, last, last]), [expected]);
        let unread = ListQuery {
            unread_only: true,
            ..query.clone()
        };
        assert_eq!(selected(&unread, &[last])[0].id, first);
        assert!(selected(&unread, &[unrelated]).is_empty());
        let scoped = ListQuery {
            account_id: Some("a".into()),
            ..query.clone()
        };
        assert!(selected(&scoped, &[other_account]).is_empty());
        let sorted = ListQuery {
            sort: vec![SortKey {
                by: SortField::Unread,
                desc: true,
            }],
            pins: vec![Pin {
                id: unrelated,
                unread: true,
                flagged: false,
            }],
            ..scoped
        };
        let expected = store.list(&sorted).unwrap();
        assert_eq!(expected[0].id, unrelated);
        let page = ListQuery {
            limit: 1,
            offset: 10,
            ..sorted
        };
        assert_eq!(selected(&page, &[last, unrelated]), expected);
        for q in [&query, &page] {
            let plan = plans(&store, || selected(q, &[first]));
            assert!(
                plan.iter()
                    .any(|line| line.contains("account_id=? AND folder=? AND thread=?")),
                "{plan:#?}"
            );
        }
        store.remove_uids("a", "INBOX", &[2]).unwrap();
        assert!(selected(&query, &[last]).is_empty());
        assert!(selected(&query, &[]).is_empty());
    }

    pub(super) fn from_to(mut s: Summary, from: &str, to: &str) -> Summary {
        s.from = Some(Addr {
            name: None,
            email: from.into(),
        });
        s.to = vec![Addr {
            name: None,
            email: to.into(),
        }];
        s
    }

    fn thread_of(store: &Store, id: i64) -> String {
        store.get(id).unwrap().unwrap().thread
    }

    #[test]
    fn answers_without_references_join_the_conversation() {
        let store = mailbox();
        let a = put(&store, "INBOX", 1, &with_ids("Договор", 100, "a@x", None), true);
        // Outlook: only In-Reply-To, the parent's id, no References.
        let mut b = with_ids("RE: Договор", 200, "b@x", None);
        b.in_reply_to = Some("a@x".into());
        let b = put(&store, "Sent", 1, &b, true);
        let mut c = with_ids("RE: Договор", 300, "c@x", None);
        c.in_reply_to = Some("b@x".into());
        let c = put(&store, "INBOX", 2, &c, true);
        assert_eq!(thread_of(&store, b), thread_of(&store, a));
        assert_eq!(thread_of(&store, c), thread_of(&store, a));
    }

    #[test]
    fn an_answer_that_came_first_is_joined_by_its_original() {
        let store = mailbox();
        let mut c = with_ids("Re: План", 300, "c@x", None);
        c.in_reply_to = Some("b@x".into());
        let c = put(&store, "INBOX", 1, &c, true);
        let a = put(&store, "INBOX", 2, &with_ids("План", 100, "a@x", None), true);
        let b = put(&store, "Sent", 1, &with_ids("Re: План", 200, "b@x", Some("a@x")), true);
        assert_eq!(thread_of(&store, a), thread_of(&store, b));
        assert_eq!(thread_of(&store, c), thread_of(&store, a));
    }

    #[test]
    fn answers_without_headers_match_by_subject_between_the_same_people() {
        let store = mailbox();
        let a = put(
            &store,
            "INBOX",
            1,
            &from_to(with_ids("Счёт", 100, "a@x", None), "ivan@x", "me@x"),
            true,
        );
        // My answer from a phone that sets no In-Reply-To.
        let b = put(
            &store,
            "Sent",
            1,
            &from_to(with_ids("Re: счёт ", 200, "b@x", None), "me@x", "ivan@x"),
            true,
        );
        // Someone else with the same subject is another conversation.
        let c = put(
            &store,
            "INBOX",
            2,
            &from_to(with_ids("Re: Счёт", 300, "c@x", None), "petr@x", "me@x"),
            true,
        );
        // So is the same subject a year later.
        let d = put(
            &store,
            "INBOX",
            3,
            &from_to(with_ids("Re: Счёт", 100 + 365 * 86_400, "d@x", None), "ivan@x", "me@x"),
            true,
        );
        assert_eq!(thread_of(&store, b), thread_of(&store, a));
        assert_ne!(thread_of(&store, c), thread_of(&store, a));
        assert_ne!(thread_of(&store, d), thread_of(&store, a));
    }

    #[test]
    fn the_verdict_of_the_receiving_server_rides_with_the_letter() {
        let store = mailbox();
        let mut vouched = from_to(with_ids("Отпуск", 100, "a@x", None), "ozon@ozon.example", "me@x");
        vouched.dmarc = true;
        put(&store, "INBOX", 1, &vouched, true);
        let reply = from_to(
            with_ids("Re: Отпуск", 200, "b@x", Some("a@x")),
            "me@x",
            "ozon@ozon.example",
        );
        put(&store, "Sent", 1, &reply, true);
        let other = put(&store, "INBOX", 2, &summary("Другое", 300), true);
        let rows = store
            .list(&ListQuery {
                threads: true,
                ..Default::default()
            })
            .unwrap();
        let row = rows.iter().find(|r| r.subject == "Отпуск").unwrap();
        // The newest writer stands last, and each keeps what the server said of them.
        let voices: Vec<_> = row
            .thread_voices
            .iter()
            .map(|v| (v.from.email.as_str(), v.dmarc))
            .collect();
        assert_eq!(voices, [("ozon@ozon.example", true), ("me@x", false)]);
        assert!(row.thread_voices.iter().all(|v| v.id > 0));
        assert!(!rows.iter().find(|r| r.subject == "Другое").unwrap().dmarc);

        // A letter cached before the column learns it when opened.
        assert!(!store.get(other).unwrap().unwrap().dmarc);
        assert!(store.note_verdict(other, true).unwrap(), "the verdict changed");
        assert!(store.get(other).unwrap().unwrap().dmarc);
        // Told the same again, there is nothing to tell the list.
        assert!(!store.note_verdict(other, true).unwrap());
    }

    #[test]
    fn a_logo_is_allowed_only_for_a_vouched_letter_outside_spam_and_trash() {
        let store = mailbox();
        store
            .replace_folders(
                "a",
                &[
                    folder("INBOX", Some(FolderRole::Inbox)),
                    folder("Junk", Some(FolderRole::Junk)),
                    folder("Trash", Some(FolderRole::Trash)),
                ],
            )
            .unwrap();
        let letter = |dmarc: bool| {
            let mut s = from_to(with_ids("Скидки", 100, "a@x", None), "ozon@ozon.example", "me@x");
            s.dmarc = dmarc;
            s
        };
        let inbox = put(&store, "INBOX", 1, &letter(true), true);
        let unvouched = put(&store, "INBOX", 2, &letter(false), true);
        let spam = put(&store, "Junk", 1, &letter(true), true);
        let bin = put(&store, "Trash", 1, &letter(true), true);
        assert!(store.logo_allowed(inbox, "OZON@ozon.example").unwrap());
        assert!(!store.logo_allowed(unvouched, "ozon@ozon.example").unwrap());
        assert!(!store.logo_allowed(spam, "ozon@ozon.example").unwrap());
        assert!(!store.logo_allowed(bin, "ozon@ozon.example").unwrap());
        // Another sender than the letter's, and a letter that is not there.
        assert!(!store.logo_allowed(inbox, "evil@evil.example").unwrap());
        assert!(!store.logo_allowed(9999, "ozon@ozon.example").unwrap());
    }

    #[test]
    fn importance_rides_with_the_letter_and_is_searched_for_by_is_important() {
        let store = mailbox();
        let mut urgent = summary("Срочно", 100);
        urgent.importance = Importance::High;
        let mut calm = summary("Не к спеху", 200);
        calm.importance = Importance::Low;
        let urgent_id = put(&store, "INBOX", 1, &urgent, false);
        put(&store, "INBOX", 2, &calm, false);
        put(&store, "INBOX", 3, &summary("Обычное", 300), false);
        let rows = store.list(&ListQuery::default()).unwrap();
        let of = |subject: &str| rows.iter().find(|r| r.subject == subject).unwrap().importance;
        assert_eq!(of("Срочно"), Importance::High);
        // The low one is kept too: showing it later needs no new migration (#72, 3.1 А).
        assert_eq!(of("Не к спеху"), Importance::Low);
        assert_eq!(of("Обычное"), Importance::Normal);

        let found = |text: &str| -> Vec<String> {
            store
                .search(text, None, 50, &[])
                .unwrap()
                .into_iter()
                .map(|r| r.subject)
                .collect()
        };
        assert_eq!(found("is:important"), ["Срочно"]);
        assert_eq!(found("это:важное"), ["Срочно"]);

        // The headers of a letter whose bytes arrive later say it for the rows cached before.
        let raw = b"Importance: High\r\nFrom: a@x\r\nSubject: Plain\r\n\r\nHi";
        let plain = store
            .list(&ListQuery::default())
            .unwrap()
            .into_iter()
            .find(|r| r.subject == "Обычное")
            .unwrap();
        store.save_body(plain.id, raw, "Hi").unwrap();
        assert_eq!(store.get(plain.id).unwrap().unwrap().importance, Importance::High);
        // A letter whose MIME says nothing does not take the importance away (EWS keeps it as a property).
        store.note_importance(urgent_id, Importance::Normal).unwrap();
        assert_eq!(store.get(urgent_id).unwrap().unwrap().importance, Importance::High);
        store.note_importance(urgent_id, Importance::Low).unwrap();
        assert_eq!(store.get(urgent_id).unwrap().unwrap().importance, Importance::Low);
    }

    /// Builds of the importance branch before the address book had an empty step 23.
    #[test]
    fn a_cache_that_skipped_the_address_book_gets_its_tables_in_step_26() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let store = Store::open(&path).unwrap();
            let conn = store.conn();
            conn.execute_batch(
                "DROP TABLE person_addresses; DROP TABLE persons; ALTER TABLE people_v22 RENAME TO people;
                 DROP TABLE backfills;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 25).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let conn = store.conn();
        for table in ["persons", "person_addresses", "backfills"] {
            assert_eq!(
                count(
                    &conn,
                    &format!("SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = '{table}'")
                ),
                1,
                "{table}"
            );
        }
        assert_eq!(user_version(&conn).unwrap(), MIGRATIONS.len() as i64);
    }

    #[test]
    fn the_table_of_the_backfills_belongs_to_a_step_of_the_cache() {
        let store = mailbox();
        let conn = store.conn();
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM pragma_table_info('backfills')"), 3);
        // The importance of a letter is unknown (NULL) until its headers are read.
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'importance' AND \"notnull\" = 0"
            ),
            1
        );
    }

    #[test]
    fn a_backfill_does_not_call_normal_a_letter_whose_headers_do_not_end_in_the_head() {
        let store = mailbox();
        let junk: String = (0..400)
            .map(|i| format!("X-Microsoft-Antispam-Mailbox-Delivery: {i:0>40}\r\n"))
            .collect();
        let raw = format!("From: a@x\r\n{junk}Importance: High\r\nSubject: x\r\n\r\nтело").into_bytes();
        assert!(raw.len() > 20_000);
        let id = put(&store, "INBOX", 1, &summary("Письмо", 100), false);
        store
            .conn()
            .execute("INSERT INTO bodies (message_id, raw) VALUES (?1, ?2)", params![id, raw])
            .unwrap();
        store.forget_importance(id);
        assert!(store.backfill_importance(10).unwrap());
        let stored: Option<i64> = store
            .conn()
            .query_row("SELECT importance FROM messages WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert!(
            stored.is_none() || stored == Some(Importance::High.to_db()),
            "not Normal: {stored:?}"
        );
    }

    fn stored_importance(store: &Store, id: i64) -> Option<i64> {
        store
            .conn()
            .query_row("SELECT importance FROM messages WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_headers_fetch_again_keeps_the_verdict_and_the_importance_already_known() {
        let store = mailbox();
        let mut known = summary("Письмо", 100);
        known.dmarc = true;
        known.importance = Importance::High;
        let id = put(&store, "INBOX", 1, &known, false);
        // The same letter once more, read by a session that knows no receiver and sees a head
        // without the header: nothing it says is a verdict or a Normal importance.
        let blind = summary("Письмо", 100);
        assert_eq!(put(&store, "INBOX", 1, &blind, false), id);
        assert!(store.get(id).unwrap().unwrap().dmarc);
        assert_eq!(stored_importance(&store, id), Some(Importance::High.to_db()));
        // An unknown importance still learns from it.
        store.forget_importance(id);
        put(&store, "INBOX", 1, &blind, false);
        assert_eq!(stored_importance(&store, id), Some(Importance::Normal.to_db()));
    }

    #[test]
    fn a_letter_whose_body_came_after_the_backfill_learns_its_importance_from_it() {
        let store = mailbox();
        let id = put(&store, "INBOX", 1, &summary("Письмо", 100), false);
        store.forget_importance(id);
        store
            .save_body(id, "From: a@x\r\nSubject: x\r\n\r\nтело".as_bytes(), "тело")
            .unwrap();
        assert_eq!(stored_importance(&store, id), Some(Importance::Normal.to_db()));
    }

    #[test]
    fn of_duplicate_message_ids_the_newest_copy_is_found() {
        let store = mailbox();
        let mut s = summary("Черновик", 100);
        s.message_id = Some("dup@depesha.local".into());
        let old = put(&store, "INBOX", 3, &s, true);
        let new = put(&store, "INBOX", 9, &s, true);
        let middle = put(&store, "INBOX", 5, &s, true);
        assert_ne!(old, middle);
        let found = store
            .find_by_message_id("a", "INBOX", "<dup@depesha.local>")
            .unwrap()
            .unwrap();
        assert_eq!((found.id, found.uid), (new, 9));
    }

    #[test]
    fn a_batch_of_the_backfill_holds_the_cache_for_a_moment() {
        let store = mailbox();
        let big = format!("Importance: High\r\nSubject: x\r\n\r\n{}", "тело ".repeat(40_000)).into_bytes();
        for uid in 1..=100u32 {
            let id = put(&store, "INBOX", uid, &summary("Письмо", 100 + i64::from(uid)), false);
            store
                .conn()
                .execute(
                    "INSERT INTO bodies (message_id, raw) VALUES (?1, ?2)",
                    params![id, big.clone()],
                )
                .unwrap();
            store.forget_importance(id);
        }
        store.take_longest_lock();
        store.backfill_importance(100).unwrap();
        let held = store.take_longest_lock();
        assert!(
            held < Duration::from_millis(250),
            "the batch held the cache for {held:?}"
        );
        // Only the head of a letter is read: the 400 KB of body stay where they are.
        let high = store
            .list(&ListQuery::default())
            .unwrap()
            .iter()
            .filter(|r| r.importance == Importance::High)
            .count();
        assert_eq!(high, 100);
    }

    /// The step only adds the column: the headers of the letters cached before it are read
    /// afterwards, in batches, once.
    #[test]
    fn the_importance_of_cached_letters_is_read_in_batches_after_the_start_and_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let ids: Vec<i64> = {
            let store = Store::open(&path).unwrap();
            store
                .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
                .unwrap();
            let mut ids = Vec::new();
            for (uid, header) in [
                (1u32, "X-Priority: 1 (Highest)"),
                (2, "Subject: calm"),
                (3, "Importance: High"),
                (4, "Importance: Low"),
            ] {
                let id = put(&store, "INBOX", uid, &summary("Письмо", 100 + i64::from(uid)), false);
                store
                    .conn()
                    .execute(
                        "INSERT INTO bodies (message_id, raw) VALUES (?1, ?2)",
                        params![id, format!("{header}\r\nSubject: x\r\n\r\nHi").into_bytes()],
                    )
                    .unwrap();
                ids.push(id);
            }
            // The cache as it was before the step.
            let conn = store.conn();
            conn.execute_batch("ALTER TABLE messages DROP COLUMN importance")
                .unwrap();
            conn.pragma_update(None, "user_version", 24).unwrap();
            ids
        };
        let store = Store::open(&path).unwrap();
        let of = |i: usize| store.get(ids[i]).unwrap().unwrap().importance;
        // The start reads nothing: the window is not held back.
        assert_eq!(of(0), Importance::Normal);
        // Two letters a batch: the first batch is not the end.
        assert!(!store.backfill_importance(2).unwrap());
        assert_eq!((of(0), of(2)), (Importance::High, Importance::Normal));
        assert!(!store.backfill_importance(2).unwrap());
        assert_eq!((of(2), of(3)), (Importance::High, Importance::Low));
        assert!(store.backfill_importance(2).unwrap());
        assert_eq!(of(1), Importance::Normal);
        // Done is recorded: a later call (a restart) reads nothing again, even a changed letter.
        store.note_importance(ids[0], Importance::Low).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert!(store.backfill_importance(2).unwrap());
        assert_eq!(store.get(ids[0]).unwrap().unwrap().importance, Importance::Low);
    }

    #[test]
    fn grouped_rows_tell_who_wrote_and_when_last() {
        let store = mailbox();
        put(
            &store,
            "INBOX",
            1,
            &from_to(with_ids("Отпуск", 100, "a@x", None), "ivan@x", "me@x"),
            true,
        );
        put(
            &store,
            "Sent",
            1,
            &from_to(with_ids("Re: Отпуск", 500, "b@x", Some("a@x")), "me@x", "ivan@x"),
            true,
        );
        put(&store, "INBOX", 2, &summary("Другое", 300), true);
        let list = |folder: Option<&str>| {
            store
                .list(&ListQuery {
                    folder: folder.map(Into::into),
                    threads: true,
                    ..Default::default()
                })
                .unwrap()
        };
        // My answer at 500 does not move the conversation above the letter of 300.
        let rows = list(None);
        assert_eq!(rows[1].subject, "Отпуск");
        assert_eq!((rows[1].date, rows[1].thread_date), (100, 100));
        let who: Vec<_> = rows[1].thread_senders.iter().map(|a| a.email.as_str()).collect();
        assert_eq!(who, ["ivan@x", "me@x"]);
        // In Sent, my letters date it.
        assert_eq!(list(Some("Sent"))[0].thread_date, 500);

        // A new letter at 600 in it does.
        put(
            &store,
            "INBOX",
            3,
            &from_to(with_ids("Re: Отпуск", 600, "c@x", Some("b@x")), "ivan@x", "me@x"),
            true,
        );
        let rows = list(None);
        assert_eq!(rows[0].subject, "Re: Отпуск");
        assert_eq!(rows[0].thread_date, 600);
    }

    #[test]
    fn old_caches_are_linked_again() {
        let store = mailbox();
        let a = put(&store, "INBOX", 1, &with_ids("Смета", 100, "a@x", None), true);
        let mut b = with_ids("RE: Смета", 200, "b@x", None);
        b.in_reply_to = Some("a@x".into());
        let b = put(&store, "INBOX", 2, &b, true);
        // As an older version stored them: each message keyed by its own headers.
        let mut conn = store.conn();
        conn.execute("UPDATE messages SET thread = message_id, topic = ''", [])
            .unwrap();
        let tx = conn.transaction().unwrap();
        rethread(&tx).unwrap();
        tx.commit().unwrap();
        drop(conn);
        assert_eq!(thread_of(&store, b), thread_of(&store, a));
    }

    #[test]
    fn search_operators() {
        let store = mailbox();
        let mut bill = with_ids("Счёт на оплату", 100, "a@x", None);
        bill.has_attachments = true;
        put(&store, "INBOX", 1, &bill, false);
        let mut other = with_ids("Отчёт", 200, "b@x", None);
        other.from = Some(Addr {
            name: Some("Мария".into()),
            email: "maria@example.org".into(),
        });
        put(&store, "INBOX", 2, &other, true);
        put(&store, "Trash", 1, &with_ids("Счёт старый", 50, "c@x", None), true);

        let subjects = |q: &str| -> Vec<String> {
            store
                .search(q, None, 0, &[])
                .unwrap()
                .into_iter()
                .map(|m| m.subject)
                .collect()
        };
        assert_eq!(subjects("from:maria"), ["Отчёт"]);
        assert_eq!(subjects("от:петров"), ["Счёт на оплату"]);
        assert_eq!(subjects("есть:вложение"), ["Счёт на оплату"]);
        assert_eq!(subjects("is:unread"), ["Счёт на оплату"]);
        assert_eq!(subjects("тема:отчёт"), ["Отчёт"]);
        // The trash is searched only when asked for.
        assert_eq!(subjects("счёт"), ["Счёт на оплату"]);
        assert_eq!(subjects("счёт in:корзина"), ["Счёт старый"]);
        assert_eq!(subjects("after:1970-01-01 before:1970-01-02").len(), 2);
    }

    /// `from:a|b` finds the letters of a person with two addresses, and only theirs (#104).
    #[test]
    fn search_from_either_of_several_addresses() {
        let store = mailbox();
        let from = |email: &str, name: &str| {
            Some(Addr {
                name: Some(name.into()),
                email: email.into(),
            })
        };
        let mut a = with_ids("Re: зал на пятницу", 100, "a@x", None);
        a.from = from("olga@example.org", "Ольга");
        put(&store, "INBOX", 1, &a, true);
        let mut b = with_ids("Личное: отпуск", 200, "b@x", None);
        b.from = from("o.smirnova@example.com", "Смирнова Ольга");
        put(&store, "INBOX", 2, &b, true);
        let mut c = with_ids("Смета на октябрь", 300, "c@x", None);
        c.from = from("ivan@example.org", "Иван");
        put(&store, "INBOX", 3, &c, true);
        let found = |q: &str| -> Vec<String> {
            let mut s: Vec<String> = store
                .search(q, None, 0, &[])
                .unwrap()
                .into_iter()
                .map(|m| m.subject)
                .collect();
            s.sort();
            s
        };
        assert_eq!(found("from:olga@example.org"), ["Re: зал на пятницу"]);
        assert_eq!(
            found("from:olga@example.org|o.smirnova@example.com"),
            ["Re: зал на пятницу", "Личное: отпуск"],
            "both addresses, not the stranger"
        );
        assert_eq!(
            found("from:olga@example.org|o.smirnova@example.com отпуск"),
            ["Личное: отпуск"]
        );
    }

    /// The "all mail" query of a person whose address has a space (`"a b"@x`): the front puts the
    /// whole value in quotes, the parser keeps it as one token and the search finds the letters,
    /// whether the cache holds the address with its quotes or without them.
    #[test]
    fn search_from_an_address_with_a_space() {
        use crate::query::{SearchQuery, alternatives};
        let q = SearchQuery::parse(r#"from:"a b@x|c@y" отпуск"#);
        assert_eq!(q.from, ["a b@x|c@y"]);
        assert_eq!(alternatives(&q.from[0]), ["a b@x", "c@y"]);
        assert_eq!(q.words, ["отпуск"]);

        let store = mailbox();
        let from = |email: &str| {
            Some(Addr {
                name: None,
                email: email.into(),
            })
        };
        let mut quoted = with_ids("Квота", 100, "a@x", None);
        quoted.from = from(r#""a b"@x"#);
        put(&store, "INBOX", 1, &quoted, true);
        let mut bare = with_ids("Без кавычек", 200, "b@x", None);
        bare.from = from("a b@x");
        put(&store, "INBOX", 2, &bare, true);
        let mut other = with_ids("Другой", 300, "c@x", None);
        other.from = from("c@y");
        put(&store, "INBOX", 3, &other, true);
        let mut stranger = with_ids("Чужой", 400, "d@x", None);
        stranger.from = from("z@x");
        put(&store, "INBOX", 4, &stranger, true);
        let mut found: Vec<String> = store
            .search(r#"from:"a b@x|c@y""#, None, 0, &[])
            .unwrap()
            .into_iter()
            .map(|m| m.subject)
            .collect();
        found.sort();
        assert_eq!(found, ["Без кавычек", "Другой", "Квота"]);
    }

    #[test]
    fn search_by_label_uses_the_mailbox_keyword() {
        use crate::acl::{Label, keyword_of};
        let store = mailbox();
        put(&store, "INBOX", 1, &with_ids("Счёт на оплату", 100, "a@x", None), false);
        put(&store, "INBOX", 2, &with_ids("Отчёт", 200, "b@x", None), true);
        let label = |name: &str| Label {
            name: name.into(),
            keyword: keyword_of(name),
            color: String::new(),
            stripping: false,
        };
        store.save_label("a", &label("Срочно")).unwrap();
        store.save_label("a", &label("Important")).unwrap();
        store.set_keywords("a", "INBOX", 1, &[keyword_of("Срочно")]).unwrap();
        store.set_keywords("a", "INBOX", 2, &[keyword_of("Important")]).unwrap();

        let subjects = |q: &str| -> Vec<String> {
            store
                .search(q, None, 0, &[])
                .unwrap()
                .into_iter()
                .map(|m| m.subject)
                .collect()
        };
        // Both spellings of the operator, by the label's name.
        assert_eq!(subjects("метка:Срочно"), ["Счёт на оплату"]);
        assert_eq!(subjects("label:Important"), ["Отчёт"]);
        // An ASCII name is matched without case.
        assert_eq!(subjects("label:important"), ["Отчёт"]);
        // A label the mailbox does not have matches nothing.
        assert!(subjects("метка:Нет такой").is_empty());
        // A name holding a quote or a backslash (an Exchange category): the keyword is kept
        // as JSON, and the search finds it as a value, not by a quoted substring of the array.
        store
            .save_label(
                "a",
                &Label {
                    name: "Странная".into(),
                    keyword: "a\"b\\c".into(),
                    color: String::new(),
                    stripping: false,
                },
            )
            .unwrap();
        store.set_keywords("a", "INBOX", 2, &["a\"b\\c".into()]).unwrap();
        assert_eq!(subjects("метка:Странная"), ["Отчёт"]);
    }

    #[test]
    fn large_mail_by_size_year_folder_and_mailbox() {
        let store = Store::open_in_memory().unwrap();
        let folders = [
            folder("INBOX", Some(FolderRole::Inbox)),
            folder("Projects", None),
            folder("Projects/2024", None),
            folder("ProjectsOld", None),
            folder("Trash", Some(FolderRole::Trash)),
        ];
        store.replace_folders("a", &folders).unwrap();
        store.replace_folders("b", &folders[..1]).unwrap();
        let mb = 1 << 20;
        let jan_2024 = crate::query::SearchQuery::parse("year:2024").after.unwrap();
        let jan_2025 = crate::query::SearchQuery::parse("year:2025").after.unwrap();
        let add = |account: &str, folder: &str, uid: u32, subject: &str, date: i64, size: u32, files: bool| {
            let mut s = summary(subject, date);
            s.has_attachments = files;
            let msg = NewMessage {
                uid,
                summary: &s,
                fallback_date: 0,
                size,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            store.insert_message(account, folder, &msg).unwrap();
        };
        add("a", "INBOX", 1, "Фото с отпуска", jan_2024 + 100, 30 * mb, true);
        // The last second of 2024 and the first of 2025: the year is exact.
        add("a", "Projects", 1, "Смета", jan_2025 - 1, 60 * mb, true);
        add("a", "Projects/2024", 1, "Чертежи", jan_2025, 120 * mb, true);
        add("a", "ProjectsOld", 1, "Архив проекта", jan_2024 + 200, 40 * mb, false);
        add("a", "INBOX", 2, "Записка", jan_2024 + 300, 25 * mb, false);
        add("a", "Trash", 1, "Старый дистрибутив", jan_2024 + 400, 500 * mb, true);
        add("b", "INBOX", 1, "Видео", jan_2024 + 500, 80 * mb, true);

        let subjects = |q: &str, account: Option<&str>| -> Vec<String> {
            store
                .search(
                    q,
                    account,
                    0,
                    &[SortKey {
                        by: SortField::Size,
                        desc: true,
                    }],
                )
                .unwrap()
                .into_iter()
                .map(|m| m.subject)
                .collect()
        };
        // Bigger than the threshold, not equal to it; the biggest first; the trash only when asked for.
        assert_eq!(
            subjects("larger:25M", None),
            ["Чертежи", "Видео", "Смета", "Архив проекта", "Фото с отпуска"]
        );
        assert_eq!(subjects("больше:50МБ меньше:100МБ", None), ["Видео", "Смета"]);
        assert_eq!(
            subjects("larger:25M year:2024", None),
            ["Видео", "Смета", "Архив проекта", "Фото с отпуска"]
        );
        // A folder alone, or with `/*` the folders inside it, not one that only starts the same.
        assert_eq!(subjects("larger:1M in:projects", None), ["Смета"]);
        assert_eq!(subjects("larger:1M в:Projects/*", None), ["Чертежи", "Смета"]);
        assert_eq!(subjects("larger:1M in:projects/2024", None), ["Чертежи"]);
        assert_eq!(
            subjects("larger:1M has:attachment year:2024", Some("a")),
            ["Смета", "Фото с отпуска"]
        );
        assert_eq!(subjects("larger:1M in:trash", None), ["Старый дистрибутив"]);

        let totals = store.search_totals("larger:25M year:2024", None).unwrap();
        assert_eq!(
            totals,
            SearchTotals {
                count: 4,
                size: u64::from(210 * mb),
            }
        );
        assert_eq!(store.search_totals("larger:25M", Some("b")).unwrap().count, 1);
        assert_eq!(store.search_totals("", None).unwrap(), SearchTotals::default());
        assert_eq!(store.search_totals("фото", None).unwrap().count, 1);
        // A mailbox named but not resolved to an id finds nothing, not every mailbox.
        assert!(subjects("ящик:work larger:25M", None).is_empty());
        assert_eq!(store.search_totals("account:b", None).unwrap(), SearchTotals::default());
        assert_eq!(subjects("account:b larger:25M", Some("b")), ["Видео"]);
    }

    #[test]
    fn snoozed_mail_is_listed_with_its_time() {
        let store = mailbox();
        put(&store, "INBOX", 1, &with_ids("Позже", 100, "s@x", None), true);
        store
            .snooze_add(&Snooze {
                account_id: "a".into(),
                message_id: "s@x".into(),
                folder: "INBOX".into(),
                return_to: "INBOX".into(),
                until: 1000,
                subject: "Позже".into(),
            })
            .unwrap();
        let rows = store
            .list(&ListQuery {
                snoozed_only: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows[0].snoozed_until, Some(1000));
        assert!(store.snoozes_due(999).unwrap().is_empty());
        assert_eq!(store.snoozes_due(1000).unwrap().len(), 1);
        assert!(store.snooze_remove("a", "s@x").unwrap().is_some());
        assert_eq!(store.snoozed_count(false).unwrap(), 0);
    }

    /// #117: a time belongs to the letter waiting in the folder it names; a copy of the same
    /// Message-ID elsewhere shows no time, is not in the view and does not join a thread count.
    #[test]
    fn a_time_is_seen_only_on_the_letter_in_the_folder_it_names() {
        let store = mailbox();
        // "x@x" waits in Snoozed; "y@x" has left it and its copy is in the inbox, in the
        // thread of "x@x".
        put(&store, "Snoozed", 1, &with_ids("Тема", 100, "x@x", None), true);
        put(&store, "INBOX", 1, &with_ids("Re: Тема", 200, "y@x", Some("x@x")), true);
        put(&store, "INBOX", 2, &with_ids("Тема", 100, "x@x", None), true);
        for mid in ["x@x", "y@x"] {
            store
                .snooze_add(&Snooze {
                    account_id: "a".into(),
                    message_id: mid.into(),
                    folder: "Snoozed".into(),
                    return_to: "INBOX".into(),
                    until: 1000,
                    subject: "Тема".into(),
                })
                .unwrap();
        }
        let list = |folder: &str, snoozed_only: bool| {
            store
                .list(&ListQuery {
                    folder: Some(folder.into()),
                    snoozed_only,
                    ..Default::default()
                })
                .unwrap()
        };
        let inbox = list("INBOX", false);
        assert!(
            inbox.iter().all(|r| r.snoozed_until.is_none()),
            "the inbox shows no time"
        );
        assert_eq!(list("Snoozed", false)[0].snoozed_until, Some(1000));
        let view = store
            .list(&ListQuery {
                snoozed_only: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(view.len(), 1, "only the letter in Snoozed is in the view");
        assert_eq!(view[0].folder, "Snoozed");
        // "y@x" has no letter in Snoozed: it is not a thread of its own there.
        assert_eq!(store.snoozed_count(true).unwrap(), 2);
    }

    #[test]
    fn a_snoozed_letter_moved_by_hand_loses_its_time() {
        let store = mailbox();
        let snooze = |message_id: &str, folder: &str| Snooze {
            account_id: "a".into(),
            message_id: message_id.into(),
            folder: folder.into(),
            return_to: "INBOX".into(),
            until: 1000,
            subject: "Позже".into(),
        };
        store.snooze_add(&snooze("s@x", "Snoozed")).unwrap();
        store.snooze_add(&snooze("t@x", "Snoozed")).unwrap();
        // Another folder or another letter: nothing to forget.
        assert!(
            store
                .snooze_drop_in_folder("a", "INBOX", &["s@x".into()])
                .unwrap()
                .is_empty()
        );
        let dropped = store.snooze_drop_in_folder("a", "Snoozed", &["s@x".into()]).unwrap();
        assert_eq!(dropped, vec![snooze("s@x", "Snoozed")]);
        assert_eq!(store.snoozed_count(false).unwrap(), 1);
        assert!(store.snoozes_due(2000).unwrap().iter().all(|s| s.message_id == "t@x"));
    }

    #[test]
    fn a_snoozed_conversation_is_one_row_and_counts_once() {
        let store = mailbox();
        put(&store, "Snoozed", 1, &with_ids("Вопрос", 100, "q@x", None), true);
        put(
            &store,
            "Snoozed",
            2,
            &with_ids("Re: Вопрос", 200, "r@x", Some("q@x")),
            true,
        );
        for id in ["q@x", "r@x"] {
            store
                .snooze_add(&Snooze {
                    account_id: "a".into(),
                    message_id: id.into(),
                    folder: "Snoozed".into(),
                    return_to: "INBOX".into(),
                    until: 1000,
                    subject: "Вопрос".into(),
                })
                .unwrap();
        }
        let list = |threads| {
            store
                .list(&ListQuery {
                    snoozed_only: true,
                    threads,
                    ..Default::default()
                })
                .unwrap()
        };
        assert_eq!(list(false).len(), 2);
        let grouped = list(true);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].subject, "Re: Вопрос");
        assert_eq!(grouped[0].snoozed_until, Some(1000));
        assert_eq!(store.snoozed_count(true).unwrap(), 1);
        assert_eq!(store.snoozed_count(false).unwrap(), 2);
    }

    /// A letter from `name` with its own size and flags, for the sorting tests.
    fn letter(store: &Store, uid: u32, name: &str, subject: &str, date: i64, size: u32, flags: Flags) -> i64 {
        let s = Summary {
            subject: subject.into(),
            from: Some(Addr {
                name: Some(name.into()),
                email: format!("{uid}@example.org"),
            }),
            date: Some(date),
            message_id: Some(format!("m{uid}@x")),
            ..Default::default()
        };
        let msg = NewMessage {
            uid,
            summary: &s,
            fallback_date: 0,
            size,
            flags,
            keywords: Vec::new(),
        };
        store.insert_message("a", "INBOX", &msg).unwrap()
    }

    fn sorted(store: &Store, sort: &[(SortField, bool)], pins: Vec<Pin>, threads: bool) -> Vec<String> {
        store
            .list(&ListQuery {
                sort: sort.iter().map(|&(by, desc)| SortKey { by, desc }).collect(),
                pins,
                threads,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|m| m.subject)
            .collect()
    }

    #[test]
    fn lists_sort_by_several_keys() {
        let store = mailbox();
        let read = Flags {
            seen: true,
            ..Default::default()
        };
        let unread = Flags::default();
        let flagged = Flags {
            seen: true,
            flagged: true,
            ..Default::default()
        };
        letter(&store, 1, "Ёлкин", "Re: Бюджет", 100, 500, read);
        letter(&store, 2, "анна", "Отчёт", 200, 9_000, unread);
        let elena = letter(&store, 3, "Елена", "Fwd: Акт", 300, 50, flagged);
        letter(&store, 4, "Анна", "Аренда", 400, 700, read);
        letter(&store, 5, "\"Борис\"", "Встреча", 500, 10, unread);

        use SortField::*;
        for threads in [false, true] {
            // Newest first, as before, when no order is set.
            assert_eq!(
                sorted(&store, &[], vec![], threads),
                ["Встреча", "Аренда", "Fwd: Акт", "Отчёт", "Re: Бюджет"]
            );
            // Case and "ё" do not split names; the newer letter first among equal ones.
            assert_eq!(
                sorted(&store, &[(Sender, false)], vec![], threads),
                ["Аренда", "Отчёт", "Встреча", "Fwd: Акт", "Re: Бюджет"]
            );
            // "Re:" and "Fwd:" do not count.
            assert_eq!(
                sorted(&store, &[(Subject, false)], vec![], threads),
                ["Fwd: Акт", "Аренда", "Re: Бюджет", "Встреча", "Отчёт"]
            );
            assert_eq!(
                sorted(&store, &[(Size, true)], vec![], threads),
                ["Отчёт", "Аренда", "Re: Бюджет", "Fwd: Акт", "Встреча"]
            );
            // Important on top: unread, then flagged, then the newest.
            assert_eq!(
                sorted(
                    &store,
                    &[(Unread, true), (Flagged, true), (Date, true)],
                    vec![],
                    threads
                ),
                ["Встреча", "Отчёт", "Fwd: Акт", "Аренда", "Re: Бюджет"]
            );
            // Two keys: unread first, A to Я inside.
            assert_eq!(
                sorted(&store, &[(Unread, true), (Sender, false)], vec![], threads),
                ["Отчёт", "Встреча", "Аренда", "Fwd: Акт", "Re: Бюджет"]
            );
        }

        // Unflagged while the list is open: it stays where it was until the list changes.
        store.update_flags("a", "INBOX", &[(3, read)]).unwrap();
        let pin = Pin {
            id: elena,
            unread: false,
            flagged: true,
        };
        for threads in [false, true] {
            let order = &[(Unread, true), (Flagged, true), (Date, true)];
            assert_eq!(sorted(&store, order, vec![pin], threads)[2], "Fwd: Акт");
            assert_eq!(sorted(&store, order, vec![], threads)[3], "Fwd: Акт");
        }
    }

    #[test]
    fn sorted_pages_follow_each_other() {
        let store = mailbox();
        // Many equal keys: the order has to stay the same from page to page.
        for uid in 1..=25 {
            letter(
                &store,
                uid,
                if uid % 2 == 0 { "Анна" } else { "Борис" },
                "Тема",
                100 + i64::from(uid % 3),
                10,
                Flags::default(),
            );
        }
        let sort = vec![SortKey {
            by: SortField::Sender,
            desc: false,
        }];
        let all = store
            .list(&ListQuery {
                sort: sort.clone(),
                limit: 100,
                ..Default::default()
            })
            .unwrap();
        let mut paged = Vec::new();
        for offset in (0..25).step_by(7) {
            paged.extend(
                store
                    .list(&ListQuery {
                        sort: sort.clone(),
                        limit: 7,
                        offset,
                        ..Default::default()
                    })
                    .unwrap(),
            );
        }
        assert_eq!(
            paged.iter().map(|m| m.id).collect::<Vec<_>>(),
            all.iter().map(|m| m.id).collect::<Vec<_>>()
        );
        assert_eq!(all.len(), 25);
    }

    #[test]
    fn search_sorts_too() {
        let store = mailbox();
        let read = Flags {
            seen: true,
            ..Default::default()
        };
        letter(&store, 1, "Борис", "Счёт за май", 100, 10, read);
        letter(&store, 2, "Анна", "Счёт за июнь", 200, 10, read);
        let by = |sort: &[SortKey]| -> Vec<String> {
            store
                .search("счёт", None, 0, sort)
                .unwrap()
                .into_iter()
                .map(|m| m.subject)
                .collect()
        };
        assert_eq!(by(&[]), ["Счёт за июнь", "Счёт за май"]);
        let sender = SortKey {
            by: SortField::Sender,
            desc: true,
        };
        assert_eq!(by(&[sender]), ["Счёт за май", "Счёт за июнь"]);
        let relevance = SortKey {
            by: SortField::Relevance,
            desc: true,
        };
        assert_eq!(by(&[relevance]).len(), 2);
        // Without words there is no rank to sort by: newest first.
        let dated = store.search("после:1970-01-01", None, 0, &[relevance]).unwrap();
        assert_eq!(dated.iter().map(|m| m.date).collect::<Vec<_>>(), [200, 100]);
    }

    #[test]
    fn old_caches_get_sort_keys() {
        let store = mailbox();
        let id = letter(&store, 1, "Ёлкин", "RE: Отчёт", 100, 10, Flags::default());
        let conn = store.conn();
        conn.execute("UPDATE messages SET sort_sender = '', sort_subject = ''", [])
            .unwrap();
        fill_sort_keys(&conn).unwrap();
        let keys: (String, String) = conn
            .query_row(
                "SELECT sort_sender, sort_subject FROM messages WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(keys, ("елкин".into(), "отчет".into()));
    }

    // Versions of the cache.

    /// A cache before numbered steps, as the first versions left it: without the
    /// columns added later, the avatars and the Exchange tables.
    const CACHE_V0: &str = "
        CREATE TABLE folders (
            account_id TEXT NOT NULL, name TEXT NOT NULL, display_name TEXT NOT NULL, delimiter TEXT,
            role TEXT, selectable INTEGER NOT NULL, hidden INTEGER NOT NULL DEFAULT 0,
            uidvalidity INTEGER NOT NULL DEFAULT 0, last_uid INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (account_id, name)
        );
        CREATE TABLE messages (
            id INTEGER PRIMARY KEY, account_id TEXT NOT NULL, folder TEXT NOT NULL, uid INTEGER NOT NULL,
            message_id TEXT, in_reply_to TEXT, refs TEXT NOT NULL, subject TEXT NOT NULL, from_addr TEXT,
            to_addrs TEXT NOT NULL, cc_addrs TEXT NOT NULL, reply_to TEXT NOT NULL, date INTEGER NOT NULL,
            size INTEGER NOT NULL, seen INTEGER NOT NULL, answered INTEGER NOT NULL, flagged INTEGER NOT NULL,
            draft INTEGER NOT NULL, has_attachments INTEGER NOT NULL,
            UNIQUE (account_id, folder, uid),
            FOREIGN KEY (account_id, folder) REFERENCES folders (account_id, name) ON DELETE CASCADE
        );
        CREATE INDEX messages_by_date ON messages (date DESC);
        CREATE INDEX messages_by_folder ON messages (account_id, folder, date DESC);
        CREATE TABLE bodies (
            message_id INTEGER PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
            raw BLOB NOT NULL
        );
        CREATE VIRTUAL TABLE search USING fts5 (
            subject, sender, recipients, body, tokenize = 'unicode61 remove_diacritics 2'
        );
        CREATE TRIGGER messages_search_delete AFTER DELETE ON messages BEGIN
            DELETE FROM search WHERE rowid = old.id;
        END;
        CREATE TABLE outbox (
            id INTEGER PRIMARY KEY, account_id TEXT NOT NULL, draft TEXT NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL, last_error TEXT,
            failed INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL
        );
        CREATE TABLE snoozed (
            account_id TEXT NOT NULL, message_id TEXT NOT NULL, folder TEXT NOT NULL,
            return_to TEXT NOT NULL, until INTEGER NOT NULL, subject TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (account_id, message_id)
        );
        CREATE TABLE followups (
            account_id TEXT NOT NULL, message_id TEXT NOT NULL, subject TEXT NOT NULL,
            recipients TEXT NOT NULL, sent INTEGER NOT NULL, due INTEGER NOT NULL,
            notified INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (account_id, message_id)
        );
        CREATE TABLE trusted_senders (email TEXT PRIMARY KEY);";

    /// Mail, outbox, snoozed and awaited answers in the columns every version has.
    const OLD_DATA: &str = r#"
        INSERT INTO folders (account_id, name, display_name, selectable) VALUES ('a', 'INBOX', 'INBOX', 1);
        INSERT INTO messages (account_id, folder, uid, message_id, in_reply_to, refs, subject, from_addr,
            to_addrs, cc_addrs, reply_to, date, size, seen, answered, flagged, draft, has_attachments)
        VALUES
            ('a', 'INBOX', 1, 'a@x', NULL, '[]', 'Смета', '{"name":"Ёлкин","email":"e@x"}', '[]', '[]', '[]', 100, 1, 1, 0, 0, 0, 0),
            ('a', 'INBOX', 2, 'b@x', 'a@x', '[]', 'RE: Смета', NULL, '[]', '[]', '[]', 200, 1, 0, 0, 1, 0, 0);
        INSERT INTO outbox (account_id, draft, next_attempt, created) VALUES ('a', '{}', 300, 300);
        INSERT INTO snoozed (account_id, message_id, folder, return_to, until) VALUES ('a', 'c@x', 'Snoozed', 'INBOX', 400);
        INSERT INTO followups (account_id, message_id, subject, recipients, sent, due) VALUES ('a', 'a@x', 'Отчёт', 'b@x', 1, 500);"#;

    /// A cache file left by an older version: its tables with the data, `version` steps done.
    fn old_cache(dir: &tempfile::TempDir, tables: impl Fn(&Connection), version: i64) -> std::path::PathBuf {
        let path = dir.path().join("mail.sqlite");
        let conn = Connection::open(&path).unwrap();
        tables(&conn);
        conn.execute_batch(OLD_DATA).unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        path
    }

    /// Tables of version 1 and 2 as their builds left them: the tables, the columns and
    /// indexes added at every start, the sort keys with version 2.
    fn tables_of(version: i64) -> impl Fn(&Connection) {
        move |conn| {
            conn.execute_batch(TABLES).unwrap();
            for (table, column, decl) in UNVERSIONED_COLUMNS {
                add_column(conn, table, column, decl).unwrap();
            }
            if version >= 2 {
                for (table, column, decl) in SORT_COLUMNS {
                    add_column(conn, table, column, decl).unwrap();
                }
            }
            conn.execute_batch(THREADS).unwrap();
        }
    }

    /// Columns of every table, indexes and triggers: what makes the cache's shape.
    /// The cache's shape as the numbered migrations leave it: every table, column, index and
    /// trigger. The preview, meeting-answer, meeting-UID and saved-calendar tables are made at
    /// open, outside the migrations, so they are not part of the shape a step is judged by.
    fn shape(conn: &Connection) -> Vec<String> {
        let mut out: Vec<String> = conn
            .prepare(
                "SELECT t.name || '.' || c.name || ' ' || c.type || ' ' || c.\"notnull\" || ' '
                        || COALESCE(c.dflt_value, 'NULL') || ' ' || c.pk
                 FROM sqlite_schema t JOIN pragma_table_info(t.name) c
                 WHERE t.type = 'table' AND t.name NOT IN ('snippets', 'meeting_answers', 'meeting_pending', 'meeting_uids', 'calendar_saved') ORDER BY t.name, c.name",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let objects: Vec<String> = conn
            .prepare("SELECT type || ' ' || name FROM sqlite_schema WHERE type IN ('index', 'trigger') AND tbl_name NOT IN ('meeting_answers', 'meeting_pending', 'meeting_uids', 'calendar_saved') ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        out.extend(objects);
        out
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn caches_of_every_version_reach_the_same_shape_with_their_data() {
        let fresh = Store::open_in_memory().unwrap();
        let fresh_shape = shape(&fresh.conn());
        assert_eq!(user_version(&fresh.conn()).unwrap(), MIGRATIONS.len() as i64);

        let v0 = |conn: &Connection| conn.execute_batch(CACHE_V0).unwrap();
        type Tables = Box<dyn Fn(&Connection)>;
        let v4 = |conn: &Connection| {
            tables_of(2)(conn);
            v4_modseq(conn).unwrap();
        };
        let v5 = move |conn: &Connection| {
            v4(conn);
            v5_lookups(conn).unwrap();
        };
        let olds: [(&str, Tables, i64); 6] = [
            ("v0", Box::new(v0), 0),
            ("v1", Box::new(tables_of(1)), 1),
            ("v2 (0.5.6)", Box::new(tables_of(2)), 2),
            // The 0.5.6 tables again, this time numbered 3.
            ("v3", Box::new(tables_of(2)), 3),
            ("v4", Box::new(v4), 4),
            ("v5 (0.5.7)", Box::new(v5), 5),
        ];
        for (name, tables, version) in olds {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(old_cache(&dir, tables, version)).unwrap();
            // What step 5 keeps beside the messages is filled from the mail already there.
            assert_eq!(store.known_addresses("ёлк", 8).unwrap()[0].email, "e@x", "{name}");
            // The folder counters are recomputed from the mail already cached.
            let counts = store.folders(Some("a")).unwrap();
            let inbox = counts.iter().find(|f| f.folder.name == "INBOX").unwrap();
            assert_eq!((inbox.total, inbox.unread), (2, 1), "{name}");
            lookups_hold(&store);
            let conn = store.conn();
            assert!(count(&conn, "SELECT COUNT(*) FROM threads") > 0, "{name}");
            assert!(count(&conn, "SELECT COUNT(*) FROM addresses") > 0, "{name}");
            assert_eq!(shape(&conn), fresh_shape, "{name}");
            assert_eq!(user_version(&conn).unwrap(), MIGRATIONS.len() as i64, "{name}");
            assert_eq!(count(&conn, "SELECT COUNT(*) FROM messages"), 2, "{name}");
            assert_eq!(count(&conn, "SELECT COUNT(*) FROM outbox"), 1, "{name}");
            assert_eq!(count(&conn, "SELECT COUNT(*) FROM snoozed"), 1, "{name}");
            assert_eq!(count(&conn, "SELECT COUNT(*) FROM followups"), 1, "{name}");
            // The awaited answer is still awaited, by the time of its reminder.
            assert_eq!(
                rows_of(
                    &conn,
                    "SELECT status, due, deadline, repeat_secs, expect, ended, reminded FROM followups"
                ),
                ["Text(\"waiting\"), Integer(500), Integer(500), Integer(0), Text(\"\"), Null, Text(\"[]\")"],
                "{name}"
            );
            assert_eq!(
                rows_of(&conn, "SELECT followup_repeat_secs, followup_expect FROM outbox"),
                ["Integer(0), Text(\"\")"],
                "{name}"
            );
            drop(conn);
            assert_eq!(store.followups_count().unwrap().active, 1, "{name}");
            // The address book of 0.7 reads the addresses the old cache kept; the
            // suggestions start empty, and no old row was lost on the way.
            assert!(!store.people("").unwrap().is_empty(), "{name}");
            assert!(store.hints().unwrap().is_empty(), "{name}");
            assert!(store.hint_counts().unwrap().is_empty(), "{name}");
            let conn = store.conn();
            // Mail of a cache numbered 3 or later was linked as it came; these rows were not.
            if version < 3 {
                assert_eq!(
                    count(&conn, "SELECT COUNT(*) FROM messages WHERE thread = ''"),
                    0,
                    "{name}"
                );
            }
            if version == 0 {
                // Linked into one conversation by the step it missed.
                assert_eq!(count(&conn, "SELECT COUNT(DISTINCT thread) FROM messages"), 1, "{name}");
            }
            if version < 2 {
                let sender: String = conn
                    .query_row("SELECT sort_sender FROM messages WHERE uid = 1", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(sender, "елкин", "{name}");
            }
        }
    }

    /// The first v12 shipped without `label_check`; intermediate builds and CI left caches
    /// numbered 12 that lack the column. A later step must add it, and a fresh cache must
    /// already have it.
    #[test]
    fn a_cache_that_ran_the_first_v12_gains_the_label_check_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            migrate(&mut conn, &MIGRATIONS[..12]).unwrap();
            conn.execute_batch("ALTER TABLE folder_props DROP COLUMN label_check")
                .unwrap();
            assert_eq!(user_version(&conn).unwrap(), 12);
            assert!(
                !conn
                    .prepare("SELECT 1 FROM pragma_table_info('folder_props') WHERE name = 'label_check'")
                    .unwrap()
                    .exists([])
                    .unwrap(),
                "the column is gone: this is the first v12"
            );
        }
        let store = Store::open(&path).unwrap();
        let conn = store.conn();
        assert_eq!(user_version(&conn).unwrap(), MIGRATIONS.len() as i64);
        assert!(
            conn.prepare("SELECT 1 FROM pragma_table_info('folder_props') WHERE name = 'label_check'")
                .unwrap()
                .exists([])
                .unwrap(),
            "the column was added back"
        );
    }

    #[test]
    fn a_letter_queued_before_message_ids_were_kept_gets_one_when_it_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            migrate(&mut conn, &MIGRATIONS[..31]).unwrap();
            conn.execute_batch(
                r#"INSERT INTO outbox (account_id, draft, next_attempt, created, attempts)
                   VALUES ('a', '{"from":{"name":null,"email":"me@corp.example"},"to":[],"cc":[],"bcc":[],
                       "subject":"s","text":"","html":null,"in_reply_to":null,"references":[],"attachments":[]}', 1, 1, 3);"#,
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let id = store.outbox().unwrap()[0].id;
        let first = store.outbox_sending(id, 10).unwrap().unwrap();
        assert!(!first.repeat);
        assert!(first.message_id.ends_with("@corp.example"), "{}", first.message_id);
        // Kept from the moment the letter is taken: the app may quit before the attempt settles.
        drop(store);
        let store = Store::open(&path).unwrap();
        store.outbox_retry_later(id, 20, "cut short", true).unwrap();
        store.outbox_requeue(id, 30).unwrap();
        let second = store.outbox_sending(id, 30).unwrap().unwrap();
        assert!(second.repeat);
        assert_eq!(second.message_id, first.message_id);
    }

    #[test]
    fn a_letter_held_before_the_reason_was_kept_may_have_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            migrate(&mut conn, &MIGRATIONS[..32]).unwrap();
            conn.execute_batch(
                "INSERT INTO outbox (account_id, draft, next_attempt, created, attempts, failed)
                 VALUES ('a', '{}', 1, 1, 1, 1), ('a', '{}', 2, 1, 1, 0);",
            )
            .unwrap();
        }
        let held = |store: &Store| -> Vec<bool> { store.outbox().unwrap().iter().map(|i| i.possibly_sent).collect() };
        let store = Store::open(&path).unwrap();
        assert_eq!(held(&store), [true, false]);
        let id = store.outbox().unwrap()[0].id;
        store.outbox_requeue(id, 1).unwrap();
        drop(store);
        assert_eq!(held(&Store::open(&path).unwrap()), [false, false]);
    }

    #[test]
    fn an_outbox_letter_queued_before_agents_could_queue_is_the_users() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            migrate(&mut conn, &MIGRATIONS[..34]).unwrap();
            conn.execute_batch(
                "INSERT INTO outbox (account_id, draft, next_attempt, created) VALUES ('a', '{}', 1, 1);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.outbox().unwrap()[0].by, None);
    }

    #[test]
    fn a_failed_step_changes_nothing_and_the_next_start_goes_on() {
        fn broken(conn: &Connection) -> Result<()> {
            conn.execute_batch("ALTER TABLE messages ADD COLUMN doomed TEXT")?;
            Err(crate::Error::Parse)
        }
        let dir = tempfile::tempdir().unwrap();
        let mut conn = Connection::open(old_cache(&dir, tables_of(2), 2)).unwrap();
        let steps: Vec<Step> = MIGRATIONS.iter().copied().chain([broken as Step]).collect();
        assert!(migrate(&mut conn, &steps).is_err());
        // The real steps went through; the broken one left neither its column nor its number.
        assert_eq!(user_version(&conn).unwrap(), MIGRATIONS.len() as i64);
        assert_eq!(shape(&conn), shape(&Store::open_in_memory().unwrap().conn()));

        // A step interrupted in the middle of the history: the same.
        let dir = tempfile::tempdir().unwrap();
        let mut conn = Connection::open(old_cache(&dir, tables_of(1), 1)).unwrap();
        let steps: [Step; 2] = [v1_tables_and_threads, broken];
        assert!(migrate(&mut conn, &steps).is_err());
        assert_eq!(user_version(&conn).unwrap(), 1);
        assert!(
            !conn
                .prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name = 'doomed'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        migrate(&mut conn, MIGRATIONS).unwrap();
        assert_eq!(user_version(&conn).unwrap(), MIGRATIONS.len() as i64);
        assert_eq!(shape(&conn), shape(&Store::open_in_memory().unwrap().conn()));
    }

    #[test]
    fn an_up_to_date_cache_runs_no_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let store = Store::open(&path).unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        let id = put(&store, "INBOX", 1, &with_ids("Смета", 100, "a@x", None), false);
        // A row the old fill at every start would have changed.
        store
            .conn()
            .execute("UPDATE messages SET thread = '', sort_sender = '' WHERE id = ?1", [id])
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let (thread, sender): (String, String) = store
            .conn()
            .query_row("SELECT thread, sort_sender FROM messages WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((thread.as_str(), sender.as_str()), ("", ""));
    }

    #[test]
    fn a_cache_of_a_newer_version_is_refused_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE future (x TEXT); INSERT INTO future VALUES ('outbox');")
                .unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        let err = Store::open(&path).err().expect("refused");
        assert!(
            matches!(err, crate::Error::CacheTooNew { found: 99, known } if known == MIGRATIONS.len() as i64),
            "{err:?}"
        );
        assert_eq!(err.kind(), crate::error::ErrorKind::CacheTooNew);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no journal next to it"
        );
    }

    // Clearing.

    /// Makes the statement on `table` fail as a full disk would.
    fn fail_on(store: &Store, op: &str, table: &str) {
        store
            .conn()
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER fail_{table} BEFORE {op} ON {table} BEGIN SELECT RAISE(ABORT, 'disk full'); END;"
            ))
            .unwrap();
    }

    /// `folders.flags_state` of the folder: 0 clean, 1 unconfirmed, 2 refused, 3 reconciling.
    fn flags_state(store: &Store, account_id: &str, folder: &str) -> i64 {
        store
            .conn()
            .query_row(
                "SELECT flags_state FROM folders WHERE account_id = ?1 AND name = ?2",
                params![account_id, folder],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn heal(store: &Store, table: &str) {
        store
            .conn()
            .execute_batch(&format!("DROP TRIGGER fail_{table}"))
            .unwrap();
    }

    /// Every row of the tables an account has data in, for comparing before and after.
    fn dump(store: &Store) -> Vec<String> {
        let conn = store.conn();
        let mut out = Vec::new();
        for table in [
            "folders",
            "messages",
            "bodies",
            "outbox",
            "snoozed",
            "followups",
            "trusted_senders",
            "avatars",
            "ews_folders",
            "ews_items",
            "labels",
            "folder_props",
            "namespaces",
            "local_seen",
            "local_labels",
            "missed_letters",
            "calendar_saved",
        ] {
            let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let n = stmt.column_count();
            let rows = stmt
                .query_map([], |r| {
                    (0..n)
                        .map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}")))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap();
            for row in rows {
                out.push(format!("{table}: {}", row.unwrap().join(", ")));
            }
        }
        out.push(format!("search: {}", count(&conn, "SELECT COUNT(*) FROM search")));
        out
    }

    /// Accounts "a" (Exchange-like, with item ids and photos) and "ab" with mail of their own.
    fn two_accounts() -> Store {
        let store = mailbox();
        store
            .replace_folders("ab", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        for (account, uid) in [("a", 1), ("ab", 1)] {
            let s = with_ids("Смета", 100, &format!("{account}@x"), None);
            let msg = NewMessage {
                uid,
                summary: &s,
                fallback_date: 0,
                size: 1,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            let id = store.insert_message(account, "INBOX", &msg).unwrap();
            store.save_body(id, b"raw", "текст").unwrap();
            store
                .ews_set_folders(account, &[("INBOX".into(), format!("{account}-inbox"))])
                .unwrap();
            store
                .ews_item_add(account, "INBOX", uid, &format!("{account}-item"), 100)
                .unwrap();
            store.ews_set_window(account, "INBOX", 0).unwrap();
            store.set_folder_state(account, "INBOX", 1, uid).unwrap();
            store
                .set_avatar(&format!("photo:{account}:boss@x"), Some("data:"), 1)
                .unwrap();
            store.archived_mark(account, &["q@x".to_owned()], 1).unwrap();
            store
                .meeting_answer_sent(account, "<m@x>", crate::calendar::Answer::Accepted, 1)
                .unwrap();
            store
                .queue_meeting_answer(account, "<n@x>", crate::calendar::Answer::Declined, 1)
                .unwrap();
            store.save_calendar_window(account, 0, 86_400, 1, "{}").unwrap();
            store
                .outbox_add(account, &Draft::default(), 1, 1, 0, &FollowupPlan::default(), None)
                .unwrap();
            let sent = store
                .outbox_add(account, &Draft::default(), 1, 1, 0, &FollowupPlan::default(), None)
                .unwrap();
            store
                .outbox_sent_with_copy(
                    sent,
                    &NewSentCopy {
                        account_id: account,
                        folder: Some("Sent"),
                        raw: b"raw",
                        flags: "(\\Seen)",
                        message_id: None,
                        subject: "",
                        pending: None,
                    },
                )
                .unwrap();
            store
                .mark_done(account, "q@x", crate::domain::Act::Reply, 1, None)
                .unwrap();
            store
                .save_label(
                    account,
                    &crate::acl::Label {
                        name: "Смета".into(),
                        keyword: crate::acl::keyword_of("Смета"),
                        color: "#000000".into(),
                        stripping: false,
                    },
                )
                .unwrap();
            store
                .save_folder_props(
                    account,
                    &crate::acl::FolderProps {
                        folder: "INBOX".into(),
                        display_name: "INBOX".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            store
                .save_namespaces(account, &crate::acl::Namespace::default(), 1)
                .unwrap();
            store.set_local_seen(account, "INBOX", &[uid], 1).unwrap();
            store.miss_letter(account, "INBOX", uid + 1, 1).unwrap();
            store
                .remember_labels(account, "INBOX", &[uid], &[crate::acl::keyword_of("Смета")], &[])
                .unwrap();
            store
                .save_server_caps(
                    account,
                    &ServerCaps {
                        capabilities: vec!["IMAP4rev1".into()],
                        detected: 1,
                        ..ServerCaps::default()
                    },
                )
                .unwrap();
            store
                .save_quota(account, Some(&crate::quota::Quota::default()), 1)
                .unwrap();
            store
                .save_folder_sizes(
                    account,
                    &FolderSizes {
                        counted: 1,
                        method: crate::quota::SizeMethod::Fetch,
                        folders: vec![crate::quota::FolderSize {
                            folder: "INBOX".into(),
                            ..Default::default()
                        }],
                    },
                )
                .unwrap();
            store
                .snooze_add(&Snooze {
                    account_id: account.into(),
                    message_id: format!("{account}@x"),
                    folder: "Snoozed".into(),
                    return_to: "INBOX".into(),
                    until: 10,
                    subject: String::new(),
                })
                .unwrap();
            store
                .followup_add(&Followup {
                    account_id: account.into(),
                    message_id: format!("{account}@x"),
                    subject: String::new(),
                    recipients: String::new(),
                    sent: 1,
                    due: 2,
                    ..Default::default()
                })
                .unwrap();
        }
        store.set_avatar("bimi:example.org", None, 1).unwrap();
        store.trust_sender("friend@example.org").unwrap();
        store
    }

    #[test]
    fn clearing_is_all_or_nothing() {
        let store = two_accounts();
        let before = dump(&store);

        fail_on(&store, "UPDATE", "folders");
        assert!(store.clear_folder("a", "INBOX").is_err());
        assert_eq!(dump(&store), before);

        fail_on(&store, "UPDATE", "ews_folders");
        heal(&store, "folders");
        assert!(store.ews_clear_folder("a", "INBOX").is_err());
        assert_eq!(dump(&store), before);
        // A folder created again on the server: the new id is kept only with the cleared cache.
        assert!(
            store
                .ews_set_folders("a", &[("INBOX".into(), "a-inbox-2".into())])
                .is_err()
        );
        assert_eq!(dump(&store), before);
        heal(&store, "ews_folders");

        fail_on(&store, "DELETE", "avatars");
        assert!(store.forget_account("a").is_err());
        assert_eq!(dump(&store), before);
        heal(&store, "avatars");

        store.clear_folder("a", "INBOX").unwrap();
        assert!(store.known_uids("a", "INBOX").unwrap().is_empty());
        assert_eq!(store.known_uids("ab", "INBOX").unwrap().len(), 1);
    }

    #[test]
    fn a_forgotten_account_leaves_nothing_behind() {
        let store = two_accounts();
        store.change_flags("a", "INBOX", &[1], FlagChange::Seen(true)).unwrap();
        store.forget_account("a").unwrap();
        let conn = store.conn();
        let tables: Vec<String> = conn
            .prepare(
                "SELECT t.name FROM sqlite_schema t JOIN pragma_table_info(t.name) c
                 WHERE t.type = 'table' AND c.name = 'account_id'",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(tables.len() >= 7, "{tables:?}");
        for table in &tables {
            let sql = format!("SELECT COUNT(*) FROM {table} WHERE account_id = ?1");
            let left = |account: &str| -> i64 { conn.query_row(&sql, [account], |r| r.get(0)).unwrap() };
            assert_eq!(left("a"), 0, "{table}");
            assert!(left("ab") > 0, "{table}");
        }
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM bodies"), 1);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM search"), 1);
        let avatars: Vec<String> = conn
            .prepare("SELECT key FROM avatars ORDER BY key")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(avatars, ["bimi:example.org", "photo:ab:boss@x"]);
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM trusted_senders"), 1);
        drop(conn);
        assert!(store.pending().is_empty());
    }

    #[test]
    fn an_exchange_folder_cleared_gets_a_new_uidvalidity() {
        let store = two_accounts();
        let (validity, _) = store.folder_state("a", "INBOX").unwrap();
        store.ews_clear_folder("a", "INBOX").unwrap();
        let (cleared, last_uid) = store.folder_state("a", "INBOX").unwrap();
        assert_ne!(cleared, validity);
        assert_eq!(last_uid, 0);
        assert!(store.ews_item_ids("a", "INBOX", &[1]).unwrap().is_empty());

        // Deleted and created again on the server: cleared with the new id.
        assert_eq!(
            store
                .ews_set_folders("ab", &[("INBOX".into(), "ab-inbox-2".into())])
                .unwrap(),
            ["INBOX"]
        );
        assert_ne!(store.folder_state("ab", "INBOX").unwrap().0, 1);
        assert!(store.known_uids("ab", "INBOX").unwrap().is_empty());
        assert_eq!(store.ews_window("ab", "INBOX").unwrap(), -1);
    }

    // Flags held against syncs.

    #[test]
    fn a_flag_of_a_cleared_folder_does_not_pass_to_a_new_message() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Старое", 100), false);
        store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
        // UIDVALIDITY changed before the server answered: another letter comes as UID 7.
        store.clear_folder("a", "INBOX").unwrap();
        let id = put(&store, "INBOX", 7, &summary("Новое", 200), false);
        store.update_flags("a", "INBOX", &[(7, Flags::default())]).unwrap();
        assert!(!store.get(id).unwrap().unwrap().flags.seen);
        // The answer to the old change comes later and touches nothing.
        store.settle_flags("a", "INBOX", &[7]);
        assert!(store.pending().is_empty());
    }

    #[test]
    fn a_flag_the_cache_could_not_take_is_not_held() {
        let store = mailbox();
        let id = put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        fail_on(&store, "UPDATE", "messages");
        assert!(store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).is_err());
        heal(&store, "messages");
        assert!(store.pending().is_empty());
        // The server's flags show again: still unread there.
        store.update_flags("a", "INBOX", &[(7, Flags::default())]).unwrap();
        assert!(!store.get(id).unwrap().unwrap().flags.seen);
        store
            .update_flags(
                "a",
                "INBOX",
                &[(
                    7,
                    Flags {
                        seen: true,
                        ..Default::default()
                    },
                )],
            )
            .unwrap();
        assert!(store.get(id).unwrap().unwrap().flags.seen);
    }

    #[test]
    fn actions_read_the_uidvalidity_with_the_message() {
        let store = mailbox();
        let id = put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        store.set_folder_state("a", "INBOX", 42, 7).unwrap();
        let (row, validity) = store.get_at(id).unwrap().unwrap();
        assert_eq!((row.uid, validity), (7, 42));
        assert!(store.get_at(id + 1).unwrap().is_none());
    }

    // Mod-sequences (CONDSTORE).

    #[test]
    fn a_cache_of_version_3_syncs_its_folders_in_full_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_cache(&dir, tables_of(2), 3);
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE folders SET uidvalidity = 9, last_uid = 2", [])
            .unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(shape(&store.conn()), shape(&Store::open_in_memory().unwrap().conn()));
        assert_eq!(store.folder_state("a", "INBOX").unwrap(), (9, 2));
        assert_eq!(store.uid_range("a", "INBOX").unwrap(), Some((1, 2)));
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), ModSeqMark::default());
    }

    #[test]
    fn a_mod_sequence_survives_a_restart_and_is_forgotten_with_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let store = Store::open(&path).unwrap();
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        assert_eq!(store.uid_range("a", "INBOX").unwrap(), None);
        let mark = ModSeqMark {
            modseq: 90_060_115_205_545_359,
            exists: 30,
            uid_next: 31,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store.set_folder_state("a", "INBOX", 5, 30).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
        // The folder list comes again: the mark stays.
        store
            .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
            .unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);

        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark, "kept across a restart");
        assert_eq!(store.folder_state("a", "INBOX").unwrap(), (5, 30));

        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store.clear_folder("a", "INBOX").unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap().modseq, 0, "a new UIDVALIDITY");
    }

    #[test]
    fn a_flag_write_the_server_did_not_confirm_asks_for_a_full_pass_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        {
            let store = Store::open(&path).unwrap();
            store
                .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
                .unwrap();
            put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
            store.set_modseq_mark("a", "INBOX", mark).unwrap();
            store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
            assert_eq!(
                store.modseq_mark("a", "INBOX").unwrap(),
                mark,
                "the mark holds while it waits"
            );
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "the pass after the restart reads every flag"
        );
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().exists,
            3,
            "the rest of the mark stays"
        );

        // A clean folder keeps its mark across the same restart.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
    }

    #[test]
    fn a_confirmed_flag_keeps_the_mark_and_a_refused_one_asks_for_a_full_pass() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();

        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
            .unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.confirm_flags("a", "INBOX").unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark, "the server took it");

        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(false))
            .unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.fail_flags("a", "INBOX").unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "the server refused it"
        );

        // The pass that read every flag ends with nothing waiting: the folder is clean.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
    }

    #[test]
    fn a_refused_flag_keeps_its_full_pass_when_another_is_confirmed() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        put(&store, "INBOX", 8, &summary("Смета", 200), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();

        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
            .unwrap();
        store
            .change_flags("a", "INBOX", &[8], FlagChange::Flagged(true))
            .unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.fail_flags("a", "INBOX").unwrap();
        store.settle_flags("a", "INBOX", &[8]);
        store.confirm_flags("a", "INBOX").unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "a confirm does not clear what a refusal asked for"
        );
        // Nor does a pass that ends while another change waits.
        store.change_flags("a", "INBOX", &[8], FlagChange::Seen(true)).unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store.settle_flags("a", "INBOX", &[8]);
        store.confirm_flags("a", "INBOX").unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap().modseq, 0, "still due");
        // The full pass that begins and ends with nothing waiting clears it.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap(),
            mark,
            "the full pass clears it"
        );
    }

    #[test]
    fn a_write_during_the_full_pass_is_not_cleared_by_its_end() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        // A folder the server refused: the pass that begins is its reconciliation.
        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
            .unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.fail_flags("a", "INBOX").unwrap();
        store.begin_flags_reconcile("a", "INBOX").unwrap();

        // A click lands while that pass runs, and the cache cannot take its refusal.
        store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        fail_on(&store, "UPDATE", "folders");
        assert!(store.fail_flags("a", "INBOX").is_err());
        heal(&store, "folders");
        assert_eq!(
            flags_state(&store, "a", "INBOX"),
            3,
            "the cache still says the pass is running"
        );
        assert!(store.is_refused("a", "INBOX"), "the refusal it could not write down");
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(
            flags_state(&store, "a", "INBOX"),
            3,
            "a pass that read the flags before the click did not read the click"
        );
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "the folder is due though the state it kept is the one a pass ends"
        );

        // The next pass writes nothing into it: that one ends the folder clean.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
    }

    #[test]
    fn a_flag_the_cache_could_not_take_leaves_no_full_pass_behind() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        fail_on(&store, "UPDATE", "messages");
        assert!(store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).is_err());
        heal(&store, "messages");
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap(),
            mark,
            "neither the flags nor the mark of the write it could not take"
        );
        assert!(store.pending().is_empty());
    }

    #[test]
    fn a_refusal_that_comes_while_a_pass_runs_survives_its_end() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
            .unwrap();
        // The incremental pass reads the mark a waiting write keeps.
        let saved = store.modseq_mark("a", "INBOX").unwrap();
        assert_eq!(saved, mark);

        // The server answers NO while that pass is in flight, and the pass ends after it.
        store.settle_flags("a", "INBOX", &[7]);
        store.fail_flags("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", saved).unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "a pass that ended never read the refused flags, so the folder is still due"
        );

        // The full pass that follows is what clears it.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", saved).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), saved);
    }

    #[test]
    fn a_full_pass_that_broke_off_is_read_again() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
            .unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.fail_flags("a", "INBOX").unwrap();
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        // Broken off before its end: the folder still asks for the whole pass.
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap().modseq, 0);

        // A refusal that comes while the pass runs is not cleared by its end.
        store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        store.fail_flags("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "the pass did not read the flags the second refusal is about"
        );
    }

    #[test]
    fn a_refusal_the_cache_could_not_take_still_asks_for_a_full_pass() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        {
            let store = Store::open(&path).unwrap();
            store
                .replace_folders("a", &[folder("INBOX", Some(FolderRole::Inbox))])
                .unwrap();
            put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
            store.set_modseq_mark("a", "INBOX", mark).unwrap();
            store
                .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
                .unwrap();
            store.settle_flags("a", "INBOX", &[7]);

            // The cache cannot take the refusal at all: the marker stays what the write left.
            fail_on(&store, "UPDATE", "folders");
            assert!(store.fail_flags("a", "INBOX").is_err());
            heal(&store, "folders");
            assert_eq!(flags_state(&store, "a", "INBOX"), 1, "the state the write left");
            assert!(store.is_refused("a", "INBOX"), "the refusal kept by this process");

            // A change the server took afterwards confirms nothing: the folder is not clean.
            store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
            store.settle_flags("a", "INBOX", &[7]);
            store.confirm_flags("a", "INBOX").unwrap();
            assert_eq!(
                flags_state(&store, "a", "INBOX"),
                1,
                "a confirm does not erase the refusal this process keeps"
            );
            assert_eq!(
                store.modseq_mark("a", "INBOX").unwrap().modseq,
                0,
                "nothing is confirmed while the refusal is here"
            );
        }

        // The marker dies with the process: the state it left must keep the folder due.
        let store = Store::open(&path).unwrap();
        assert!(!store.is_refused("a", "INBOX"), "memory is empty after the restart");
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "the reopened cache reads every flag rather than trusting the old mark"
        );

        // The full pass that follows is what makes the folder clean.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
    }

    #[test]
    fn a_refusal_recorded_before_the_change_stops_waiting_is_not_confirmed_away() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store
            .change_flags("a", "INBOX", &[7], FlagChange::Flagged(true))
            .unwrap();

        // The order `flag_group` keeps on a failure: the refusal is recorded while the change
        // still waits, so a confirm from another command in between finds the folder refused.
        store.fail_flags("a", "INBOX").unwrap();
        store.confirm_flags("a", "INBOX").unwrap();
        assert_eq!(flags_state(&store, "a", "INBOX"), 2, "a confirm between the two");
        store.settle_flags("a", "INBOX", &[7]);
        store.confirm_flags("a", "INBOX").unwrap();
        assert_eq!(
            flags_state(&store, "a", "INBOX"),
            2,
            "and after the change stopped waiting"
        );
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap().modseq, 0);
    }

    #[test]
    fn a_cache_of_the_step_before_the_flag_state_reads_every_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.sqlite");
        let mark = ModSeqMark {
            modseq: 41,
            exists: 3,
            uid_next: 4,
        };
        {
            let mut conn = Connection::open(&path).unwrap();
            migrate(&mut conn, &MIGRATIONS[..29]).unwrap();
            conn.execute_batch(
                "INSERT INTO folders (account_id, name, display_name, selectable, uidvalidity, last_uid)
                     VALUES ('a', 'INBOX', 'INBOX', 1, 7, 7);
                 UPDATE folders SET highest_modseq = 41, modseq_exists = 3, modseq_uidnext = 4;",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().modseq,
            0,
            "a folder that was there before the marker may hold a flag the server never took"
        );
        assert_eq!(
            store.modseq_mark("a", "INBOX").unwrap().exists,
            3,
            "the rest of the mark stays"
        );

        // One pass over every flag, and the folder keeps its mark again.
        store.begin_flags_reconcile("a", "INBOX").unwrap();
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);

        // A folder made after the upgrade is clean from the start.
        store
            .replace_folders("a", &[folder("INBOX", None), folder("Sent", Some(FolderRole::Sent))])
            .unwrap();
        store.set_modseq_mark("a", "Sent", mark).unwrap();
        assert_eq!(store.modseq_mark("a", "Sent").unwrap(), mark);
    }

    #[test]
    fn clearing_a_folder_forgets_the_pass_its_flag_asked_for() {
        let store = mailbox();
        put(&store, "INBOX", 7, &summary("Отчёт", 100), false);
        let mark = ModSeqMark {
            modseq: 90,
            exists: 3,
            uid_next: 4,
        };
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        store.change_flags("a", "INBOX", &[7], FlagChange::Seen(true)).unwrap();
        store.settle_flags("a", "INBOX", &[7]);
        // A refusal this process kept because the cache could not take it goes too.
        fail_on(&store, "UPDATE", "folders");
        assert!(store.fail_flags("a", "INBOX").is_err());
        heal(&store, "folders");
        assert!(store.is_refused("a", "INBOX"));
        store.clear_folder("a", "INBOX").unwrap();
        // The messages the flag was set on are gone with it: the next pass is full anyway,
        // and a pass that ends clean leaves the folder clean.
        assert_eq!(flags_state(&store, "a", "INBOX"), 0);
        assert!(
            !store.is_refused("a", "INBOX"),
            "the folder is forgotten with its messages"
        );
        store.set_modseq_mark("a", "INBOX", mark).unwrap();
        assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
    }

    // A large mailbox (#31): what each question costs, and that the answers stay.

    thread_local! {
        static RAN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// The statements `f` ran on the cache, the bodies of triggers aside.
    fn statements<T>(store: &Store, f: impl FnOnce() -> T) -> (T, Vec<String>) {
        use rusqlite::trace::{TraceEvent, TraceEventCodes};
        store.conn().trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(|e| {
                if let TraceEvent::Stmt(_, sql) = e
                    && !sql.starts_with("--")
                {
                    RAN.with(|r| r.borrow_mut().push(sql.to_owned()));
                }
            }),
        );
        RAN.with(|r| r.borrow_mut().clear());
        let out = f();
        store.conn().trace_v2(TraceEventCodes::empty(), None);
        (out, RAN.with(|r| r.take()))
    }

    /// How SQLite goes through the statements `f` ran: the lines of their query plans.
    fn plans<T>(store: &Store, f: impl FnOnce() -> T) -> Vec<String> {
        let (_, ran) = statements(store, f);
        let conn = store.conn();
        let mut out = Vec::new();
        for sql in ran {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let mut rows = stmt.raw_query();
            while let Some(r) = rows.next().unwrap() {
                out.push(r.get::<_, String>(3).unwrap());
            }
        }
        out
    }

    /// A plan line that reads every message, or every message of a folder by its index.
    fn reads_every_message(line: &str) -> bool {
        ["SCAN m", "SCAN x", "SCAN messages"]
            .iter()
            .any(|scan| line == *scan || line.starts_with(&format!("{scan} ")))
    }

    fn rows_of(conn: &Connection, sql: &str) -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        let n = stmt.column_count();
        stmt.query_map([], |r| {
            (0..n)
                .map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}")))
                .collect::<rusqlite::Result<Vec<_>>>()
                .map(|v| v.join(", "))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    /// The tables of step 4 say what counting the messages again would say.
    fn lookups_hold(store: &Store) {
        let conn = store.conn();
        assert_eq!(
            rows_of(
                &conn,
                "SELECT account_id, thread, incoming, latest FROM threads ORDER BY 1, 2"
            ),
            rows_of(
                &conn,
                "SELECT x.account_id, x.thread,
                    MAX(CASE WHEN COALESCE(f.role, '') NOT IN ('trash', 'junk', 'drafts', 'sent') THEN x.date END),
                    MAX(CASE WHEN COALESCE(f.role, '') NOT IN ('trash', 'junk', 'drafts') THEN x.date END)
                 FROM messages x JOIN folders f ON f.account_id = x.account_id AND f.name = x.folder
                 GROUP BY 1, 2 ORDER BY 1, 2"
            ),
            "threads"
        );
        assert_eq!(
            rows_of(&conn, "SELECT email, name, uses FROM addresses ORDER BY 1, 2"),
            rows_of(
                &conn,
                "SELECT email, name, COUNT(*) FROM (
                    SELECT json_extract(from_addr, '$.email') AS email,
                        COALESCE(json_extract(from_addr, '$.name'), '') AS name
                    FROM messages WHERE from_addr IS NOT NULL
                    UNION ALL
                    SELECT json_extract(j.value, '$.email'), COALESCE(json_extract(j.value, '$.name'), '')
                    FROM messages m, json_each(m.to_addrs) j
                 ) GROUP BY 1, 2 ORDER BY 1, 2"
            ),
            "addresses"
        );
        assert_eq!(
            rows_of(&conn, "SELECT parent, message FROM message_refs ORDER BY 1, 2"),
            rows_of(
                &conn,
                "SELECT DISTINCT j.value, m.id FROM messages m, json_each(m.refs) j WHERE j.value != '' ORDER BY 1, 2"
            ),
            "message_refs"
        );
    }

    /// `Store::list` of conversations as it was before #31, for comparing: the newest
    /// letters counted for each conversation of the folder, a query per row for the letters.
    fn old_list(store: &Store, q: &ListQuery) -> Vec<MessageRow> {
        let (cond, mut args) = list_filter(q);
        args.push(i64::from(if q.limit == 0 { 100 } else { q.limit }).into());
        args.push(i64::from(q.offset).into());
        let from = "messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder";
        let unread = pinned(&q.pins, |p| p.unread, "(m.seen = 0)");
        let flagged = pinned(&q.pins, |p| p.flagged, "m.flagged");
        let order = order_by(
            &q.sort,
            |by| {
                Some(match by {
                    SortField::Date => "last".into(),
                    SortField::Unread => "(g.s_unread > 0)".into(),
                    SortField::Flagged => "(g.s_flagged > 0)".into(),
                    SortField::Size => "g.s_size".into(),
                    SortField::Attachments => "(g.s_files > 0)".into(),
                    SortField::Relevance => return None,
                    other => message_sort_column(other)?.into(),
                })
            },
            "last",
            "m.id",
        );
        let sql = format!(
            "WITH g AS (
                SELECT m.id AS id, MAX(m.date) AS newest, SUM(m.seen = 0) AS unread, SUM(m.flagged) AS flagged,
                    SUM({unread}) AS s_unread, SUM({flagged}) AS s_flagged, SUM(m.size) AS s_size,
                    SUM(m.has_attachments) AS s_files
                FROM {from} WHERE {cond} GROUP BY m.account_id, m.thread
             )
             SELECT {COLUMNS}, g.unread, g.flagged,
                CASE WHEN COALESCE(mf.role, '') = 'sent' THEN m.date ELSE COALESCE(
                    (SELECT MAX(x.date) FROM messages x
                        JOIN folders xf ON xf.account_id = x.account_id AND xf.name = x.folder
                        WHERE x.account_id = m.account_id AND x.thread = m.thread
                          AND COALESCE(xf.role, '') NOT IN ('trash', 'junk', 'drafts', 'sent')),
                    (SELECT MAX(x.date) FROM messages x
                        JOIN folders xf ON xf.account_id = x.account_id AND xf.name = x.folder
                        WHERE x.account_id = m.account_id AND x.thread = m.thread
                          AND COALESCE(xf.role, '') NOT IN ('trash', 'junk', 'drafts')),
                    m.date) END AS last, g.s_size
             FROM g JOIN messages m ON m.id = g.id
                LEFT JOIN folders mf ON mf.account_id = m.account_id AND mf.name = m.folder
             ORDER BY {order} LIMIT ? OFFSET ?"
        );
        let conn = store.conn();
        let mut stmt = conn.prepare(&sql).unwrap();
        let mut rows: Vec<MessageRow> = stmt
            .query_map(params_from_iter(args), |r| {
                let mut row = message_row(r)?;
                row.flags.seen = r.get::<_, i64>(COLUMN_COUNT)? == 0;
                row.flags.flagged = r.get::<_, i64>(COLUMN_COUNT + 1)? > 0;
                row.thread_date = r.get(COLUMN_COUNT + 2)?;
                row.thread_size = unsigned(r.get(COLUMN_COUNT + 3)?);
                Ok(row)
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        // Id, Message-ID, sender, a draft, the verdict.
        type Found = (i64, Option<String>, Option<String>, bool, bool);
        let mut letters = conn
            .prepare(
                "SELECT m.id, m.message_id, m.from_addr, COALESCE(f.role, '') = 'drafts', m.dmarc
                 FROM messages m JOIN folders f ON f.account_id = m.account_id AND f.name = m.folder
                 WHERE m.account_id = ?1 AND m.thread = ?2 AND COALESCE(f.role, '') NOT IN ('trash', 'junk')
                 ORDER BY m.date, m.id",
            )
            .unwrap();
        for row in &mut rows {
            let mut seen = HashSet::new();
            let (mut count, mut draft) = (0, false);
            let mut senders: Vec<Addr> = Vec::new();
            let mut voices: Vec<Voice> = Vec::new();
            let found: Vec<Found> = letters
                .query_map(params![row.account_id, row.thread], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            for (id, mid, from, is_draft, dmarc) in found {
                if is_draft {
                    draft = true;
                    continue;
                }
                if !seen.insert(mid.unwrap_or_else(|| format!("#{id}"))) {
                    continue;
                }
                count += 1;
                if let Some(a) = json_opt::<Addr>("messages", "from_addr", id, from.as_deref()) {
                    if !senders.iter().any(|s| s.email.eq_ignore_ascii_case(&a.email)) {
                        senders.push(a.clone());
                    }
                    voices.retain(|v| !v.from.email.eq_ignore_ascii_case(&a.email));
                    voices.push(Voice { from: a, dmarc, id });
                }
            }
            row.thread_count = count.max(1);
            row.thread_senders = senders;
            row.thread_voices = voices;
            row.thread_draft = draft;
        }
        rows
    }

    const BUSY_FOLDERS: [(&str, Option<FolderRole>); 8] = [
        ("INBOX", Some(FolderRole::Inbox)),
        ("Sent", Some(FolderRole::Sent)),
        ("Drafts", Some(FolderRole::Drafts)),
        ("Trash", Some(FolderRole::Trash)),
        ("Archive", Some(FolderRole::Archive)),
        ("Junk", Some(FolderRole::Junk)),
        ("Snoozed", None),
        ("Lists", None),
    ];

    /// Conversations of one to six letters spread over every kind of folder, of two
    /// accounts, with letters to oneself, drafts, snoozes and awaited answers. Dates
    /// differ: which letter is the newest is never a draw.
    fn busy_mailbox(conversations: usize) -> Store {
        let store = Store::open_in_memory().unwrap();
        let folders: Vec<Folder> = BUSY_FOLDERS.iter().map(|&(n, r)| folder(n, r)).collect();
        store.replace_folders("a", &folders).unwrap();
        store.replace_folders("b", &folders[..2]).unwrap();
        let mut k = 0usize;
        let mut uid = HashMap::<(&str, &str), u32>::new();
        let mut add = |account: &'static str, folder: &'static str, s: &Summary, k: usize| {
            let next = uid.entry((account, folder)).or_insert(0);
            *next += 1;
            let msg = NewMessage {
                uid: *next,
                summary: s,
                fallback_date: 0,
                size: (k * 13 % 1000) as u32,
                flags: Flags {
                    seen: !k.is_multiple_of(3),
                    flagged: k.is_multiple_of(5),
                    ..Default::default()
                },
                keywords: Vec::new(),
            };
            store.insert_message(account, folder, &msg).unwrap()
        };
        let person = |p: usize| Addr {
            name: Some(["Анна", "Борис", "Ёлкин", "Dana"][p % 4].into()),
            email: format!("p{p}@example.org"),
        };
        for c in 0..conversations {
            let account = if c % 7 == 6 { "b" } else { "a" };
            let mut ids: Vec<String> = Vec::new();
            for j in 0..1 + c % 6 {
                k += 1;
                let folder = match (c + j) % 9 {
                    0 | 2 | 7 => "INBOX",
                    1 | 8 => "Sent",
                    3 => "Archive",
                    4 => "Trash",
                    5 => "Drafts",
                    _ if j.is_multiple_of(2) => "Junk",
                    _ => "Lists",
                };
                let folder = if account == "b" && folder != "Sent" {
                    "INBOX"
                } else {
                    folder
                };
                let id = format!("c{c}.{j}@x");
                let s = Summary {
                    message_id: Some(id.clone()),
                    in_reply_to: ids.last().cloned(),
                    references: ids.clone(),
                    subject: format!("{}Тема {c}", if j > 0 { "Re: " } else { "" }),
                    from: Some(person(c + j)),
                    to: vec![person(c + j + 1), person(c + 2)],
                    date: Some(1_000 + (k * 7919 % 1000) as i64 * 10),
                    has_attachments: k.is_multiple_of(4),
                    bulk: c % 6 == 5,
                    ..Default::default()
                };
                add(account, folder, &s, k);
                // A letter to myself: the same one in Inbox and in Sent.
                if folder == "Sent" && c.is_multiple_of(4) {
                    add(account, "INBOX", &s, k);
                }
                ids.push(id);
            }
            if c.is_multiple_of(5) {
                store
                    .snooze_add(&Snooze {
                        account_id: account.into(),
                        message_id: format!("c{c}.0@x"),
                        folder: "Snoozed".into(),
                        return_to: "INBOX".into(),
                        until: 5_000,
                        subject: String::new(),
                    })
                    .unwrap();
            }
            if c % 3 == 1 {
                store
                    .followup_add(&Followup {
                        account_id: account.into(),
                        message_id: format!("c{c}.1@x"),
                        subject: String::new(),
                        recipients: String::new(),
                        sent: 0,
                        due: 9_000,
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        store
    }

    #[test]
    fn conversation_lists_are_what_they_were() {
        let store = busy_mailbox(40);
        let ids: Vec<i64> = store
            .list(&ListQuery::default())
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        let base = ListQuery {
            threads: true,
            ..Default::default()
        };
        let mut queries = vec![base.clone()];
        for (name, role) in BUSY_FOLDERS {
            queries.push(ListQuery {
                folder: Some(name.into()),
                ..base.clone()
            });
            queries.push(ListQuery { role, ..base.clone() });
        }
        queries.extend([
            ListQuery {
                account_id: Some("b".into()),
                ..base.clone()
            },
            ListQuery {
                unread_only: true,
                ..base.clone()
            },
            ListQuery {
                flagged_only: true,
                keep_ids: ids[..3].to_vec(),
                ..base.clone()
            },
            ListQuery {
                bulk: Some(true),
                ..base.clone()
            },
            ListQuery {
                bulk: Some(false),
                ..base.clone()
            },
            ListQuery {
                snoozed_only: true,
                ..base.clone()
            },
            ListQuery {
                followups_only: true,
                ..base.clone()
            },
        ]);
        use SortField::*;
        for by in [
            Date,
            Unread,
            Flagged,
            People,
            Sender,
            Subject,
            Size,
            Attachments,
            Relevance,
        ] {
            for desc in [false, true] {
                queries.push(ListQuery {
                    sort: vec![SortKey { by, desc }],
                    ..base.clone()
                });
            }
        }
        queries.push(ListQuery {
            sort: vec![
                SortKey { by: Unread, desc: true },
                SortKey {
                    by: Sender,
                    desc: false,
                },
            ],
            pins: vec![Pin {
                id: ids[1],
                unread: true,
                flagged: true,
            }],
            ..base.clone()
        });
        for offset in 0..12 {
            queries.push(ListQuery {
                limit: 3,
                offset: offset * 3,
                sort: vec![SortKey { by: Size, desc: true }],
                ..base.clone()
            });
        }
        for q in &queries {
            let now = store.list(q).unwrap();
            assert_eq!(now, old_list(&store, q), "{q:?}");
        }
        // The set has what the comparison is about.
        let all = store.list(&base).unwrap();
        assert!(all.iter().any(|r| r.thread_count > 2));
        assert!(all.iter().any(|r| r.thread_draft));
        assert!(all.iter().any(|r| r.thread_date != r.date));
        assert!(all.iter().any(|r| r.thread_senders.len() > 1));
    }

    #[test]
    fn a_conversation_page_is_three_queries_whatever_its_size() {
        let store = busy_mailbox(300);
        let page = |limit| {
            statements(&store, || {
                store
                    .list(&ListQuery {
                        threads: true,
                        limit,
                        ..Default::default()
                    })
                    .unwrap()
                    .len()
            })
        };
        let (small, few) = page(20);
        let (large, many) = page(200);
        assert_eq!((small, large), (20, 200));
        assert_eq!(few.len(), 3, "{few:#?}");
        assert_eq!(many.len(), few.len());
    }

    #[test]
    fn group_actions_take_the_same_queries_for_ten_messages_or_three_hundred() {
        let store = mailbox();
        let mut ids = Vec::new();
        for uid in 1..=300 {
            ids.push(put(&store, "INBOX", uid, &summary("Отчёт", i64::from(uid)), false));
            store.ews_item_add("a", "INBOX", uid, &format!("item{uid}"), 0).unwrap();
        }
        let uids: Vec<u32> = (1..=300).collect();
        let costs = |n: usize, unread: usize| {
            let (changed, flags) = statements(&store, || {
                store
                    .change_flags("a", "INBOX", &uids[..n], FlagChange::Seen(true))
                    .unwrap()
            });
            assert_eq!(changed, unread);
            store.settle_flags("a", "INBOX", &uids[..n]);
            let (rows, read) = statements(&store, || store.get_many_at(&ids[..n]).unwrap());
            assert_eq!(rows.len(), n);
            let (items, found) = statements(&store, || store.ews_item_ids("a", "INBOX", &uids[..n]).unwrap());
            assert_eq!(items.len(), n);
            [flags.len(), read.len(), found.len()]
        };
        // The flags and the state of the folder they were written in are one transaction:
        // BEGIN, SELECT, the two UPDATEs, COMMIT — five, however many the messages are.
        assert_eq!(costs(10, 10), [5, 1, 1]);
        assert_eq!(costs(300, 290), [5, 1, 1]);

        // In the order asked, unknown ones skipped.
        let rows = store.get_many_at(&[ids[5], 999_999, ids[2]]).unwrap();
        assert_eq!(rows.iter().map(|(r, _)| r.id).collect::<Vec<_>>(), [ids[5], ids[2]]);
        assert_eq!(
            store.ews_item_ids("a", "INBOX", &[7, 9_999, 3]).unwrap(),
            ["item7", "item3"]
        );
        assert!(store.get_many_at(&[]).unwrap().is_empty());
    }

    #[test]
    fn a_batch_of_headers_is_one_commit_or_nothing() {
        let store = mailbox();
        let mails: Vec<Summary> = (0..200)
            .map(|i| from_to(with_ids("Счёт", 100 + i, &format!("m{i}@x"), None), "ivan@x", "me@x"))
            .collect();
        let batch = |base: u32| -> Vec<NewMessage<'_>> {
            mails
                .iter()
                .enumerate()
                .map(|(i, s)| NewMessage {
                    uid: base + i as u32,
                    summary: s,
                    fallback_date: 0,
                    size: 1,
                    flags: Flags::default(),
                    keywords: Vec::new(),
                })
                .collect()
        };
        let commits = |ran: &[String]| ran.iter().filter(|s| s.trim().eq_ignore_ascii_case("COMMIT")).count();
        let (ids, ran) = statements(&store, || store.insert_messages("a", "INBOX", &batch(1)).unwrap());
        assert_eq!((ids.len(), commits(&ran)), (200, 1));
        let items: Vec<(NewMessage<'_>, String, i64)> = batch(1_001)
            .into_iter()
            .map(|m| {
                let id = format!("item{}", m.uid);
                (m, id, 0)
            })
            .collect();
        let items: Vec<(NewMessage<'_>, &str, i64, &str, Option<&str>)> = items
            .iter()
            .map(|(m, id, r)| (m.clone(), id.as_str(), *r, "", None))
            .collect();
        let ((), ran) = statements(&store, || store.ews_insert_items("a", "Sent", &items).unwrap());
        assert_eq!(commits(&ran), 1);
        assert_eq!(
            store.ews_item_ids("a", "Sent", &[1_001, 1_200]).unwrap(),
            ["item1001", "item1200"]
        );

        // A failure half way leaves nothing of the batch: no message without its search row.
        let before = dump(&store);
        store
            .conn()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_half BEFORE INSERT ON messages WHEN new.uid = 2100
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        assert!(store.insert_messages("a", "Trash", &batch(2_001)).is_err());
        assert_eq!(dump(&store), before);
        lookups_hold(&store);
        // The next sync brings it whole.
        store.conn().execute_batch("DROP TRIGGER fail_half").unwrap();
        assert_eq!(store.insert_messages("a", "Trash", &batch(2_001)).unwrap().len(), 200);
        let conn = store.conn();
        assert_eq!(
            count(&conn, "SELECT COUNT(*) FROM messages WHERE folder = 'Trash'"),
            200
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM messages WHERE id NOT IN (SELECT rowid FROM search)"
            ),
            0
        );
    }

    #[test]
    fn lookups_follow_every_change_of_the_mail() {
        let store = busy_mailbox(60);
        lookups_hold(&store);
        // An answer that came first is joined by its original: conversations merge.
        let mut c = with_ids("Re: План", 300, "late-c@x", None);
        c.in_reply_to = Some("late-b@x".into());
        put(&store, "INBOX", 900, &c, true);
        put(&store, "INBOX", 901, &with_ids("План", 100, "late-a@x", None), true);
        put(
            &store,
            "Sent",
            900,
            &with_ids("Re: План", 200, "late-b@x", Some("late-a@x")),
            true,
        );
        lookups_hold(&store);
        // Letters go, some of them the newest of their conversation, some the last one.
        // As a sync takes them by UID: removals (VANISHED) and changed flags (CHANGEDSINCE).
        store.remove_uids("a", "INBOX", &[1, 2, 3, 900]).unwrap();
        lookups_hold(&store);
        let read = Flags {
            seen: true,
            flagged: true,
            ..Default::default()
        };
        store
            .update_flags("a", "INBOX", &[(4, read), (5, read), (6, read)])
            .unwrap();
        lookups_hold(&store);
        // A folder can change its role.
        let renamed: Vec<Folder> = BUSY_FOLDERS
            .iter()
            .map(|&(n, r)| match n {
                "Archive" => folder(n, Some(FolderRole::Trash)),
                "Junk" => folder(n, None),
                _ => folder(n, r),
            })
            .collect();
        store.replace_folders("a", &renamed).unwrap();
        lookups_hold(&store);
        // A folder cleared, one gone from the server, an account forgotten.
        store.clear_folder("a", "Sent").unwrap();
        lookups_hold(&store);
        store.replace_folders("a", &renamed[..4]).unwrap();
        lookups_hold(&store);
        store.forget_account("b").unwrap();
        lookups_hold(&store);
        // The same headers again change nothing.
        let before = dump(&store);
        put(&store, "INBOX", 901, &with_ids("План", 100, "late-a@x", None), true);
        assert_eq!(dump(&store), before);
        lookups_hold(&store);
    }

    #[test]
    fn frequent_questions_go_by_index_not_through_every_message() {
        let store = busy_mailbox(30);
        store.ews_item_add("a", "INBOX", 1, "item", 0).unwrap();
        let checked: Vec<(&str, Vec<String>)> = vec![
            (
                "offline_progress",
                plans(&store, || store.offline_progress("a", 0, false)),
            ),
            (
                "bodies_missing",
                plans(&store, || store.bodies_missing("a", 0, true, 25)),
            ),
            (
                "followups_resolve",
                plans(&store, || store.followups_resolve(1_800_000_000)),
            ),
            ("followups_due", plans(&store, || store.followups_due(1))),
            ("followups_prune", plans(&store, || store.followups_prune(1, 90))),
            (
                "closed followups",
                plans(&store, || {
                    store.list(&ListQuery {
                        followups_only: true,
                        followup_status: FollowupFilter::Closed,
                        ..Default::default()
                    })
                }),
            ),
            ("known_addresses", plans(&store, || store.known_addresses("ан", 8))),
            (
                "change_flags",
                plans(&store, || {
                    store.change_flags("a", "INBOX", &[1, 2], FlagChange::Seen(true))
                }),
            ),
            ("get_many_at", plans(&store, || store.get_many_at(&[1, 2]))),
            ("ews_item_ids", plans(&store, || store.ews_item_ids("a", "INBOX", &[1]))),
            (
                "folder conversations",
                plans(&store, || {
                    store.list(&ListQuery {
                        folder: Some("INBOX".into()),
                        threads: true,
                        ..Default::default()
                    })
                }),
            ),
            (
                "unified conversations",
                plans(&store, || {
                    store.list(&ListQuery {
                        threads: true,
                        ..Default::default()
                    })
                }),
            ),
        ];
        for (name, plan) in checked {
            assert!(!plan.is_empty(), "{name}");
            assert!(!plan.iter().any(|l| reads_every_message(l)), "{name}: {plan:#?}");
        }
        // The conversations of a folder come from the index made for them.
        let plan = plans(&store, || {
            store.list(&ListQuery {
                folder: Some("INBOX".into()),
                threads: true,
                ..Default::default()
            })
        });
        assert!(
            plan.iter()
                .any(|l| l.contains("COVERING INDEX messages_by_folder_thread")),
            "{plan:#?}"
        );
        // Ended waits are forgotten by the index of their end, not by reading every wait.
        let plan = plans(&store, || store.followups_prune(1, 90));
        assert!(plan.iter().any(|l| l.contains("followups_by_end")), "{plan:#?}");
        let plan = plans(&store, || store.offline_progress("a", 0, false));
        assert!(
            plan.iter()
                .any(|l| l.contains("COVERING INDEX messages_by_account_date")),
            "{plan:#?}"
        );
        // Large mail (#16): the biggest first and the totals above a threshold go by size;
        // a year narrower than the sizes may go by date.
        let biggest = [SortKey {
            by: SortField::Size,
            desc: true,
        }];
        for (name, plan) in [
            (
                "largest",
                plans(&store, || store.search("larger:900", None, 300, &biggest)),
            ),
            (
                "large of a year",
                plans(&store, || store.search("larger:900 year:2024", Some("a"), 300, &[])),
            ),
            (
                "large in total",
                plans(&store, || store.search_totals("larger:900 older:1y", None)),
            ),
        ] {
            assert!(!plan.iter().any(|l| reads_every_message(l)), "{name}: {plan:#?}");
            assert!(
                plan.iter()
                    .any(|l| l.starts_with("SEARCH m USING ") && l.contains("INDEX messages_by_")),
                "{name}: {plan:#?}"
            );
        }
        for plan in [
            plans(&store, || store.search("larger:900", None, 300, &biggest)),
            plans(&store, || store.search_totals("larger:900 older:1y", None)),
        ] {
            assert!(
                plan.iter().any(|l| l.contains("INDEX messages_by_size (size>?)")),
                "{plan:#?}"
            );
        }
        let plan = plans(&store, || store.search_totals("larger:900", None));
        assert!(
            plan.iter().any(|l| l.contains("COVERING INDEX messages_by_size")),
            "{plan:#?}"
        );
    }

    #[test]
    fn a_count_is_the_number_of_letters_the_list_would_show() {
        let store = Store::open_in_memory().unwrap();
        for account in ["a", "b"] {
            store
                .replace_folders(account, &[folder("INBOX", Some(FolderRole::Inbox))])
                .unwrap();
        }
        let newsletter = Summary {
            subject: "Рассылка".into(),
            bulk: true,
            ..Default::default()
        };
        let letter = Summary {
            subject: "Письмо".into(),
            ..Default::default()
        };
        let put = |account: &str, uid: u32, summary: &Summary, seen: bool| {
            let msg = NewMessage {
                uid,
                summary,
                fallback_date: 0,
                size: 1,
                flags: Flags {
                    seen,
                    ..Default::default()
                },
                keywords: Vec::new(),
            };
            store.insert_message(account, "INBOX", &msg).unwrap();
        };
        // Unread newsletters are counted; read ones and letters from people are not.
        put("a", 1, &newsletter, false);
        put("a", 2, &newsletter, false);
        put("a", 3, &newsletter, true);
        put("a", 4, &letter, false);
        put("b", 1, &newsletter, false);
        put("b", 2, &letter, true);

        let in_folder = ListQuery {
            account_id: Some("a".into()),
            folder: Some("INBOX".into()),
            bulk: Some(true),
            unread_only: true,
            ..Default::default()
        };
        assert_eq!(
            store.count(&in_folder).unwrap() as usize,
            store.list(&in_folder).unwrap().len()
        );
        assert_eq!(store.count(&in_folder).unwrap(), 2);

        let inboxes = ListQuery {
            role: Some(FolderRole::Inbox),
            bulk: Some(true),
            unread_only: true,
            ..Default::default()
        };
        assert_eq!(
            store.count(&inboxes).unwrap() as usize,
            store.list(&inboxes).unwrap().len()
        );
        assert_eq!(store.count(&inboxes).unwrap(), 3);
    }

    #[test]
    fn the_cache_counts_how_long_it_was_held() {
        let store = mailbox();
        store.take_longest_lock();
        assert_eq!(store.take_longest_lock(), Duration::ZERO);
        {
            let _held = store.conn();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(store.take_longest_lock() >= Duration::from_millis(5));
        assert_eq!(store.take_longest_lock(), Duration::ZERO);
    }
}
