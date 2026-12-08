//! Incremental flag sync (CONDSTORE and QRESYNC, RFC 7162) against a scripted IMAP
//! server that keeps mod-sequences like Dovecot does, and the fallbacks when a server
//! or a folder has none. Needs no network beyond localhost; always runs.

#![allow(
    clippy::too_many_lines,
    reason = "a scenario test reads from the first line to the last: its steps are its length"
)]
#![cfg(test)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use depesha_core::account::{Credentials, Security, ServerConfig};
use depesha_core::domain::{FlagChange, Folder};
use depesha_core::imap::{self, Conn};
use depesha_core::store::{ModSeqMark, Store};
use depesha_core::sync::{self, FolderSync, SyncOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Msg {
    uid: u32,
    flags: Vec<&'static str>,
    modseq: u64,
}

#[derive(Default)]
struct Mailbox {
    uidvalidity: u32,
    uid_next: u32,
    highest: u64,
    msgs: Vec<Msg>,
    /// Expunged UIDs with the mod-sequence of their expunge, for VANISHED (EARLIER).
    expunged: Vec<(u32, u64)>,
    /// True when SELECT carries no MODSEQ.
    nomodseq: bool,
    /// Answers UID FETCH … (CHANGEDSINCE …) with BAD.
    refuse_changedsince: bool,
}

impl Mailbox {
    fn new(n: u32) -> Self {
        let mut m = Self {
            uidvalidity: 7,
            uid_next: 1,
            highest: 1,
            ..Self::default()
        };
        for _ in 0..n {
            m.add(&[]);
        }
        m
    }

    fn bump(&mut self) -> u64 {
        self.highest += 1;
        self.highest
    }

    fn add(&mut self, flags: &[&'static str]) -> u32 {
        let uid = self.uid_next;
        self.uid_next += 1;
        let modseq = self.bump();
        self.msgs.push(Msg {
            uid,
            flags: flags.to_vec(),
            modseq,
        });
        uid
    }

    fn set_flags(&mut self, uid: u32, flags: &[&'static str]) {
        let modseq = self.bump();
        let m = self.msgs.iter_mut().find(|m| m.uid == uid).unwrap();
        m.flags = flags.to_vec();
        m.modseq = modseq;
    }

    fn expunge(&mut self, uid: u32) {
        let modseq = self.bump();
        self.msgs.retain(|m| m.uid != uid);
        self.expunged.push((uid, modseq));
    }

    fn max_uid(&self) -> u32 {
        self.msgs.last().map_or(0, |m| m.uid)
    }
}

enum WireReply {
    Complete(&'static str),
    Refuse(&'static str),
    Cut(&'static str),
    Hold(tokio::sync::oneshot::Sender<()>),
}

/// The server's mailboxes and every command it got, without tags.
#[derive(Default)]
struct Server {
    caps: &'static str,
    folders: HashMap<String, Mailbox>,
    log: Vec<String>,
    /// Answers NO to the first command starting with this.
    fail_on: Option<&'static str>,
    select_reply: Option<WireReply>,
    fetch_reply: Option<(&'static str, WireReply)>,
    /// Sends HIGHESTMODSEQ to a plain SELECT too, as Dovecot does for a mailbox that
    /// keeps mod-sequences.
    modseq_unasked: bool,
}

type Shared = Arc<Mutex<Server>>;

/// `1:3,7,9:*` with `*` the largest UID.
fn in_set(set: &str, uid: u32, max: u32) -> bool {
    set.split(',').any(|part| {
        let num = |s: &str| if s == "*" { max } else { s.parse().unwrap() };
        let (a, b) = match part.split_once(':') {
            Some((a, b)) => (num(a), num(b)),
            None => (num(part), num(part)),
        };
        (a.min(b)..=a.max(b)).contains(&uid)
    })
}

fn header(uid: u32) -> String {
    format!(
        "From: test@example.org\r\nSubject: Письмо {uid}\r\nMessage-ID: <{uid}@example.org>\r\n\
         Date: Fri, 2 Oct 2026 10:00:00 +0300\r\n\r\n"
    )
}

async fn serve(server: Shared) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(session(stream, server.clone()));
        }
    });
    port
}

async fn session(stream: tokio::net::TcpStream, server: Shared) {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"* OK ready\r\n").await.unwrap();
    let mut selected: Option<String> = None;
    let mut condstore = false;
    let mut qresync = false;
    while let Ok(Some(line)) = lines.next_line().await {
        let (tag, cmd) = line.split_once(' ').unwrap();
        let (out, status) = {
            let mut server = server.lock().unwrap();
            server.log.push(cmd.to_owned());
            let scripted = if cmd.starts_with("SELECT ") {
                server.select_reply.take()
            } else if server
                .fetch_reply
                .as_ref()
                .is_some_and(|(prefix, _)| cmd.starts_with(prefix))
            {
                server.fetch_reply.take().map(|(_, reply)| reply)
            } else {
                None
            };
            if let Some(reply) = scripted {
                match reply {
                    WireReply::Complete(out) => (out.to_owned(), Some("OK done")),
                    WireReply::Refuse(out) => (out.to_owned(), Some("NO try again later")),
                    WireReply::Cut(out) => (out.to_owned(), None),
                    WireReply::Hold(started) => {
                        started.send(()).unwrap();
                        continue;
                    }
                }
            } else if server.fail_on.is_some_and(|p| cmd.starts_with(p)) {
                server.fail_on = None;
                (String::new(), Some("NO try again later"))
            } else {
                let out = respond(&mut server, cmd, &mut selected, &mut condstore, &mut qresync);
                if out == REFUSED {
                    (String::new(), Some("BAD unknown modifier"))
                } else {
                    (out, Some("OK done"))
                }
            }
        };
        let Some(status) = status else {
            w.write_all(out.as_bytes()).await.unwrap();
            return;
        };
        let reply = format!("{out}{tag} {status}\r\n");
        w.write_all(reply.as_bytes()).await.unwrap();
        if cmd.starts_with("LOGOUT") {
            return;
        }
    }
}

/// Untagged answers to a command, the tagged OK follows; `REFUSED` for a BAD instead.
/// `FAILED` (a NO) comes from `session` alone.
fn respond(
    server: &mut Server,
    cmd: &str,
    selected: &mut Option<String>,
    condstore: &mut bool,
    qresync: &mut bool,
) -> String {
    let upper = cmd.to_ascii_uppercase();
    if upper.starts_with("CAPABILITY") {
        return format!("* CAPABILITY IMAP4rev1 IDLE {}\r\n", server.caps);
    }
    if upper.starts_with("ENABLE QRESYNC") {
        *qresync = true;
        *condstore = true;
        return "* ENABLED QRESYNC\r\n".into();
    }
    if upper.starts_with("SELECT ") || upper.starts_with("EXAMINE ") {
        let rest = cmd.split_once(' ').unwrap().1;
        let name = rest.split(' ').next().unwrap().trim_matches('"').to_owned();
        *condstore |= rest.contains("(CONDSTORE)");
        let m = &server.folders[&name];
        let mut out = format!(
            "* FLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft)\r\n* {} EXISTS\r\n\
             * OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n",
            m.msgs.len(),
            m.uidvalidity,
            m.uid_next
        );
        if *condstore || server.modseq_unasked {
            out += &if m.nomodseq {
                "* OK [NOMODSEQ] no mod-sequences here\r\n".to_owned()
            } else {
                format!("* OK [HIGHESTMODSEQ {}] ok\r\n", m.highest)
            };
        }
        *selected = Some(name);
        return out;
    }
    if let Some(rest) = cmd.strip_prefix("UID FETCH ") {
        let m = &server.folders[selected.as_ref().unwrap()];
        let (set, items) = rest.split_once(' ').unwrap();
        let since: Option<u64> = items
            .split_once("CHANGEDSINCE ")
            .map(|(_, s)| s.split([' ', ')']).next().unwrap().parse().unwrap());
        if since.is_some() && m.refuse_changedsince {
            return REFUSED.into();
        }
        let max = m.max_uid();
        let mut out = String::new();
        if let (Some(since), true) = (since, items.contains("VANISHED")) {
            let gone: Vec<String> = m
                .expunged
                .iter()
                .filter(|(uid, modseq)| *modseq > since && in_set(set, *uid, u32::MAX))
                .map(|(uid, _)| uid.to_string())
                .collect();
            if !gone.is_empty() {
                out += &format!("* VANISHED (EARLIER) {}\r\n", gone.join(","));
            }
        }
        for (i, msg) in m.msgs.iter().enumerate() {
            if !in_set(set, msg.uid, max) || since.is_some_and(|s| msg.modseq <= s) {
                continue;
            }
            let modseq = if *condstore {
                format!(" MODSEQ ({})", msg.modseq)
            } else {
                String::new()
            };
            let flags = msg.flags.join(" ");
            if items.contains("BODY.PEEK[HEADER]") {
                let h = header(msg.uid);
                out += &format!(
                    "* {} FETCH (UID {} FLAGS ({flags}){modseq} RFC822.SIZE 100 \
                     INTERNALDATE \"02-Oct-2026 10:00:00 +0300\" BODY[HEADER] {{{}}}\r\n{h})\r\n",
                    i + 1,
                    msg.uid,
                    h.len()
                );
            } else if items.contains("BODYSTRUCTURE") {
                out += &format!(
                    "* {} FETCH (UID {} BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 2 1))\r\n",
                    i + 1,
                    msg.uid
                );
            } else if items.contains("BODY.PEEK[TEXT]") {
                out += &format!("* {} FETCH (UID {} BODY[TEXT]<0> {{2}}\r\nok)\r\n", i + 1, msg.uid);
            } else {
                out += &format!("* {} FETCH (UID {} FLAGS ({flags}){modseq})\r\n", i + 1, msg.uid);
            }
        }
        return out;
    }
    if let Some(rest) = cmd.strip_prefix("UID SEARCH UID ") {
        let m = &server.folders[selected.as_ref().unwrap()];
        let set = rest.split(' ').next().unwrap();
        let undeleted = rest.contains("UNDELETED");
        let max = m.max_uid();
        let uids: Vec<String> = m
            .msgs
            .iter()
            .filter(|msg| in_set(set, msg.uid, max) && !(undeleted && msg.flags.contains(&"\\Deleted")))
            .map(|msg| msg.uid.to_string())
            .collect();
        return format!("* SEARCH {}\r\n", uids.join(" "));
    }
    String::new()
}

const REFUSED: &str = "REFUSED";

fn options() -> SyncOptions {
    SyncOptions {
        initial_limit: 500,
        ..Default::default()
    }
}

struct Fixture {
    server: Shared,
    port: u16,
}

impl Fixture {
    async fn new(caps: &'static str, folders: &[(&str, u32)]) -> Self {
        let server = Arc::new(Mutex::new(Server {
            caps,
            folders: folders
                .iter()
                .map(|(name, n)| (name.to_string(), Mailbox::new(*n)))
                .collect(),
            ..Server::default()
        }));
        let port = serve(server.clone()).await;
        Self { server, port }
    }

    async fn connect(&self) -> Conn {
        let config = ServerConfig::new("127.0.0.1", self.port, Security::Plain);
        imap::connect(&config, &Credentials::new("alice", "secret"))
            .await
            .unwrap()
    }

    fn with<T>(&self, folder: &str, f: impl FnOnce(&mut Mailbox) -> T) -> T {
        f(self.server.lock().unwrap().folders.get_mut(folder).unwrap())
    }

    /// Takes the log, leaving it empty for the next call.
    fn commands(&self) -> Vec<String> {
        std::mem::take(&mut self.server.lock().unwrap().log)
    }
}

fn store_with(folders: &[&str]) -> Store {
    let store = Store::open_in_memory().unwrap();
    let folders: Vec<Folder> = folders
        .iter()
        .map(|name| Folder {
            name: name.to_string(),
            display_name: name.to_string(),
            delimiter: Some("/".into()),
            role: None,
            selectable: true,
            hidden: false,
        })
        .collect();
    store.replace_folders("a", &folders).unwrap();
    store
}

async fn sync(conn: &mut Conn, store: &Store, folder: &str) -> FolderSync {
    sync::sync_folder(conn, store, "a", folder, options()).await.unwrap()
}

/// A cache on disk holding `INBOX`, as the app has between runs.
fn store_at(path: &std::path::Path) -> Store {
    let store = Store::open(path).unwrap();
    store
        .replace_folders(
            "a",
            &[Folder {
                name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: None,
                role: None,
                selectable: true,
                hidden: false,
            }],
        )
        .unwrap();
    store
}

fn flag_fetches(commands: &[String]) -> Vec<&String> {
    commands
        .iter()
        .filter(|c| c.starts_with("UID FETCH") && c.contains("(UID FLAGS)"))
        .collect()
}

/// `[added, updated, removed, fetched_flags]`: the report with what the pass cost.
fn report(added: usize, updated: usize, removed: usize, fetched_flags: usize) -> [usize; 4] {
    [added, updated, removed, fetched_flags]
}

fn counts(r: FolderSync) -> [usize; 4] {
    [r.added, r.updated, r.removed, r.fetched_flags]
}

#[tokio::test]
async fn with_qresync_only_changes_and_vanished_uids_come() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 25)]).await;
    let mut conn = fx.connect().await;
    assert!(conn.caps.condstore && conn.caps.qresync);
    let store = store_with(&["INBOX"]);
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(25, 0, 0, 0));
    let commands = fx.commands();
    assert!(commands.iter().any(|c| c == "ENABLE QRESYNC"), "{commands:?}");
    assert!(
        commands.iter().any(|c| c == "SELECT \"INBOX\" (CONDSTORE)"),
        "{commands:?}"
    );

    // Nothing changed: no FETCH at all, and no list of UIDs either.
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    let commands = fx.commands();
    assert!(!commands.iter().any(|c| c.starts_with("UID FETCH")), "{commands:?}");
    assert!(!commands.iter().any(|c| c.contains("UNDELETED")), "{commands:?}");

    // One flag changed elsewhere: only that message comes.
    let since = fx.with("INBOX", |m| m.highest);
    fx.with("INBOX", |m| m.set_flags(7, &["\\Seen"]));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 1));
    assert_eq!(
        flag_fetches(&fx.commands()),
        [&format!("UID FETCH 1:25 (UID FLAGS) (CHANGEDSINCE {since} VANISHED)")]
    );
    assert!(store.find_by_uid("a", "INBOX", 7).unwrap().unwrap().flags.seen);

    // Expunged elsewhere: VANISHED, without the flags of the rest.
    fx.with("INBOX", |m| m.expunge(3));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 1, 0));
    assert!(store.find_by_uid("a", "INBOX", 3).unwrap().is_none());

    // \Deleted without EXPUNGE leaves the cache too.
    fx.with("INBOX", |m| m.set_flags(4, &["\\Deleted"]));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 1, 1));
    assert!(store.find_by_uid("a", "INBOX", 4).unwrap().is_none());

    // New mail is found as before.
    fx.with("INBOX", |m| m.add(&["\\Flagged"]));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(1, 0, 0, 0));
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 24);
}

