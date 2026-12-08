//! A letter the server does not give must not stop its folder, and must not be lost: fake IMAP
//! servers that refuse, leave out or garble some letters.

#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use depesha_core::account::{Credentials, Security, ServerConfig};
use depesha_core::domain::{Folder, FolderRole};
use depesha_core::imap::{self, Conn};
use depesha_core::store::Store;
use depesha_core::sync::{self, FolderSync, SyncOptions};
use depesha_core::{Error, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ACCOUNT: &str = "test";
const INBOX: &str = "INBOX";

/// What the server does with a FETCH that names the letter.
#[derive(Clone, Copy)]
enum Bad {
    /// Ends it with this, the other letters of the set not sent.
    Refuse(&'static str),
    /// The same, the other letters sent first.
    RefuseLast(&'static str),
    Omit,
    /// Leaves it out unless it is asked for alone.
    OmitInBatch,
    /// An answer the parser cannot read.
    Garble,
    /// The connection closes in the middle of the letter.
    Cut,
}

struct Mailbox {
    validity: u32,
    uids: Vec<u32>,
    uid_next: u32,
    modseq: u64,
    bad: BTreeMap<u32, Bad>,
    /// Letters whose preview the parser cannot read.
    bad_preview: Option<u32>,
    log: Vec<String>,
}

impl Mailbox {
    fn add(&mut self) -> u32 {
        let uid = self.uid_next;
        self.uids.push(uid);
        self.uid_next += 1;
        self.modseq += 1;
        uid
    }

    fn expunge(&mut self, uid: u32) {
        self.uids.retain(|u| *u != uid);
        self.modseq += 1;
    }

    fn within(&self, set: &str) -> Vec<u32> {
        let num = |s: &str| match s {
            "*" => self.uids.last().copied().unwrap_or(0),
            s => s.parse().unwrap(),
        };
        let ranges: Vec<_> = set
            .split(',')
            .map(|part| part.split_once(':').unwrap_or((part, part)))
            .map(|(a, b)| (num(a).min(num(b)), num(a).max(num(b))))
            .collect();
        let named = |u: &u32| ranges.iter().any(|(a, b)| (a..=b).contains(&u));
        self.uids.iter().copied().filter(named).collect()
    }

    /// The untagged lines and the tagged end, or none when the connection closes after them.
    fn answer(&mut self, command: &str) -> (String, Option<&'static str>) {
        let done = |lines: String| (lines, Some("OK done"));
        if command == "CAPABILITY" {
            return done("* CAPABILITY IMAP4rev1 CONDSTORE\r\n".into());
        }
        if command.starts_with("SELECT ") || command.starts_with("EXAMINE ") {
            return done(format!(
                "* FLAGS (\\Seen)\r\n* {} EXISTS\r\n* OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n\
                 * OK [HIGHESTMODSEQ {}] ok\r\n",
                self.uids.len(),
                self.validity,
                self.uid_next,
                self.modseq
            ));
        }
        if let Some(query) = command.strip_prefix("UID SEARCH UID ") {
            let found = self.within(query.split(' ').next().unwrap());
            let found: Vec<String> = found.iter().map(u32::to_string).collect();
            return done(format!("* SEARCH {}\r\n", found.join(" ")));
        }
        let Some((set, items)) = command.strip_prefix("UID FETCH ").and_then(|c| c.split_once(' ')) else {
            return done(String::new());
        };
        let uids = self.within(set);
        if items.contains("BODYSTRUCTURE") {
            return done(match self.bad_preview {
                Some(uid) if uids.contains(&uid) => format!("* {uid} FETCH (UID {uid} BODYSTRUCTURE!)\r\n"),
                _ => String::new(),
            });
        }
        if items.contains("CHANGEDSINCE") {
            return done(String::new());
        }
        if !items.contains("BODY.PEEK[HEADER]") {
            return done(
                uids.iter()
                    .map(|u| format!("* {u} FETCH (UID {u} FLAGS ())\r\n"))
                    .collect(),
            );
        }
        let mut out = String::new();
        let mut end = "OK done";
        let alone = uids.len() == 1;
        for uid in uids {
            match self.bad.get(&uid) {
                None => out += &letter(uid),
                Some(Bad::OmitInBatch) if alone => out += &letter(uid),
                Some(Bad::Refuse(words)) => return (String::new(), Some(words)),
                Some(Bad::RefuseLast(words)) => end = words,
                Some(Bad::Omit | Bad::OmitInBatch) => {}
                Some(Bad::Garble) => out += &format!("* {uid} FETCH (UID {uid} BODY[HEADER]!)\r\n"),
                Some(Bad::Cut) => {
                    return (
                        out + &format!("* {uid} FETCH (UID {uid} BODY[HEADER] {{9}}\r\nSub"),
                        None,
                    );
                }
            }
        }
        (out, Some(end))
    }
}

fn letter(uid: u32) -> String {
    let header = format!("Subject: Letter {uid}\r\nMessage-ID: <{uid}@x>\r\n\r\n");
    format!(
        "* {uid} FETCH (UID {uid} FLAGS () RFC822.SIZE 42 INTERNALDATE \"01-Nov-2026 00:00:00 +0000\" \
         BODY[HEADER] {{{}}}\r\n{header})\r\n",
        header.len()
    )
}

async fn session(socket: TcpStream, mailbox: Arc<Mutex<Mailbox>>) {
    let (input, mut output) = socket.into_split();
    let mut lines = BufReader::new(input).lines();
    output.write_all(b"* OK ready\r\n").await.unwrap();
    while let Ok(Some(line)) = lines.next_line().await {
        let (tag, command) = line.split_once(' ').unwrap();
        let (out, end) = {
            let mut mailbox = mailbox.lock().unwrap();
            mailbox.log.push(command.to_owned());
            mailbox.answer(command)
        };
        let text = match end {
            Some(end) => format!("{out}{tag} {end}\r\n"),
            None => out,
        };
        if output.write_all(text.as_bytes()).await.is_err() || end.is_none() {
            return;
        }
    }
}

struct Fixture {
    mailbox: Arc<Mutex<Mailbox>>,
    port: u16,
    store: Store,
}

impl Fixture {
    /// A mailbox of the letters 1 to `count`, an empty cache.
    async fn new(count: u32, bad: &[(u32, Bad)]) -> Self {
        let mailbox = Arc::new(Mutex::new(Mailbox {
            validity: 7,
            uids: (1..=count).collect(),
            uid_next: count + 1,
            modseq: 1,
            bad: bad.iter().copied().collect(),
            bad_preview: None,
            log: Vec::new(),
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = mailbox.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(session(socket, shared.clone()));
            }
        });
        let store = Store::open_in_memory().unwrap();
        let inbox = Folder {
            name: INBOX.into(),
            display_name: INBOX.into(),
            delimiter: Some("/".into()),
            role: Some(FolderRole::Inbox),
            selectable: true,
            hidden: false,
        };
        store.replace_folders(ACCOUNT, &[inbox]).unwrap();
        Self { mailbox, port, store }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Mailbox) -> T) -> T {
        f(&mut self.mailbox.lock().unwrap())
    }

    async fn connect(&self) -> Conn {
        let config = ServerConfig::new("127.0.0.1", self.port, Security::Plain);
        let conn = imap::connect(&config, &Credentials::new("user", "test")).await.unwrap();
        self.with(|m| m.log.clear());
        conn
    }

    /// One pass over a connection of its own, and whether the pass broke that connection.
    async fn pass(&self) -> (Result<FolderSync>, bool) {
        let mut conn = self.connect().await;
        let report = sync::sync_folder(&mut conn, &self.store, ACCOUNT, INBOX, SyncOptions::default()).await;
        (report, conn.broken)
    }

    async fn synced(&self) -> FolderSync {
        self.pass().await.0.unwrap()
    }

    fn cached(&self) -> Vec<u32> {
        let mut uids = self.store.known_uids(ACCOUNT, INBOX).unwrap();
        uids.sort_unstable();
        uids
    }

    fn missed(&self) -> Vec<u32> {
        self.store.missed_letters(ACCOUNT, INBOX).unwrap()
    }

    fn last_uid(&self) -> u32 {
        self.store.folder_state(ACCOUNT, INBOX).unwrap().1
    }

    /// The sets of the header reads of the last pass.
    fn header_fetches(&self) -> Vec<String> {
        self.with(|m| {
            m.log
                .iter()
                .filter(|c| c.contains("BODY.PEEK[HEADER]"))
                .map(|c| c.split(' ').nth(2).unwrap().to_owned())
                .collect()
        })
    }
}

fn is_refusal(e: &Error) -> bool {
    matches!(e.tag(), "imap-refused" | "imap-not-accepted")
}

#[tokio::test]
async fn a_letter_the_server_does_not_give_does_not_stop_the_folder() {
    for bad in [
        Bad::Omit,
        Bad::Refuse("NO [SERVERBUG] cannot read a letter"),
        Bad::Refuse("NO the letter is over the size limit"),
        Bad::RefuseLast("NO some letters could not be read"),
        Bad::RefuseLast("BAD no"),
    ] {
        let fx = Fixture::new(5, &[(3, bad)]).await;
        assert_eq!(fx.synced().await.added, 4);
        assert_eq!(fx.cached(), [1, 2, 4, 5]);
        assert_eq!(fx.missed(), [3]);
        assert_eq!(fx.last_uid(), 5);

        fx.with(|m| m.add());
        assert_eq!(fx.synced().await.added, 1);
        assert_eq!(fx.cached(), [1, 2, 4, 5, 6], "later mail comes");
        assert_eq!(fx.missed(), [3], "and the letter is not forgotten");
    }
}

#[tokio::test]
async fn a_lone_new_letter_the_server_does_not_give_is_asked_for_once_a_pass() {
    for bad in [Bad::Omit, Bad::Refuse("NO no")] {
        let fx = Fixture::new(1, &[(1, bad)]).await;
        assert_eq!(fx.synced().await.added, 0);
        assert_eq!(fx.missed(), [1]);
        assert_eq!(fx.header_fetches(), ["1"]);
        assert_eq!(fx.last_uid(), 1);
    }
}

#[tokio::test]
async fn a_letter_given_alone_comes_in_the_same_pass() {
    let fx = Fixture::new(3, &[(2, Bad::OmitInBatch)]).await;
    assert_eq!(fx.synced().await.added, 3);
    assert_eq!(fx.header_fetches(), ["1:3", "2"]);
    assert_eq!(fx.missed(), [0; 0]);
}

#[tokio::test]
async fn a_letter_the_server_gives_at_last_is_cached() {
    let fx = Fixture::new(5, &[(3, Bad::Omit)]).await;
    fx.synced().await;
    fx.with(|m| m.bad.clear());

    // Nothing else changed in the folder.
    assert_eq!(fx.synced().await.added, 1);
    assert_eq!(fx.cached(), [1, 2, 3, 4, 5]);
    assert_eq!(fx.missed(), [0; 0]);
    assert_eq!(fx.synced().await, FolderSync::default());
    assert_eq!(fx.with(|m| m.log.clone()), ["SELECT \"INBOX\" (CONDSTORE)"]);
}

#[tokio::test]
async fn a_letter_never_given_is_asked_for_ever_less_often() {
    let fx = Fixture::new(5, &[(3, Bad::Refuse("NO no"))]).await;
    for _ in 0..3 {
        fx.synced().await;
        assert!(fx.header_fetches().contains(&"3".to_owned()));
    }
    fx.synced().await;
    assert_eq!(fx.with(|m| m.log.clone()), ["SELECT \"INBOX\" (CONDSTORE)"]);
    assert_eq!(fx.missed(), [3]);
}

#[tokio::test]
async fn a_new_uidvalidity_forgets_the_letters_not_given() {
    let fx = Fixture::new(5, &[(3, Bad::Omit)]).await;
    fx.synced().await;
    fx.with(|m| {
        m.validity = 8;
        m.uids = vec![1, 2];
        m.bad.clear();
    });
    assert_eq!(fx.synced().await.added, 2);
    assert_eq!(fx.missed(), [0; 0]);
    assert_eq!(fx.header_fetches(), ["1:2"]);
}

#[tokio::test]
async fn a_letter_gone_from_the_server_is_asked_for_no_more() {
    for rest in [vec![1, 2], vec![]] {
        let fx = Fixture::new(3, &[(3, Bad::Refuse("NO no"))]).await;
        fx.synced().await;
        assert_eq!(fx.missed(), [3]);
        fx.with(|m| (1..=3).filter(|u| !rest.contains(u)).for_each(|u| m.expunge(u)));
        fx.synced().await;
        assert_eq!(fx.missed(), [0; 0]);
        assert_eq!(fx.cached(), rest);
    }
}

#[tokio::test]
async fn a_lost_link_is_not_a_letter_the_server_does_not_give() {
    let fx = Fixture::new(5, &[(3, Bad::Cut)]).await;
    let (result, _) = fx.pass().await;
    assert!(result.as_ref().is_err_and(Error::link_lost), "{result:?}");
    assert_eq!(fx.missed(), [0; 0]);
    assert_eq!(fx.last_uid(), 0);
    fx.with(|m| m.bad.clear());
    assert_eq!(fx.synced().await.added, 5);
}

/// The rest of the folder is read by then: its report must reach the caller, and the connection must go.
#[tokio::test]
async fn a_link_lost_over_a_second_try_does_not_cost_the_pass() {
    let fx = Fixture::new(5, &[(3, Bad::Omit)]).await;
    fx.synced().await;
    fx.with(|m| {
        m.bad.insert(3, Bad::Cut);
        m.add();
    });
    // A letter that loses the link every time is asked for ever less often too.
    for outcome in [(1, true), (0, true), (0, false)] {
        let (report, broken) = fx.pass().await;
        assert_eq!((report.unwrap().added, broken), outcome);
        assert_eq!(fx.missed(), [3]);
    }
}

#[tokio::test]
async fn a_folder_that_refuses_every_letter_gets_a_handful_of_commands() {
    let bad: Vec<_> = (1..=300).map(|u| (u, Bad::Refuse("NO no"))).collect();
    let fx = Fixture::new(300, &bad).await;
    for _ in 0..3 {
        let (result, _) = fx.pass().await;
        assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
        assert!(fx.header_fetches().len() <= 6, "{:?}", fx.header_fetches());
    }
    fx.with(|m| m.bad.clear());
    fx.synced().await;
    assert_eq!(fx.cached().len(), 300);
}

#[tokio::test]
async fn a_run_of_letters_not_given_lets_the_mail_after_it_through() {
    for bad in [Bad::Omit, Bad::Refuse("NO no")] {
        let bad: Vec<_> = (1..=12).map(|u| (u, bad)).collect();
        let fx = Fixture::new(12, &bad).await;
        fx.with(|m| m.add());
        for _ in 0..4 {
            drop(fx.pass().await);
            assert!(fx.header_fetches().len() <= 12, "{:?}", fx.header_fetches());
        }
        assert_eq!(fx.cached(), [13]);
        assert_eq!(fx.missed(), (1..=12).collect::<Vec<_>>());
        assert_eq!(fx.last_uid(), 13);
    }
}

#[tokio::test]
async fn a_server_out_of_service_is_not_asked_letter_by_letter() {
    for words in [
        "NO [UNAVAILABLE] backend error",
        "NO [INUSE] busy",
        "NO [LIMIT] slow down",
    ] {
        let fx = Fixture::new(5, &[(3, Bad::Refuse(words))]).await;
        let (result, _) = fx.pass().await;
        assert!(result.as_ref().is_err_and(is_refusal), "{result:?}");
        assert_eq!(fx.header_fetches(), ["1:5"]);
        assert_eq!(fx.missed(), [0; 0]);
        assert_eq!(fx.last_uid(), 0);
    }
}

#[tokio::test]
async fn an_answer_the_parser_refuses_is_traced_to_its_letter() {
    let fx = Fixture::new(6, &[(3, Bad::Garble)]).await;
    let (result, _) = fx.pass().await;
    assert!(result.as_ref().is_err_and(Error::link_lost), "{result:?}");
    assert_eq!(fx.cached(), [1, 2], "what came before it is kept");
    assert_eq!(fx.missed(), [3, 4, 5, 6]);

    // The letter the answer broke at is asked for after its neighbours.
    let (report, broken) = fx.pass().await;
    assert_eq!((report.unwrap().added, broken), (5, true));
    assert_eq!(fx.header_fetches(), ["4", "5", "6", "3"]);
    assert_eq!(fx.cached(), [1, 2, 4, 5, 6]);
    assert_eq!(fx.missed(), [3]);
    assert_eq!(fx.last_uid(), 6);

    fx.with(|m| m.add());
    let (report, _) = fx.pass().await;
    assert_eq!(report.unwrap().added, 1);
    let (_, broken) = fx.pass().await;
    assert!(!broken, "by now it is asked for now and then");
    assert_eq!(fx.cached(), [1, 2, 4, 5, 6, 7]);
}

#[tokio::test]
async fn a_lone_letter_the_parser_refuses_costs_one_pass() {
    let fx = Fixture::new(1, &[(1, Bad::Garble)]).await;
    assert!(fx.pass().await.0.is_err());
    assert_eq!(fx.missed(), [1]);
    fx.synced().await;
    assert_eq!(fx.last_uid(), 1);
}

#[tokio::test]
async fn older_mail_goes_on_past_a_letter_the_server_does_not_give() {
    let fx = Fixture::new(10, &[(3, Bad::Refuse("NO no"))]).await;
    let mut conn = fx.connect().await;
    let newest = SyncOptions {
        initial_limit: 2,
        ..Default::default()
    };
    sync::sync_folder(&mut conn, &fx.store, ACCOUNT, INBOX, newest)
        .await
        .unwrap();
    assert_eq!(fx.cached(), [9, 10]);
    let grown = sync::load_older(&mut conn, &fx.store, ACCOUNT, INBOX, 8).await.unwrap();
    assert_eq!(grown, 8);
    assert_eq!(fx.cached(), [1, 2, 4, 5, 6, 7, 8, 9, 10]);
    assert_eq!(fx.missed(), [3]);
    fx.with(|m| m.bad.clear());
    assert_eq!(fx.synced().await.added, 1);
    assert_eq!(fx.cached().len(), 10);
}

#[tokio::test]
async fn a_preview_the_parser_refuses_does_not_hold_the_letters_after_it() {
    let fx = Fixture::new(300, &[]).await;
    fx.with(|m| m.bad_preview = Some(1));
    assert!(fx.pass().await.0.is_err());
    assert_eq!(fx.synced().await.added, 300);
    assert_eq!(fx.last_uid(), 300);
    assert_eq!(fx.missed(), [0; 0]);
}
