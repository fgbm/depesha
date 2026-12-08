//! A tagged NO or BAD is a refusal: fake IMAP servers that refuse one command at a time.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use depesha_core::account::{Credentials, Security, ServerConfig};
use depesha_core::acl::{Label, LabelCheck};
use depesha_core::domain::{FlagChange, Folder, FolderRole};
use depesha_core::message::Summary;
use depesha_core::port::Move;
use depesha_core::store::{NewMessage, Store};
use depesha_core::sync::{self, SyncOptions};
use depesha_core::{Error, imap, mail};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ACCOUNT: &str = "test";
const INBOX: &str = "INBOX";
const ARCHIVE: &str = "Archive";
const VALIDITY: u32 = 3;
const KEYWORD: &str = "Invoices";

/// The untagged lines of an answer and how it ends.
enum Reply {
    Ok(String),
    /// The whole tagged line after the tag.
    Refused(String, &'static str),
    Cut,
}

fn ok() -> Reply {
    Reply::Ok(String::new())
}

fn no() -> Reply {
    Reply::Refused(String::new(), "NO refused")
}

/// A fake server of one connection: a login, the selection of any folder, and `answer` for the rest.
struct Server {
    conn: imap::Conn,
    commands: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start(caps: &'static str, answer: impl FnMut(&str) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let seen = commands.clone();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            serve(socket, caps, seen, answer).await;
        });
        let config = ServerConfig::new("127.0.0.1", port, Security::Plain);
        let conn = imap::connect(&config, &Credentials::new("user", "test")).await.unwrap();
        commands.lock().unwrap().clear();
        Self { conn, commands }
    }

    /// The commands after the login that start with one of `verbs`.
    fn sent(&self, verbs: &[&str]) -> Vec<String> {
        sent(&self.commands, verbs)
    }
}

fn sent(commands: &Mutex<Vec<String>>, verbs: &[&str]) -> Vec<String> {
    let commands = commands.lock().unwrap();
    commands
        .iter()
        .filter(|c| verbs.iter().any(|v| c.starts_with(v)))
        .cloned()
        .collect()
}