#[tokio::test]
async fn with_condstore_alone_expunges_are_counted_then_listed() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 25)]).await;
    let mut conn = fx.connect().await;
    assert!(conn.caps.condstore && !conn.caps.qresync);
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.commands();

    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    let commands = fx.commands();
    assert!(!commands.iter().any(|c| c.starts_with("UID FETCH")), "{commands:?}");
    assert!(!commands.iter().any(|c| c.contains("UNDELETED")), "{commands:?}");

    fx.with("INBOX", |m| m.set_flags(7, &["\\Flagged"]));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 1));
    let commands = fx.commands();
    assert!(flag_fetches(&commands)[0].ends_with(")"), "{commands:?}");
    assert!(!flag_fetches(&commands)[0].contains("VANISHED"), "{commands:?}");

    // An expunge with no flag change and no QRESYNC: EXISTS tells, a list of UIDs says which.
    fx.with("INBOX", |m| m.expunge(3));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 1, 0));
    assert!(fx.commands().iter().any(|c| c == "UID SEARCH UID 1:25 UNDELETED"));

    // One expunged and one new: EXISTS is the same, still seen.
    fx.with("INBOX", |m| {
        m.expunge(10);
        m.add(&[]);
    });
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(1, 0, 1, 0));
    assert!(store.find_by_uid("a", "INBOX", 10).unwrap().is_none());
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 24);
}

#[tokio::test]
async fn a_refused_list_of_uids_does_not_empty_the_cache() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 25)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.with("INBOX", |m| m.expunge(3));
    fx.server.lock().unwrap().fail_on = Some("UID SEARCH UID 1:25 UNDELETED");
    assert!(
        sync::sync_folder(&mut conn, &store, "a", "INBOX", options())
            .await
            .is_err()
    );
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 25);
    assert_eq!(
        counts(sync(&mut conn, &store, "INBOX").await),
        report(0, 0, 1, 0),
        "next time"
    );
}

#[tokio::test]
async fn without_condstore_every_pass_fetches_all_flags() {
    let fx = Fixture::new("UIDPLUS", &[("INBOX", 25)]).await;
    let mut conn = fx.connect().await;
    assert!(!conn.caps.condstore);
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.commands();
    fx.with("INBOX", |m| {
        m.set_flags(7, &["\\Seen"]);
        m.expunge(3);
    });
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 1, 24));
    let commands = fx.commands();
    assert!(commands.iter().any(|c| c == "SELECT \"INBOX\""), "{commands:?}");
    assert_eq!(flag_fetches(&commands), ["UID FETCH 1:25 (UID FLAGS)"]);
}

const PARTIAL_FLAGS: &str = "* 1 FETCH (UID 1 FLAGS (\\Seen))\r\n";