async fn serve(
    socket: TcpStream,
    caps: &'static str,
    seen: Arc<Mutex<Vec<String>>>,
    mut answer: impl FnMut(&str) -> Reply,
) {
    let (input, mut output) = socket.into_split();
    let mut input = BufReader::new(input);
    output.write_all(b"* OK ready\r\n").await.unwrap();
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let (tag, command) = line.trim_end().split_once(' ').unwrap();
        seen.lock().unwrap().push(command.to_owned());
        if command.starts_with("APPEND ") {
            let (_, size) = command.trim_end_matches('}').rsplit_once('{').unwrap();
            output.write_all(b"+ go ahead\r\n").await.unwrap();
            let mut literal = vec![0; size.parse::<usize>().unwrap() + 2];
            input.read_exact(&mut literal).await.unwrap();
        }
        let reply = match command {
            "CAPABILITY" => Reply::Ok(format!("* CAPABILITY IMAP4rev1 {caps}\r\n")),
            _ if command.starts_with("LOGIN ") => ok(),
            _ => match answer(command) {
                Reply::Ok(lines) if command.starts_with("SELECT ") || command.starts_with("EXAMINE ") => {
                    Reply::Ok(format!(
                        "* FLAGS (\\Seen \\Deleted)\r\n* 1 EXISTS\r\n* OK [UIDVALIDITY {VALIDITY}] ok\r\n* OK [UIDNEXT 8] ok\r\n{lines}"
                    ))
                }
                reply => reply,
            },
        };
        let text = match reply {
            Reply::Ok(_) if command.starts_with("APPEND ") => format!("{tag} OK [APPENDUID {VALIDITY} 7] done\r\n"),
            Reply::Ok(lines) => format!("{lines}{tag} OK done\r\n"),
            Reply::Refused(lines, words) => format!("{lines}{tag} {words}\r\n"),
            Reply::Cut => return,
        };
        if output.write_all(text.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// A letter as a FETCH of its Message-ID and size answers it.
fn named(uid: u32, message_id: &str) -> String {
    let header = format!("Message-ID: <{message_id}>\r\n\r\n");
    format!(
        "* {uid} FETCH (UID {uid} FLAGS () RFC822.SIZE 42 BODY[HEADER.FIELDS (MESSAGE-ID)] {{{}}}\r\n{header})\r\n",
        header.len()
    )
}

fn body(uid: u32) -> String {
    let raw = raw(uid);
    format!("* {uid} FETCH (UID {uid} BODY[] {{{}}}\r\n{raw})\r\n", raw.len())
}

fn raw(uid: u32) -> String {
    format!("Subject: Letter {uid}\r\n\r\nText {uid}.\r\n")
}

/// A cache that holds the letters `uids` of INBOX, under the number the server gives it.
fn cache(uids: &[u32]) -> (Store, Vec<(i64, u32)>) {
    let store = Store::open_in_memory().unwrap();
    let folder = |name: &str, role| Folder {
        name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: Some(role),
        selectable: true,
        hidden: false,
    };
    store
        .replace_folders(
            ACCOUNT,
            &[folder(INBOX, FolderRole::Inbox), folder(ARCHIVE, FolderRole::Archive)],
        )
        .unwrap();
    store
        .set_folder_state(ACCOUNT, INBOX, VALIDITY, uids.iter().copied().max().unwrap_or(0))
        .unwrap();
    let rows = uids
        .iter()
        .map(|&uid| {
            let summary = Summary {
                message_id: Some(format!("{uid}@x")),
                ..Default::default()
            };
            let letter = NewMessage {
                uid,
                summary: &summary,
                fallback_date: 1,
                size: 42,
                flags: Default::default(),
                keywords: Vec::new(),
            };
            (store.insert_message(ACCOUNT, INBOX, &letter).unwrap(), uid)
        })
        .collect();
    (store, rows)
}

fn is_refusal(e: &Error) -> bool {
    matches!(e.tag(), "imap-refused" | "imap-not-accepted")
}

const REMOVING: &[&str] = &["UID STORE", "STORE", "UID EXPUNGE", "EXPUNGE"];

#[tokio::test]
async fn a_resumed_move_removes_nothing_when_the_originals_cannot_be_read() {
    let mut server = Server::start("UIDPLUS", |command| match command {
        _ if command.starts_with("UID FETCH ") => no(),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 1 2\r\n".into()),
        _ => ok(),
    })
    .await;
    let result = imap::resume_move(&mut server.conn, INBOX, Some(VALIDITY), &[1, 2], ARCHIVE).await;

    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(server.sent(REMOVING), [""; 0]);
    assert_eq!(server.sent(&["UID COPY"]), [""; 0]);
}

/// A server whose Archive holds the copy of letter 1, and whose INBOX answers a FETCH of the
/// letters 1 and 2 with the first alone. `second` is whether letter 2 is still there, marked deleted.
async fn one_of_two(second: bool) -> Server {
    Server::start("UIDPLUS", move |command| match command {
        _ if command.starts_with("UID FETCH 1:2 ") => Reply::Ok(named(1, "1@x")),
        _ if command.starts_with("UID FETCH 9 ") => Reply::Ok(named(9, "1@x")),
        _ if command.starts_with("UID SEARCH HEADER ") => Reply::Ok("* SEARCH 9\r\n".into()),
        _ if command.starts_with("UID SEARCH UID 2") && second && !command.contains("UNDELETED") => {
            Reply::Ok("* SEARCH 2\r\n".into())
        }
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH\r\n".into()),
        _ => ok(),
    })
    .await
}

#[tokio::test]
async fn a_resumed_move_removes_nothing_when_a_live_original_is_left_out_of_the_answer() {
    let mut server = one_of_two(true).await;
    let result = imap::resume_move(&mut server.conn, INBOX, Some(VALIDITY), &[1, 2], ARCHIVE).await;

    assert!(matches!(result, Err(Error::Protocol(_))), "{result:?}");
    assert_eq!(server.sent(REMOVING), [""; 0]);
    assert_eq!(server.sent(&["UID COPY"]), [""; 0]);
}

#[tokio::test]
async fn a_resumed_move_goes_on_past_an_original_that_is_gone() {
    let mut server = one_of_two(false).await;
    imap::resume_move(&mut server.conn, INBOX, Some(VALIDITY), &[1, 2], ARCHIVE)
        .await
        .unwrap();

    assert_eq!(
        server.sent(REMOVING),
        ["UID STORE 1 +FLAGS.SILENT (\\Deleted)", "UID EXPUNGE 1"]
    );
    assert_eq!(server.sent(&["UID COPY"]), [""; 0]);
}

#[tokio::test]
async fn a_resumed_move_copies_a_letter_once_though_its_flags_come_unasked() {
    let mut server = Server::start("UIDPLUS", |command| match command {
        _ if command.starts_with("UID FETCH 1 ") => {
            Reply::Ok(format!("* 1 FETCH (UID 1 FLAGS (\\Seen))\r\n{}", named(1, "1@x")))
        }
        _ if command.starts_with("UID FETCH 9 ") => Reply::Ok(named(9, "1@x")),
        _ if command.starts_with("UID SEARCH HEADER ") => Reply::Ok("* SEARCH 9\r\n".into()),
        _ => ok(),
    })
    .await;
    imap::resume_move(&mut server.conn, INBOX, Some(VALIDITY), &[1], ARCHIVE)
        .await
        .unwrap();
    assert_eq!(server.sent(&["UID COPY"]), [""; 0]);
}

/// Looked for in its own folder, a letter is its own copy, and the removal would wipe the only one.
#[tokio::test]
async fn a_move_into_its_own_folder_leaves_the_letter_alone() {
    for caps in ["UIDPLUS", "", "MOVE"] {
        for to in [INBOX, "Inbox"] {
            let mut server = Server::start(caps, |command| match command {
                _ if command.starts_with("UID FETCH 1 ") => Reply::Ok(named(1, "1@x")),
                _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 1\r\n".into()),
                _ => ok(),
            })
            .await;
            let uids = [1];
            let moved = imap::move_messages(&mut server.conn, INBOX, Some(VALIDITY), &uids, to).await;
            assert_eq!(moved.unwrap(), [(0, 0); 0]);
            let moved = imap::resume_move(&mut server.conn, INBOX, Some(VALIDITY), &uids, to).await;
            assert_eq!(moved.unwrap(), [(0, 0); 0]);
            assert_eq!(server.sent(REMOVING), [""; 0], "{caps} {to}");
            assert_eq!(server.sent(&["UID COPY", "UID MOVE"]), [""; 0], "{caps} {to}");

            let Server { conn, commands } = server;
            let mut conn = mail::Conn::Imap(conn);
            let (store, rows) = cache(&uids);
            // A label to carry makes a move look for the letter in the target.
            label(&mut conn, &store, true).await.unwrap();
            commands.lock().unwrap().clear();
            let moved = mail::move_messages(&mut conn, &store, ACCOUNT, INBOX, VALIDITY, &uids, to).await;
            assert_eq!(moved.unwrap(), [(0, 0); 0]);
            let moved = mail::resume_move(&mut conn, &store, ACCOUNT, INBOX, VALIDITY, &uids, to).await;
            assert_eq!(moved.unwrap(), [(0, 0); 0]);
            for retry in [false, true] {
                let moved = mail::move_by_message_id(&mut conn, &store, ACCOUNT, &by_id(to, false), retry).await;
                assert_eq!(moved.unwrap(), (1, Vec::new()), "found, and where it has to be");
            }

            assert_eq!(sent(&commands, REMOVING), [""; 0], "{caps} {to}");
            assert_eq!(sent(&commands, &["UID COPY", "UID MOVE"]), [""; 0], "{caps} {to}");
            assert_eq!(store.get(rows[0].0).unwrap().unwrap().uid, 1);
        }
    }
}

#[tokio::test]
async fn a_refused_flag_is_an_error() {
    for words in ["NO [NOPERM] no", "BAD no"] {
        let mut server = Server::start("", move |command| match command {
            _ if command.starts_with("UID STORE ") => Reply::Refused(String::new(), words),
            _ => ok(),
        })
        .await;
        let change = FlagChange::Seen(true);
        let result = imap::set_flag(&mut server.conn, INBOX, Some(VALIDITY), &[1], change).await;
        assert!(result.as_ref().is_err_and(is_refusal), "{words}: {result:?}");
    }
}

#[tokio::test]
async fn a_refused_keyword_is_an_error_of_the_protocol_layer() {
    let mut server = Server::start("", |command| match command {
        _ if command.starts_with("UID STORE ") => no(),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 1\r\n".into()),
        _ => ok(),
    })
    .await;
    let keywords = [KEYWORD.to_owned()];
    let result = imap::set_keywords(&mut server.conn, INBOX, Some(VALIDITY), &[1], &keywords, &keywords).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(
        server.sent(&["UID STORE"]),
        [
            "UID STORE 1 +FLAGS.SILENT (Invoices)",
            "UID STORE 1 -FLAGS.SILENT (Invoices)"
        ]
    );
    let result = imap::strip_keyword(&mut server.conn, INBOX, KEYWORD).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
}

#[tokio::test]
async fn a_refused_deleted_mark_stops_the_removal() {
    for caps in ["UIDPLUS", ""] {
        let mut server = Server::start(caps, |command| match command {
            _ if command.starts_with("UID STORE ") => no(),
            _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH\r\n".into()),
            _ => ok(),
        })
        .await;
        let result = imap::delete_permanently(&mut server.conn, INBOX, Some(VALIDITY), &[1]).await;
        assert!(result.as_ref().is_err_and(is_refusal), "{caps}: {result:?}");
        assert_eq!(server.sent(&["UID EXPUNGE", "EXPUNGE"]), [""; 0], "{caps}");
    }
}

#[tokio::test]
async fn a_refused_uid_expunge_is_an_error_and_takes_the_mark_off() {
    let mut server = Server::start("UIDPLUS", |command| match command {
        _ if command.starts_with("UID EXPUNGE ") => no(),
        _ => ok(),
    })
    .await;
    let result = imap::delete_permanently(&mut server.conn, INBOX, Some(VALIDITY), &[1]).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(
        server.sent(REMOVING),
        [
            "UID STORE 1 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 1",
            "UID STORE 1 -FLAGS.SILENT (\\Deleted)"
        ]
    );
}

#[tokio::test]
async fn a_refused_expunge_is_an_error_and_puts_every_mark_back() {
    let mut server = Server::start("", |command| match command {
        "EXPUNGE" => no(),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 5\r\n".into()),
        _ => ok(),
    })
    .await;
    let result = imap::delete_permanently(&mut server.conn, INBOX, Some(VALIDITY), &[1]).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(
        server.sent(REMOVING),
        [
            "UID STORE 1 +FLAGS.SILENT (\\Deleted)",
            "UID STORE 5 -FLAGS.SILENT (\\Deleted)",
            "EXPUNGE",
            "UID STORE 5 +FLAGS.SILENT (\\Deleted)",
            "UID STORE 1 -FLAGS.SILENT (\\Deleted)"
        ]
    );
}

/// The marks of others cannot be cleared: a plain EXPUNGE would wipe them too.
#[tokio::test]
async fn the_marks_of_others_that_stay_stop_the_expunge() {
    let mut server = Server::start("", |command| match command {
        "UID STORE 5 -FLAGS.SILENT (\\Deleted)" => no(),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 5\r\n".into()),
        _ => ok(),
    })
    .await;
    let result = imap::delete_permanently(&mut server.conn, INBOX, Some(VALIDITY), &[1]).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(server.sent(&["EXPUNGE"]), [""; 0]);
}

/// A server without MOVE that refuses the removal after the COPY: the letter 1 is in INBOX, and in
/// Archive as 9 once it was copied.
async fn copying_server() -> Server {
    let mut copied = false;
    Server::start("UIDPLUS", move |command| match command {
        _ if command.starts_with("UID COPY ") => {
            copied = true;
            ok()
        }
        _ if command.contains("\\Seen") => no(),
        _ if command.starts_with("UID EXPUNGE ") => Reply::Refused(String::new(), "NO [UNAVAILABLE] refused"),
        _ if command.starts_with("UID FETCH 1 ") => Reply::Ok(named(1, "1@x")),
        _ if command.starts_with("UID FETCH 9 ") => Reply::Ok(named(9, "1@x")),
        _ if command.starts_with("UID SEARCH HEADER ") && copied => Reply::Ok("* SEARCH 9\r\n".into()),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH\r\n".into()),
        _ => ok(),
    })
    .await
}

#[tokio::test]
async fn a_move_whose_removal_was_refused_is_not_copied_again() {
    let mut server = copying_server().await;
    let result = imap::move_messages(&mut server.conn, INBOX, Some(VALIDITY), &[1], ARCHIVE).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    let result = imap::resume_move(&mut server.conn, INBOX, Some(VALIDITY), &[1], ARCHIVE).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(server.sent(&["UID COPY"]).len(), 1);
}

fn by_id(to: &str, unseen: bool) -> Move {
    Move {
        from: INBOX.into(),
        message_ids: vec!["1@x".into()],
        to: to.into(),
        unseen,
    }
}

/// The return of a snoozed letter is tried again every round.
#[tokio::test]
async fn a_move_by_message_id_tried_again_does_not_copy_again() {
    let Server { conn, commands } = copying_server().await;
    let mut conn = mail::Conn::Imap(conn);
    let (store, _) = cache(&[1]);
    for retry in [false, true, true] {
        let result = mail::move_by_message_id(&mut conn, &store, ACCOUNT, &by_id(ARCHIVE, true), retry).await;
        assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    }
    assert_eq!(sent(&commands, &["UID COPY"]).len(), 1, "{commands:?}");
}

/// The namesake may be another letter.
#[tokio::test]
async fn the_first_try_of_a_move_by_message_id_copies_past_a_namesake_in_the_target() {
    let Server { conn, commands } = Server::start("UIDPLUS", |command| match command {
        _ if command.starts_with("UID FETCH 1 ") => Reply::Ok(named(1, "1@x")),
        _ if command.starts_with("UID FETCH 9 ") => Reply::Ok(named(9, "1@x")),
        _ if command.starts_with("UID SEARCH HEADER ") => Reply::Ok("* SEARCH 9\r\n".into()),
        _ => ok(),
    })
    .await;
    let mut conn = mail::Conn::Imap(conn);
    let (store, _) = cache(&[1]);
    let (moved, _) = mail::move_by_message_id(&mut conn, &store, ACCOUNT, &by_id(ARCHIVE, false), false)
        .await
        .unwrap();
    assert_eq!(moved, 1);
    assert_eq!(sent(&commands, &["UID COPY"]), ["UID COPY 1 \"Archive\""]);
    assert_eq!(
        sent(&commands, REMOVING),
        ["UID STORE 1 +FLAGS.SILENT (\\Deleted)", "UID EXPUNGE 1"]
    );
}

#[tokio::test]
async fn a_folder_that_keeps_no_read_mark_still_lets_a_letter_go() {
    let Server { conn, commands } = Server::start("MOVE", |command| match command {
        _ if command.starts_with("UID STORE ") => no(),
        _ => ok(),
    })
    .await;
    let mut conn = mail::Conn::Imap(conn);
    let (store, _) = cache(&[1]);
    let (moved, _) = mail::move_by_message_id(&mut conn, &store, ACCOUNT, &by_id(ARCHIVE, true), false)
        .await
        .unwrap();
    assert_eq!(moved, 1);
    assert_eq!(sent(&commands, &["UID MOVE"]).len(), 1);
}

/// One letter of INBOX, whose headers can be read and whose preview is answered by `preview`.
async fn previewed(preview: impl Fn(&str) -> Option<Reply> + Send + 'static) -> Server {
    Server::start("", move |command| match preview(command) {
        Some(reply) => reply,
        None if command.contains("BODY.PEEK[HEADER]") => {
            let header = "Subject: Letter\r\n\r\n";
            let letter = |uid: u32| {
                format!(
                    "* {uid} FETCH (UID {uid} FLAGS () RFC822.SIZE 42 INTERNALDATE \"01-Nov-2026 00:00:00 +0000\" BODY[HEADER] {{{}}}\r\n{header})\r\n",
                    header.len()
                )
            };
            Reply::Ok(letter(1) + &letter(2))
        }
        None if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 1 2\r\n".into()),
        None => ok(),
    })
    .await
}

fn structure(uid: u32) -> String {
    format!("* {uid} FETCH (UID {uid} BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 5 1))\r\n")
}

async fn snippets(server: &mut Server) -> Vec<String> {
    let (store, _) = cache(&[]);
    let report = sync::sync_folder(&mut server.conn, &store, ACCOUNT, INBOX, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(report.added, 2);
    assert!(!server.conn.broken, "a refusal leaves the connection in step");
    [1, 2]
        .map(|uid| store.find_by_uid(ACCOUNT, INBOX, uid).unwrap().unwrap().snippet)
        .to_vec()
}

#[tokio::test]
async fn refused_previews_do_not_cost_the_headers() {
    for words in ["NO refused", "BAD refused", "NO [UNAVAILABLE] refused"] {
        for refused in ["BODYSTRUCTURE", "BODY.PEEK[TEXT]"] {
            let mut server = previewed(move |command| match command {
                _ if command.contains(refused) => Some(Reply::Refused(String::new(), words)),
                _ if command.contains("BODYSTRUCTURE") => Some(Reply::Ok(structure(1) + &structure(2))),
                _ => None,
            })
            .await;
            assert_eq!(snippets(&mut server).await, ["", ""], "{words} {refused}");
        }
    }
}

#[tokio::test]
async fn the_previews_that_came_before_a_refusal_are_kept() {
    let mut server = previewed(|command| match command {
        _ if command.contains("BODYSTRUCTURE") => Some(Reply::Refused(structure(1), "NO refused")),
        _ if command.contains("BODY.PEEK[TEXT]") => Some(Reply::Refused(
            "* 1 FETCH (UID 1 BODY[TEXT]<0> {5}\r\nHello)\r\n".into(),
            "NO refused",
        )),
        _ => None,
    })
    .await;
    assert_eq!(snippets(&mut server).await, ["Hello", ""]);
}

#[tokio::test]
async fn a_refused_letter_is_not_a_letter_that_is_gone() {
    let mut server = Server::start("", |command| match command {
        _ if command.starts_with("UID FETCH ") => no(),
        _ => ok(),
    })
    .await;
    let result = imap::fetch_raw(&mut server.conn, INBOX, 1).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    let result = imap::fetch_raw_many(&mut server.conn, INBOX, &[1, 2]).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
}

#[tokio::test]
async fn the_letters_that_came_before_a_refusal_are_kept() {
    let mut server = Server::start("", |command| match command {
        _ if command.starts_with("UID FETCH ") => Reply::Refused(body(1), "NO refused"),
        _ => ok(),
    })
    .await;
    let bodies = imap::fetch_raw_many(&mut server.conn, INBOX, &[1, 2]).await.unwrap();
    assert_eq!(bodies, [(1, raw(1).into_bytes())]);
}

/// Downloads the letters from 1 to `count` off a server that ends any FETCH naming a letter of `bad`
/// with `end`; `delivers` is whether it sends the others of the set first.
async fn download(
    count: u32,
    bad: &'static [u32],
    delivers: bool,
    end: &'static str,
) -> (mail::Prefetched, Vec<u32>, Vec<String>) {
    let Server { conn, commands } = Server::start("", move |command| {
        let Some(rest) = command.strip_prefix("UID FETCH ") else {
            return ok();
        };
        let set = rest.split(' ').next().unwrap();
        let (from, to) = set.split_once(':').unwrap_or((set, set));
        let asked: Vec<u32> = (from.parse().unwrap()..=to.parse().unwrap()).collect();
        let sent: String = asked.iter().filter(|u| !bad.contains(u)).map(|u| body(*u)).collect();
        match asked.iter().any(|u| bad.contains(u)) {
            true => Reply::Refused(if delivers { sent } else { String::new() }, end),
            false => Reply::Ok(sent),
        }
    })
    .await;
    let mut conn = mail::Conn::Imap(conn);
    let uids: Vec<u32> = (1..=count).collect();
    let (store, rows) = cache(&uids);
    let result = mail::prefetch_bodies(&mut conn, &store, INBOX, &rows).await.unwrap();
    let saved = rows
        .iter()
        .filter(|(id, _)| store.body(*id).unwrap().is_some())
        .map(|(_, uid)| *uid)
        .collect();
    (result, saved, sent(&commands, &["UID FETCH"]))
}

const LASTING: &str = "NO some could not be fetched";

#[tokio::test]
async fn one_letter_the_server_cannot_give_does_not_stop_the_offline_download() {
    let refused_for_now = ["NO [UNAVAILABLE] later", "NO [INUSE] busy", "NO [THROTTLED] slow down"];
    for end in [LASTING, "BAD no"].into_iter().chain(refused_for_now) {
        for delivers in [true, false] {
            let (got, saved, _) = download(3, &[2], delivers, end).await;
            assert!(got.refusal.is_none(), "{delivers} {end}: {got:?}");
            assert_eq!((got.saved.len(), &saved[..]), (2, &[1, 3][..]), "{delivers} {end}");
        }
    }
    let (got, saved, _) = download(3, &[2], true, "OK done").await;
    assert!(got.refusal.is_none(), "{got:?}");
    assert_eq!((got.saved.len(), &saved[..]), (2, &[1, 3][..]));
}

#[tokio::test]
async fn an_offline_download_refused_every_letter_says_so() {
    let (got, saved, fetches) = download(3, &[1, 2, 3], true, LASTING).await;
    assert!(got.refusal.as_ref().is_some_and(is_refusal), "{got:?}");
    assert_eq!(saved, [0; 0]);
    assert_eq!(fetches.len(), 4, "one for all and one for each: {fetches:?}");
}

#[tokio::test]
async fn an_offline_download_stops_at_several_refusals_in_a_row() {
    let (got, saved, fetches) = download(12, &[2, 3, 5, 6, 7, 8, 9], false, "NO [UNAVAILABLE] later").await;
    assert!(got.refusal.as_ref().is_some_and(is_refusal), "{got:?}");
    assert_eq!((got.saved.len(), &saved[..]), (2, &[1, 4][..]));
    assert_eq!(fetches.len(), 1 + 9, "{fetches:?}");
    assert_eq!(
        got.unasked.len(),
        3,
        "the letters from 10 to 12 wait for the next batch"
    );
}

/// A server that answers FLAGS without the keyword, and a STORE of it with `store`.
async fn keywordless(store: impl Fn(&str) -> Reply + Send + 'static) -> Server {
    Server::start("", move |command| match command {
        _ if command.starts_with("UID STORE ") => store(command),
        _ if command.ends_with("(UID FLAGS)") => Reply::Ok("* 1 FETCH (UID 1 FLAGS ())\r\n".into()),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH 1\r\n".into()),
        _ => ok(),
    })
    .await
}

async fn label(conn: &mut mail::Conn, store: &Store, on: bool) -> Result<(), Error> {
    let label = [Label {
        name: KEYWORD.into(),
        keyword: KEYWORD.into(),
        color: String::new(),
        stripping: false,
    }];
    let (add, remove): (&[Label], &[Label]) = if on { (&label, &[]) } else { (&[], &label) };
    let change = mail::LabelChange { add, remove };
    mail::set_labels(conn, store, ACCOUNT, INBOX, VALIDITY, &[1], change).await
}

#[tokio::test]
async fn a_label_the_server_refuses_is_kept_here() {
    for words in ["NO refused", "BAD refused"] {
        let server = keywordless(move |_| Reply::Refused(String::new(), words)).await;
        let mut conn = mail::Conn::Imap(server.conn);
        let (store, rows) = cache(&[1]);
        let keywords = || store.get(rows[0].0).unwrap().unwrap().keywords;

        label(&mut conn, &store, true).await.unwrap();
        assert_eq!(keywords(), [KEYWORD]);
        mail::sync_folder(&mut conn, &store, ACCOUNT, INBOX, SyncOptions::default())
            .await
            .unwrap();
        assert_eq!(keywords(), [KEYWORD], "the next sync does not lose it");
        label(&mut conn, &store, false).await.unwrap();
        assert_eq!(keywords(), [""; 0]);
    }
}

/// The label would come back with the next sync.
#[tokio::test]
async fn a_refused_removal_of_a_label_the_server_holds_is_an_error() {
    for put_here in [true, false] {
        // The server may spell a keyword in its own case.
        let mut conn = mail::Conn::Imap(
            Server::start("", |command| match command {
                _ if command.contains(" -FLAGS") => no(),
                _ if command.starts_with("UID FETCH 1 ") => {
                    Reply::Ok("* 1 FETCH (UID 1 FLAGS (\\Seen invoices))\r\n".into())
                }
                _ => ok(),
            })
            .await
            .conn,
        );
        let (store, rows) = cache(&[1]);
        if put_here {
            label(&mut conn, &store, true).await.unwrap();
        } else {
            let keyword = vec![KEYWORD.to_owned()];
            store.update_keywords(ACCOUNT, INBOX, &[(1, keyword)]).unwrap();
        }
        let result = label(&mut conn, &store, false).await;
        assert!(result.as_ref().is_err_and(is_refusal), "{put_here}: {result:?}");
        assert_eq!(store.get(rows[0].0).unwrap().unwrap().keywords, [KEYWORD], "{put_here}");
    }
}

#[tokio::test]
async fn a_refused_removal_of_a_label_the_server_does_not_hold_is_done_here() {
    let server = Server::start("", |command| match command {
        _ if command.contains(" -FLAGS") => no(),
        // The label of a letter not asked about comes unasked.
        _ if command.starts_with("UID FETCH 1 ") => {
            Reply::Ok("* 1 FETCH (UID 1 FLAGS (Other))\r\n* 2 FETCH (UID 2 FLAGS (Invoices))\r\n".into())
        }
        _ => ok(),
    })
    .await;
    let mut conn = mail::Conn::Imap(server.conn);
    let (store, rows) = cache(&[1]);
    let keyword = vec![KEYWORD.to_owned()];
    store.update_keywords(ACCOUNT, INBOX, &[(1, keyword)]).unwrap();
    label(&mut conn, &store, false).await.unwrap();
    assert_eq!(store.get(rows[0].0).unwrap().unwrap().keywords, [""; 0]);
}

#[tokio::test]
async fn a_refused_label_does_not_fail_the_removal_of_another() {
    let server = keywordless(|command| match command.contains(" +FLAGS") {
        true => no(),
        false => ok(),
    })
    .await;
    let mut conn = mail::Conn::Imap(server.conn);
    let (store, rows) = cache(&[1]);
    let keyword = vec![KEYWORD.to_owned()];
    store.update_keywords(ACCOUNT, INBOX, &[(1, keyword)]).unwrap();
    let named = |keyword: &str| Label {
        name: keyword.into(),
        keyword: keyword.into(),
        color: String::new(),
        stripping: false,
    };
    let change = mail::LabelChange {
        add: &[named("Urgent")],
        remove: &[named(KEYWORD)],
    };
    mail::set_labels(&mut conn, &store, ACCOUNT, INBOX, VALIDITY, &[1], change)
        .await
        .unwrap();
    assert_eq!(store.get(rows[0].0).unwrap().unwrap().keywords, ["Urgent"]);
}

/// The next sync believes such a folder and would take the label off without a word.
#[tokio::test]
async fn a_label_refused_in_a_folder_proven_to_keep_labels_is_an_error() {
    let server = keywordless(|_| no()).await;
    let mut conn = mail::Conn::Imap(server.conn);
    let (store, rows) = cache(&[1]);
    store
        .set_label_check(ACCOUNT, INBOX, Some(LabelCheck::Saves), 1)
        .unwrap();
    let result = label(&mut conn, &store, true).await;
    assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
    assert_eq!(store.get(rows[0].0).unwrap().unwrap().keywords, [""; 0]);
}

#[tokio::test]
async fn a_label_cut_by_a_dead_link_is_an_error() {
    let server = keywordless(|_| Reply::Cut).await;
    let mut conn = mail::Conn::Imap(server.conn);
    let (store, rows) = cache(&[1]);
    let result = label(&mut conn, &store, true).await;
    assert!(matches!(result, Err(Error::Closed)), "{result:?}");
    assert_eq!(store.get(rows[0].0).unwrap().unwrap().keywords, [""; 0]);
}

async fn checked(
    permanent: &'static str,
    store: impl Fn() -> Reply + Send + 'static,
) -> (Result<LabelCheck, Error>, Vec<String>) {
    let mut server = Server::start("UIDPLUS", move |command| match command {
        "SELECT \"INBOX\"" => Reply::Ok(format!("* OK [PERMANENTFLAGS ({permanent})] ok\r\n")),
        _ if command.starts_with("UID STORE ") && command.contains(KEYWORD) => store(),
        _ if command.starts_with("UID FETCH ") => Reply::Ok("* 1 FETCH (UID 7 FLAGS (\\Seen))\r\n".into()),
        _ if command.starts_with("UID SEARCH ") => Reply::Ok("* SEARCH\r\n".into()),
        _ => ok(),
    })
    .await;
    let check = imap::check_labels(&mut server.conn, INBOX, KEYWORD, "depesha-test-1@depesha.local", "Test").await;
    (check, server.sent(REMOVING))
}

#[tokio::test]
async fn a_refused_keyword_is_the_answer_of_the_label_check() {
    for (permanent, answer) in [
        ("\\Seen", LabelCheck::NotSaves),
        ("\\Seen \\*", LabelCheck::ClaimedButLost),
    ] {
        let (check, removing) = checked(permanent, no).await;
        assert_eq!(check.unwrap(), answer);
        assert_eq!(removing.last().unwrap(), "UID EXPUNGE 7", "the test letter goes");
    }
    let (check, _) = checked("\\Seen", || Reply::Cut).await;
    assert!(matches!(check, Err(Error::Closed)), "{check:?}");
}

#[tokio::test]
async fn a_link_cut_in_the_middle_of_a_command_is_a_closed_connection() {
    let cut = || {
        Server::start("UIDPLUS", |command| match command {
            _ if command.starts_with("UID STORE ") || command.starts_with("UID FETCH ") => Reply::Cut,
            _ => ok(),
        })
    };
    let closed = |result: Result<(), Error>| assert!(matches!(result, Err(Error::Closed)), "{result:?}");
    let mut server = cut().await;
    closed(imap::set_flag(&mut server.conn, INBOX, Some(VALIDITY), &[1], FlagChange::Flagged(true)).await);
    let mut server = cut().await;
    closed(imap::delete_permanently(&mut server.conn, INBOX, Some(VALIDITY), &[1]).await);
    let mut server = cut().await;
    closed(imap::fetch_raw(&mut server.conn, INBOX, 1).await.map(drop));
    let mut server = cut().await;
    closed(imap::fetch_raw_many(&mut server.conn, INBOX, &[1, 2]).await.map(drop));
}