async fn incomplete_flag_fetch_keeps_the_cache(reply: WireReply) {
    let fx = Fixture::new("UIDPLUS", &[("INBOX", 2)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.server.lock().unwrap().fetch_reply = Some(("UID FETCH 1:2 (UID FLAGS)", reply));

    let result = sync::sync_folder(&mut conn, &store, "a", "INBOX", options()).await;

    assert_eq!(store.known_uids("a", "INBOX").unwrap(), [1, 2]);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 2));
    assert!(!store.find_by_uid("a", "INBOX", 1).unwrap().unwrap().flags.seen);
    assert!(result.is_err(), "{result:?}");
}

#[tokio::test]
async fn a_flag_fetch_that_is_refused_after_partial_data_keeps_cached_mail() {
    incomplete_flag_fetch_keeps_the_cache(WireReply::Refuse(PARTIAL_FLAGS)).await;
}

#[tokio::test]
async fn a_flag_fetch_cut_after_partial_data_keeps_cached_mail() {
    incomplete_flag_fetch_keeps_the_cache(WireReply::Cut(PARTIAL_FLAGS)).await;
}

#[tokio::test]
async fn a_flag_fetch_missing_a_live_uid_keeps_cached_mail_and_lets_new_mail_come() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 3)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.with("INBOX", |m| {
        m.set_flags(1, &["\\Seen"]);
        m.set_flags(2, &["\\Flagged"]);
        m.expunge(3);
        m.add(&[]);
    });
    store.begin_flags_reconcile("a", "INBOX").unwrap();
    fx.server.lock().unwrap().fetch_reply = Some(("UID FETCH 1:3 (UID FLAGS)", WireReply::Complete(PARTIAL_FLAGS)));

    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(1, 1, 1, 1));
    assert_eq!(store.known_uids("a", "INBOX").unwrap(), [1, 2, 4]);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 4));
    let flags = |uid| store.find_by_uid("a", "INBOX", uid).unwrap().unwrap().flags;
    assert!(flags(1).seen);
    assert!(!flags(2).flagged, "what was not given is as it was");

    // The flags it did not give are still to be read.
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 3));
    assert!(flags(2).flagged);
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
}

#[tokio::test]
async fn a_restarted_sync_resumes_after_two_committed_header_batches() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 2)]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    {
        let store = store_at(&path);
        let mut conn = fx.connect().await;
        assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 2);
        fx.with("INBOX", |m| {
            for _ in 0..500 {
                m.add(&[]);
            }
        });
        fx.server.lock().unwrap().fetch_reply = Some(("UID FETCH 403:502 ", WireReply::Cut("")));
        assert!(
            sync::sync_folder(&mut conn, &store, "a", "INBOX", options())
                .await
                .is_err()
        );
        assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 402);
        assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 2));
        assert_eq!(store.snippets_missing_count("a", "INBOX").unwrap(), 0);
    }
    fx.commands();
    let store = Store::open(&path).unwrap();
    let mut conn = fx.connect().await;
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 500);
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 502);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 502));
    let commands = fx.commands();
    let fetched: Vec<_> = commands
        .iter()
        .filter(|cmd| cmd.contains("BODY.PEEK[HEADER]"))
        .collect();
    assert_eq!(
        fetched,
        ["UID FETCH 403:502 (UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])"]
    );
    for cmd in commands
        .iter()
        .filter(|cmd| cmd.contains("BODYSTRUCTURE") || cmd.contains("BODY.PEEK[TEXT]"))
    {
        let set = cmd.split_whitespace().nth(2).unwrap();
        assert!(!(1..=402).any(|uid| in_set(set, uid, 502)), "{cmd}");
    }
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 0);
}

#[tokio::test]
async fn a_retry_reads_missing_previews_without_reading_the_headers_again() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 201)]).await;
    let store = store_with(&["INBOX"]);
    let mut conn = fx.connect().await;
    fx.server.lock().unwrap().fetch_reply = Some(("UID FETCH 1:200 (UID BODYSTRUCTURE)", WireReply::Cut("")));
    assert!(
        sync::sync_folder(&mut conn, &store, "a", "INBOX", options())
            .await
            .is_err()
    );
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 200);
    fx.commands();
    let mut conn = fx.connect().await;
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 201);
    assert_eq!(store.snippets_missing_count("a", "INBOX").unwrap(), 0);
    assert_eq!(store.window_start("a", "INBOX").unwrap(), 1);
    let commands = fx.commands();
    let headers: Vec<_> = commands
        .iter()
        .filter(|cmd| cmd.contains("BODY.PEEK[HEADER]"))
        .collect();
    assert_eq!(
        headers,
        ["UID FETCH 201 (UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])"]
    );
}

#[tokio::test]
async fn cancelling_during_the_last_preview_preserves_the_header_and_repairs_the_preview() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 1)]).await;
    let store = store_with(&["INBOX"]);
    let (started, preview) = tokio::sync::oneshot::channel();
    fx.server.lock().unwrap().fetch_reply = Some(("UID FETCH 1 (UID BODYSTRUCTURE)", WireReply::Hold(started)));
    {
        let mut conn = fx.connect().await;
        tokio::select! {
            result = sync::sync_folder(&mut conn, &store, "a", "INBOX", options()) => panic!("{result:?}"),
            result = preview => result.unwrap(),
        }
    }
    let id = store.find_by_uid("a", "INBOX", 1).unwrap().unwrap().id;
    assert_eq!(store.snippet(id).unwrap(), None);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 0));
    fx.commands();
    let mut conn = fx.connect().await;
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 1);
    assert_eq!(store.snippet(id).unwrap().as_deref(), Some("ok"));
    assert!(!fx.commands().iter().any(|cmd| cmd.contains("BODY.PEEK[HEADER]")));
}

#[tokio::test]
async fn eof_in_the_last_preview_keeps_mail_available_for_the_snippet_backfill() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 1)]).await;
    let store = store_with(&["INBOX"]);
    let mut conn = fx.connect().await;
    fx.server.lock().unwrap().fetch_reply = Some((
        "UID FETCH 1 (UID BODY.PEEK[TEXT]",
        WireReply::Cut("* 1 FETCH (UID 1 BODY[TEXT]<0> {2}\r\n"),
    ));
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 1);
    assert!(conn.broken);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 1));
    let missing = store.snippets_missing("a", "INBOX", 50).unwrap();
    let row = store.find_by_uid("a", "INBOX", 1).unwrap().unwrap();
    assert_eq!(missing, [(row.id, 1)]);
    fx.commands();
    let mut conn = depesha_core::mail::Conn::Imap(fx.connect().await);
    let read = depesha_core::mail::read_snippets(&mut conn, &store, "a", "INBOX", &[1])
        .await
        .unwrap();
    assert_eq!(read, [(1, "ok".to_owned())]);
    store.save_snippet(row.id, &read[0].1).unwrap();
    assert!(store.snippets_missing("a", "INBOX", 50).unwrap().is_empty());
    assert!(!fx.commands().iter().any(|cmd| cmd.contains("BODY.PEEK[HEADER]")));
}

#[tokio::test]
async fn a_new_uidvalidity_discards_headers_committed_by_an_interrupted_pass() {
    let fx = Fixture::new("CONDSTORE", &[("INBOX", 201)]).await;
    let store = store_with(&["INBOX"]);
    let mut conn = fx.connect().await;
    fx.server.lock().unwrap().fetch_reply = Some(("UID FETCH 201 ", WireReply::Cut("")));
    assert!(
        sync::sync_folder(&mut conn, &store, "a", "INBOX", options())
            .await
            .is_err()
    );
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 200);
    fx.with("INBOX", |m| {
        *m = Mailbox::new(1);
        m.uidvalidity = 8;
    });
    fx.commands();
    let mut conn = fx.connect().await;
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 1);
    assert_eq!(store.known_uids("a", "INBOX").unwrap(), [1]);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (8, 1));
    assert!(fx.commands().iter().any(|cmd| cmd.contains("BODY.PEEK[HEADER]")));
}

#[tokio::test]
async fn a_header_fetch_missing_live_data_asks_for_the_letters_again() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 2)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.with("INBOX", |m| {
        m.add(&[]);
        m.add(&[]);
    });
    fx.server.lock().unwrap().fetch_reply =
        Some(("UID FETCH 3:4 ", WireReply::Complete("* 3 FETCH (UID 3 FLAGS ())\r\n")));

    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 2);
    assert_eq!(store.known_uids("a", "INBOX").unwrap(), [1, 2, 3, 4]);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 4));
    assert_eq!(store.missed_letters("a", "INBOX").unwrap(), [0; 0]);
}

#[tokio::test]
async fn a_partial_header_literal_is_not_taken_for_the_letter() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 1)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.with("INBOX", |m| {
        m.add(&[]);
    });
    fx.server.lock().unwrap().fetch_reply = Some((
        "UID FETCH 2 (UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])",
        WireReply::Complete("* 2 FETCH (UID 2 FLAGS () BODY[HEADER]<0> {11}\r\nSubject: Pa)\r\n"),
    ));

    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 0);
    assert_eq!(store.known_uids("a", "INBOX").unwrap(), [1]);
    assert_eq!(store.missed_letters("a", "INBOX").unwrap(), [2]);
    assert_eq!(sync(&mut conn, &store, "INBOX").await.added, 1);
}

#[tokio::test]
async fn highestmodseq_from_a_server_without_condstore_is_not_used() {
    let fx = Fixture::new("UIDPLUS", &[("INBOX", 25)]).await;
    fx.server.lock().unwrap().modseq_unasked = true;
    let mut conn = fx.connect().await;
    assert!(!conn.caps.condstore);
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    fx.with("INBOX", |m| m.set_flags(7, &["\\Seen"]));
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 25));
    let commands = fx.commands();
    assert!(!commands.iter().any(|c| c.contains("CHANGEDSINCE")), "{commands:?}");
}

#[tokio::test]
async fn a_folder_without_mod_sequences_or_refusing_them_is_synced_in_full() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20), ("Plain", 20), ("Picky", 20)]).await;
    fx.with("Plain", |m| m.nomodseq = true);
    fx.with("Picky", |m| m.refuse_changedsince = true);
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX", "Plain", "Picky"]);
    for folder in ["INBOX", "Plain", "Picky"] {
        sync(&mut conn, &store, folder).await;
    }
    for folder in ["INBOX", "Plain", "Picky"] {
        fx.with(folder, |m| m.set_flags(5, &["\\Answered"]));
    }
    fx.commands();

    assert_eq!(
        counts(sync(&mut conn, &store, "Plain").await),
        report(0, 1, 0, 20),
        "NOMODSEQ"
    );
    assert_eq!(
        counts(sync(&mut conn, &store, "Picky").await),
        report(0, 1, 0, 20),
        "BAD"
    );
    assert_eq!(
        counts(sync(&mut conn, &store, "INBOX").await),
        report(0, 1, 0, 1),
        "the rest stay incremental"
    );
    let commands = fx.commands();
    assert_eq!(
        flag_fetches(&commands)
            .iter()
            .filter(|c| !c.contains("CHANGEDSINCE"))
            .count(),
        2,
        "{commands:?}"
    );
    // The connection is still in step after the refusal.
    conn.session.noop().await.unwrap();
}

#[tokio::test]
async fn a_lower_highestmodseq_or_a_new_uidvalidity_makes_a_full_pass() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    assert_ne!(store.modseq_mark("a", "INBOX").unwrap(), ModSeqMark::default());

    // Restored from a backup: mod-sequences went back.
    fx.with("INBOX", |m| {
        m.highest = 2;
        m.set_flags(5, &["\\Seen"]);
    });
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 20));

    // Deleted and created again with other mail.
    fx.with("INBOX", |m| {
        *m = Mailbox::new(3);
        m.uidvalidity = 8;
    });
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(3, 0, 0, 0));
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (8, 3));
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 3);
    fx.commands();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert!(!fx.commands().iter().any(|c| c.starts_with("UID FETCH")));
}

async fn a_select_error_preserves_the_folder(reply: WireReply) {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 2)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    let before = store.modseq_mark("a", "INBOX").unwrap();
    fx.commands();
    fx.server.lock().unwrap().select_reply = Some(reply);

    let result = sync::sync_folder(&mut conn, &store, "a", "INBOX", options()).await;

    assert_eq!(store.known_uids("a", "INBOX").unwrap(), [1, 2]);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), (7, 2));
    assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), before);
    assert!(result.is_err(), "{result:?}");
    let commands = fx.commands();
    assert_eq!(commands, ["SELECT \"INBOX\" (CONDSTORE)"]);
}

#[tokio::test]
async fn a_select_without_uidvalidity_keeps_cached_mail() {
    a_select_error_preserves_the_folder(WireReply::Complete("* 0 EXISTS\r\n")).await;
}

#[tokio::test]
async fn a_select_with_zero_uidvalidity_keeps_cached_mail() {
    a_select_error_preserves_the_folder(WireReply::Complete("* 0 EXISTS\r\n* OK [UIDVALIDITY 0] invalid\r\n")).await;
}

#[tokio::test]
async fn a_select_with_conflicting_uidvalidity_keeps_cached_mail() {
    a_select_error_preserves_the_folder(WireReply::Complete(
        "* 0 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n* OK [UIDVALIDITY 8] ok\r\n",
    ))
    .await;
}

#[tokio::test]
async fn a_select_without_exists_keeps_cached_mail() {
    a_select_error_preserves_the_folder(WireReply::Complete("* OK [UIDVALIDITY 7] ok\r\n")).await;
}

#[tokio::test]
async fn a_select_cut_after_uidvalidity_keeps_cached_mail() {
    a_select_error_preserves_the_folder(WireReply::Cut("* 0 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n")).await;
}

#[tokio::test]
async fn a_broken_pass_keeps_the_old_mod_sequence() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    let before = store.modseq_mark("a", "INBOX").unwrap();

    fx.with("INBOX", |m| m.set_flags(5, &["\\Seen"]));
    // The changes come, then the pass breaks off.
    fx.server.lock().unwrap().fail_on = Some("UID SEARCH");
    assert!(
        sync::sync_folder(&mut conn, &store, "a", "INBOX", options())
            .await
            .is_err()
    );
    assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), before);
    fx.commands();

    let r = sync(&mut conn, &store, "INBOX").await;
    assert_eq!(r.fetched_flags, 1, "the same changes again");
    assert!(
        flag_fetches(&fx.commands())[0].contains(&format!("CHANGEDSINCE {}", before.modseq)),
        "from the old mod-sequence"
    );
    assert!(store.find_by_uid("a", "INBOX", 5).unwrap().unwrap().flags.seen);
}

#[tokio::test]
async fn a_local_flag_the_server_has_not_stored_survives_an_incremental_pass() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;

    // Read here, not yet stored on the server; meanwhile another client flags it.
    store.change_flags("a", "INBOX", &[5], FlagChange::Seen(true)).unwrap();
    fx.with("INBOX", |m| m.set_flags(5, &["\\Flagged"]));
    sync(&mut conn, &store, "INBOX").await;
    let flags = store.find_by_uid("a", "INBOX", 5).unwrap().unwrap().flags;
    assert!(flags.seen && flags.flagged, "{flags:?}");
}

#[tokio::test]
async fn after_a_restart_an_unchanged_folder_costs_no_flag_fetch() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut conn = fx.connect().await;
    {
        let store = store_at(&path);
        assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(20, 0, 0, 0));
        assert_ne!(store.modseq_mark("a", "INBOX").unwrap(), ModSeqMark::default());
    }
    fx.commands();

    // A mod-sequence outlives the process: nothing changed, so nothing is asked.
    let store = Store::open(&path).unwrap();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    let commands = fx.commands();
    assert!(
        !commands.iter().any(|c| c.starts_with("UID FETCH")),
        "the counts cannot show a full fetch that found no change: {commands:?}"
    );

    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert!(!fx.commands().iter().any(|c| c.starts_with("UID FETCH")));
}

#[tokio::test]
async fn a_flag_the_server_never_took_is_taken_back_after_a_restart() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut conn = fx.connect().await;
    let saved = {
        let store = store_at(&path);
        assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(20, 0, 0, 0));
        // Written here, on its way to a server that never answers: the process ends.
        store
            .change_flags("a", "INBOX", &[5], FlagChange::Flagged(true))
            .unwrap();
        assert!(store.find_by_uid("a", "INBOX", 5).unwrap().unwrap().flags.flagged);
        store.modseq_mark("a", "INBOX").unwrap()
    };
    fx.commands();

    // The server's mark is where it was; the local write it never took must not stand.
    let store = Store::open(&path).unwrap();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 20));
    assert_eq!(flag_fetches(&fx.commands()), ["UID FETCH 1:20 (UID FLAGS)"]);
    assert!(
        !store.find_by_uid("a", "INBOX", 5).unwrap().unwrap().flags.flagged,
        "the server's flag, not the one it never stored"
    );

    // Reconciled: the mark is the server's again, and the next pass is the SELECT alone.
    assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), saved);
    fx.commands();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert_eq!(fx.commands(), ["SELECT \"INBOX\" (CONDSTORE)"]);
}

#[tokio::test]
async fn a_flag_the_server_stored_before_the_restart_costs_no_flag_fetch() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut conn = fx.connect().await;
    {
        let store = store_at(&path);
        sync(&mut conn, &store, "INBOX").await;
        // Already read on the server: the mark does not move when it is set again here.
        fx.with("INBOX", |m| m.set_flags(5, &["\\Seen"]));
        sync(&mut conn, &store, "INBOX").await;
        store.change_flags("a", "INBOX", &[5], FlagChange::Seen(true)).unwrap();
        // The server takes it and answers before the process ends.
        store.settle_flags("a", "INBOX", &[5]);
        store.confirm_flags("a", "INBOX").unwrap();
    }
    fx.commands();

    let store = Store::open(&path).unwrap();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert_eq!(
        fx.commands(),
        ["SELECT \"INBOX\" (CONDSTORE)"],
        "a stored flag asks for nothing"
    );
}

#[tokio::test]
async fn a_refused_flag_is_read_again_without_a_restart() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(20, 0, 0, 0));
    let mark = store.modseq_mark("a", "INBOX").unwrap();

    // The server said NO and its mod-sequence did not move.
    store
        .change_flags("a", "INBOX", &[5], FlagChange::Flagged(true))
        .unwrap();
    store.settle_flags("a", "INBOX", &[5]);
    store.fail_flags("a", "INBOX").unwrap();
    fx.commands();

    // The sync kicked by the refusal: every flag, not the ones changed since the mark.
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 20));
    assert_eq!(flag_fetches(&fx.commands()), ["UID FETCH 1:20 (UID FLAGS)"]);
    assert!(
        !store.find_by_uid("a", "INBOX", 5).unwrap().unwrap().flags.flagged,
        "the server's flag, not the one it refused"
    );
    assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark, "reconciled");

    fx.commands();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert_eq!(fx.commands(), ["SELECT \"INBOX\" (CONDSTORE)"]);
}

#[tokio::test]
async fn a_cache_from_the_step_before_the_flag_state_reads_its_flags_once() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut conn = fx.connect().await;
    {
        let store = store_at(&path);
        assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(20, 0, 0, 0));
        // A flag written here, on its way to a server that never answers. The build of that
        // time had no marker to say so.
        store
            .change_flags("a", "INBOX", &[5], FlagChange::Flagged(true))
            .unwrap();
    }
    // The cache as that build left it: no marker, its version one below.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("ALTER TABLE folders DROP COLUMN flags_state; PRAGMA user_version = 29;")
        .unwrap();
    fx.commands();

    // This build reads every folder it finds in full once, and that pass takes the flag back.
    let store = Store::open(&path).unwrap();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 0, 20));
    assert_eq!(flag_fetches(&fx.commands()), ["UID FETCH 1:20 (UID FLAGS)"]);
    assert!(
        !store.find_by_uid("a", "INBOX", 5).unwrap().unwrap().flags.flagged,
        "the server's flag, not the one it never stored"
    );

    // Once, not at every start.
    fx.commands();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert_eq!(fx.commands(), ["SELECT \"INBOX\" (CONDSTORE)"]);
}

#[tokio::test]
async fn a_folder_with_the_same_mod_sequence_counts_and_uidnext_costs_the_select_alone() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(20, 0, 0, 0));
    let mark = store.modseq_mark("a", "INBOX").unwrap();
    let state = store.folder_state("a", "INBOX").unwrap();
    fx.commands();

    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 0, 0));
    assert_eq!(fx.commands(), ["SELECT \"INBOX\" (CONDSTORE)"], "nothing to ask");
    assert_eq!(store.modseq_mark("a", "INBOX").unwrap(), mark);
    assert_eq!(store.folder_state("a", "INBOX").unwrap(), state);
}

#[tokio::test]
async fn the_same_mod_sequence_with_a_message_expunged_is_not_taken_for_no_change() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    let saved = store.modseq_mark("a", "INBOX").unwrap();

    // An expunge that left HIGHESTMODSEQ where it was: only EXISTS tells of it.
    fx.with("INBOX", |m| {
        m.expunge(9);
        m.highest = saved.modseq;
    });
    fx.commands();

    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 0, 1, 0));
    assert!(
        fx.commands().iter().any(|c| c.starts_with("UID SEARCH UID ")),
        "EXISTS is the only hint left"
    );
    assert!(store.find_by_uid("a", "INBOX", 9).unwrap().is_none());
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 19);
}

#[tokio::test]
async fn the_same_mod_sequence_and_exists_with_new_mail_is_not_taken_for_no_change() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 20)]).await;
    let mut conn = fx.connect().await;
    let store = store_with(&["INBOX"]);
    sync(&mut conn, &store, "INBOX").await;
    let saved = store.modseq_mark("a", "INBOX").unwrap();

    // One gone and one come: EXISTS is the same, UIDNEXT is not, and HIGHESTMODSEQ was
    // left where it was too.
    fx.with("INBOX", |m| {
        m.expunge(9);
        m.add(&[]);
        m.highest = saved.modseq;
    });
    fx.commands();

    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(1, 0, 1, 0));
    assert!(store.find_by_uid("a", "INBOX", 9).unwrap().is_none());
    assert!(store.find_by_uid("a", "INBOX", 21).unwrap().is_some());
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 20);
}

#[tokio::test]
async fn what_another_client_changed_while_closed_comes_incrementally_after_a_restart() {
    let fx = Fixture::new("CONDSTORE QRESYNC", &[("INBOX", 25)]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut conn = fx.connect().await;
    let saved = {
        let store = store_at(&path);
        assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(25, 0, 0, 0));
        store.modseq_mark("a", "INBOX").unwrap()
    };

    // While Depesha is closed: one letter flagged elsewhere, another expunged.
    fx.with("INBOX", |m| {
        m.set_flags(7, &["\\Seen"]);
        m.expunge(9);
    });
    fx.commands();

    let store = Store::open(&path).unwrap();
    assert_eq!(counts(sync(&mut conn, &store, "INBOX").await), report(0, 1, 1, 1));
    assert_eq!(
        flag_fetches(&fx.commands()),
        [&format!(
            "UID FETCH 1:25 (UID FLAGS) (CHANGEDSINCE {} VANISHED)",
            saved.modseq
        )],
        "from the mark saved before the restart, not a full pass"
    );
    assert!(store.find_by_uid("a", "INBOX", 7).unwrap().unwrap().flags.seen);
    assert!(store.find_by_uid("a", "INBOX", 9).unwrap().is_none());
    assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), 24);
}

#[test]
fn uid_sets_of_the_scripted_server() {
    assert!(in_set("1:3,7", 2, 9) && in_set("1:3,7", 7, 9) && !in_set("1:3,7", 5, 9));
    assert!(in_set("26:*", 20, 20), "n:* holds the largest UID even below n");
}

#[path = "condstore/polling.rs"]
mod polling;
