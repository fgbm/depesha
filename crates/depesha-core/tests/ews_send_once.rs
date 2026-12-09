//! A letter sent through Exchange reaches the recipients once, whatever becomes of the server's
//! answer. A fake Exchange on a local socket; no stand needed.

#![cfg(test)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use depesha_core::account::{Account, Credentials, Security, ServerConfig};
use depesha_core::domain::{Addr, Draft, OutgoingAttachment};
use depesha_core::outbox::{self, Attempt, English, Hold, Progress};
use depesha_core::port::Sender;
use depesha_core::store::{LetterToSend, Store, Withdrawn};
use depesha_core::{Result, mail, smtp};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const NS: &str = r#"xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types""#;

/// What the server does with a letter it was handed.
#[derive(Debug, Clone, Copy)]
enum Answer {
    /// Closes the connection.
    Close,
    /// Promises a longer answer than it gives.
    Cut,
    /// Says nothing until the client gives up.
    Silent,
    Body(&'static str),
    Status(&'static str),
    /// A `ResponseMessage` of the class Error.
    Refuse(&'static str),
    Fault(&'static str),
    /// Reads the head of the request and resets the connection.
    ResetEarly,
}

#[derive(Default)]
struct Exchange {
    /// What comes of the next letters; once they run out, they are sent.
    answers: VecDeque<Answer>,
    /// Message-IDs of the letters handed over, one for each CreateItem.
    created: Vec<String>,
    /// Message-IDs of the letters in Sent Items.
    sent: Vec<String>,
    /// A letter whose answer is lost is sent all the same.
    sends_unanswered: bool,
    lookups: usize,
    lookups_fail: bool,
}

type Shared = Arc<Mutex<Exchange>>;

fn soap(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>{body}</s:Body></s:Envelope>"#
    )
}

fn response(op: &str, class: &str, code: &str, inner: &str) -> String {
    soap(&format!(
        r#"<m:{op}Response {NS}><m:ResponseMessages><m:{op}ResponseMessage ResponseClass="{class}"><m:ResponseCode>{code}</m:ResponseCode>{inner}</m:{op}ResponseMessage></m:ResponseMessages></m:{op}Response>"#
    ))
}

fn ok(op: &str, inner: &str) -> (&'static str, String) {
    ("200 OK", response(op, "Success", "NoError", inner))
}

/// The Message-ID of the letter a CreateItem carries.
fn message_id_of(request: &str) -> String {
    let mime = request.split_once("<t:MimeContent CharacterSet=\"UTF-8\">").unwrap().1;
    let raw = BASE64.decode(mime.split_once('<').unwrap().0).unwrap();
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let line = raw.lines().find_map(|l| l.strip_prefix("Message-ID: <")).unwrap();
    line.trim_end_matches('>').to_owned()
}

fn find_item(server: &mut Exchange, request: &str) -> (&'static str, String) {
    assert!(
        request.contains(r#"<t:DistinguishedFolderId Id="sentitems"/>"#),
        "{request}"
    );
    server.lookups += 1;
    if server.lookups_fail {
        return ("503 Service Unavailable", String::new());
    }
    let found = server
        .sent
        .iter()
        .any(|id| request.contains(&format!("Value=\"&lt;{id}&gt;\"")));
    let items = if found {
        r#"<t:Message><t:ItemId Id="letter"/></t:Message>"#
    } else {
        ""
    };
    ok(
        "FindItem",
        &format!(
            r#"<m:RootFolder TotalItemsInView="{}" IncludesLastItemInRange="true"><t:Items>{items}</t:Items></m:RootFolder>"#,
            usize::from(found)
        ),
    )
}

async fn fake_exchange(server: Shared) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(connection(stream, server.clone()));
        }
    });
    port
}

async fn connection(stream: tokio::net::TcpStream, server: Shared) {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    while r.read_line(&mut line).await.unwrap_or(0) > 0 {
        let mut len = 0;
        loop {
            let mut h = String::new();
            r.read_line(&mut h).await.unwrap();
            let h = h.trim_end().to_ascii_lowercase();
            if h.is_empty() {
                break;
            }
            if let Some(v) = h.strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
        }
        // A letter big enough for `ResetEarly`: the other requests are short.
        if len > 1_000_000 && matches!(server.lock().unwrap().answers.front(), Some(Answer::ResetEarly)) {
            #[allow(deprecated, reason = "SO_LINGER 0 is the reset this test needs")]
            r.get_ref().set_linger(Some(Duration::ZERO)).unwrap();
            server.lock().unwrap().answers.pop_front();
            return;
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).await.unwrap();
        let body = String::from_utf8(body).unwrap();
        let (status, reply) = if body.contains("<m:FindItem") {
            find_item(&mut server.lock().unwrap(), &body)
        } else if body.contains("SendAndSaveCopy") {
            let id = message_id_of(&body);
            let answer = {
                let mut server = server.lock().unwrap();
                let answer = server.answers.pop_front();
                server.created.push(id.clone());
                if answer.is_none() || server.sends_unanswered {
                    server.sent.push(id);
                }
                answer
            };
            match answer {
                None => ok("CreateItem", ""),
                Some(Answer::Close | Answer::ResetEarly) => return,
                Some(Answer::Cut) => {
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: 5000\r\n\r\n<?xml";
                    r.get_mut().write_all(head.as_bytes()).await.unwrap();
                    return;
                }
                Some(Answer::Silent) => {
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(181)).await;
                    tokio::time::resume();
                    return std::future::pending().await;
                }
                Some(Answer::Body(body)) => ("200 OK", body.to_owned()),
                Some(Answer::Status(status)) => (status, "<html><body>no</body></html>".to_owned()),
                Some(Answer::Refuse(code)) => ("200 OK", response("CreateItem", "Error", code, "")),
                Some(Answer::Fault(code)) => (
                    "500 Internal Server Error",
                    soap(&format!(
                        "<s:Fault><faultcode>a:{code}</faultcode><faultstring>no</faultstring></s:Fault>"
                    )),
                ),
            }
        } else {
            ok("GetFolder", "")
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/xml; charset=utf-8\r\nContent-Length: {}\r\n\r\n{reply}",
            reply.len()
        );
        if r.get_mut().write_all(head.as_bytes()).await.is_err() {
            return;
        }
        line.clear();
    }
}

struct EwsSender(Account);

impl Sender for EwsSender {
    async fn send(&mut self, letter: &LetterToSend) -> Result<Vec<u8>> {
        let msg = smtp::build_sent(&letter.draft, &letter.message_id)?;
        let creds = Credentials::new("me", "secret");
        mail::send_with_stage(&self.0, &creds, &msg, letter.repeat, &smtp::Stage::new()).await
    }
}

/// The outbox of a mailbox on the fake Exchange.
struct Outbox {
    store: Store,
    account: Account,
    server: Shared,
}

impl Outbox {
    async fn with(answers: impl IntoIterator<Item = Answer>) -> Self {
        let server = Shared::default();
        server.lock().unwrap().answers.extend(answers);
        let outbox = Self::at(fake_exchange(server.clone()).await, server);
        outbox.queue(draft());
        outbox
    }

    fn at(port: u16, server: Shared) -> Self {
        let unused = ServerConfig::new("127.0.0.1", 1, Security::Plain);
        let account = serde_json::from_value(serde_json::json!({
            "id": "a", "display_name": "", "email": "me@corp.example", "username": "me",
            "imap": unused, "smtp": unused,
            "ews": { "url": format!("http://127.0.0.1:{port}/EWS/Exchange.asmx"), "trusted_cert": null },
        }))
        .unwrap();
        Self {
            store: Store::open_in_memory().unwrap(),
            account,
            server,
        }
    }

    fn queue(&self, draft: Draft) {
        self.store
            .outbox_add("a", &draft, 1, 1, 0, &Default::default(), None)
            .unwrap();
    }

    /// A round of the queue, whatever the schedule of the letter.
    async fn round(&self) -> Attempt {
        let item = self.store.outbox().unwrap().remove(0);
        let progress = Progress {
            starting: &mut || {},
            aborted: &mut || {},
            words: &English,
        };
        let now = item.next_attempt;
        outbox::attempt(&self.store, &item, Some(&self.account), false, now, progress, |a| {
            EwsSender(a.clone())
        })
        .await
        .unwrap()
    }

    /// «Повторить».
    fn retry(&self) {
        let id = self.store.outbox().unwrap()[0].id;
        self.store.outbox_requeue(id, 1_000).unwrap();
    }

    fn created(&self) -> Vec<String> {
        self.server.lock().unwrap().created.clone()
    }

    fn lookups(&self) -> usize {
        self.server.lock().unwrap().lookups
    }
}

fn draft() -> Draft {
    let addr = |email: &str| Addr {
        name: None,
        email: email.into(),
    };
    Draft {
        from: Some(addr("me@corp.example")),
        to: vec![addr("boss@corp.example")],
        subject: "Отчёт".into(),
        text: "Готово".into(),
        ..Default::default()
    }
}

fn held(attempt: &Attempt) -> bool {
    matches!(attempt, Attempt::Held(Hold::PossiblySent))
}

const UNSETTLED: [Answer; 16] = [
    Answer::Close,
    Answer::Cut,
    Answer::Silent,
    Answer::Body("<html>sign in"),
    Answer::Body("<html/>"),
    Answer::Body(""),
    Answer::Status("502 Bad Gateway"),
    Answer::Status("504 Gateway Timeout"),
    Answer::Status("500 Internal Server Error"),
    Answer::Status("520 Unknown Error"),
    Answer::Status("521 Web Server Is Down"),
    Answer::Status("522 Connection Timed Out"),
    Answer::Status("523 Origin Is Unreachable"),
    Answer::Status("524 A Timeout Occurred"),
    Answer::Refuse("ErrorTimeoutExpired"),
    Answer::Fault("ErrorTimeoutExpired"),
];

#[tokio::test]
async fn a_letter_whose_answer_is_lost_waits_for_the_user() {
    let mut wrong = Vec::new();
    for answer in UNSETTLED {
        let outbox = Outbox::with([answer]).await;
        let got = outbox.round().await;
        if !held(&got) {
            wrong.push(format!("{answer:?}: {got:?}"));
            continue;
        }
        assert_eq!(outbox.created().len(), 1, "{answer:?}");
        assert_eq!(outbox.lookups(), 1, "{answer:?}: Sent Items are looked in at once");
        assert!(outbox::due_by_account(&outbox.store, 100_000).unwrap().is_empty());
        assert!(matches!(outbox.round().await, Attempt::Skipped));
        assert_eq!(outbox.created().len(), 1, "{answer:?}: never sent again by itself");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
async fn a_letter_that_lies_in_sent_items_is_delivered_though_its_answer_is_lost() {
    for answer in UNSETTLED {
        let outbox = Outbox::with([answer]).await;
        outbox.server.lock().unwrap().sends_unanswered = true;
        let got = outbox.round().await;
        let Attempt::Delivered(d) = got else {
            panic!("{answer:?}: {got:?}");
        };
        assert_eq!(d.message_id.iter().cloned().collect::<Vec<_>>(), outbox.created());
        assert!(outbox.store.outbox().unwrap().is_empty());
    }
}

/// Nothing of the letter or its people is in the line.
#[tokio::test]
async fn an_unconfirmed_send_leaves_one_line_in_the_journal() {
    for (in_sent, fails, want) in [
        (true, false, "found"),
        (false, false, "absent"),
        (false, true, "say/ews-unavailable"),
    ] {
        let outbox = Outbox::with([Answer::Refuse("ErrorTimeoutExpired")]).await;
        {
            let mut server = outbox.server.lock().unwrap();
            server.sends_unanswered = in_sent;
            server.lookups_fail = fails;
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(Mutex::new(file.reopen().unwrap()))
            .with_ansi(false)
            .finish();
        let listening = tracing::subscriber::set_default(subscriber);
        outbox.round().await;
        drop(listening);
        let log = std::fs::read_to_string(file.path()).unwrap();
        let lines: Vec<&str> = log.lines().filter(|l| l.contains("unconfirmed")).collect();
        let [line] = lines[..] else {
            panic!("{want}: {log}");
        };
        assert!(line.contains("WARN"), "{line}");
        assert!(line.contains(r#"error="unconfirmed ews""#), "{line}");
        assert!(line.contains(&format!("in_sent=\"{want}\"")), "{line}");
        for private in ["corp.example", "Отчёт", "Готово", "boss"] {
            assert!(!log.contains(private), "{private} in {log}");
        }
    }
}

#[tokio::test]
async fn an_answer_that_settles_the_letter_is_taken_at_its_word() {
    for (answer, want) in [
        (Answer::Status("503 Service Unavailable"), true),
        (Answer::Refuse("ErrorServerBusy"), true),
        (Answer::Fault("ErrorServerBusy"), true),
        (Answer::Fault("ErrorAccessDenied"), false),
        (Answer::Status("519 Unknown Error"), false),
        (Answer::Status("525 SSL Handshake Failed"), false),
        (Answer::Refuse("ErrorInternalServerTransientError"), true),
        (Answer::Refuse("ErrorSendAsDenied"), false),
        (Answer::Status("401 Unauthorized"), false),
    ] {
        let outbox = Outbox::with([answer]).await;
        let got = outbox.round().await;
        assert!(
            matches!(got, Attempt::Failed { transient, .. } if transient == want),
            "{answer:?}: {got:?}"
        );
        assert_eq!(outbox.lookups(), 0, "{answer:?}");
    }
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_is_tried_again() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let outbox = Outbox::at(port, Shared::default());
    outbox.queue(draft());
    let got = outbox.round().await;
    assert!(matches!(got, Attempt::Failed { transient: true, .. }), "{got:?}");
}

#[tokio::test]
async fn a_letter_that_did_not_go_out_whole_is_tried_again() {
    let server = Shared::default();
    server.lock().unwrap().answers.push_back(Answer::ResetEarly);
    let outbox = Outbox::at(fake_exchange(server.clone()).await, server);
    outbox.queue(Draft {
        attachments: vec![OutgoingAttachment {
            name: "big.bin".into(),
            mime: "application/octet-stream".into(),
            data: vec![7; 16 * 1024 * 1024],
        }],
        ..draft()
    });
    let got = outbox.round().await;
    assert!(matches!(got, Attempt::Failed { transient: true, .. }), "{got:?}");
    assert!(outbox.created().is_empty());
}

#[tokio::test]
async fn a_held_letter_found_in_sent_items_is_not_sent_again() {
    let outbox = Outbox::with([Answer::Close]).await;
    assert!(held(&outbox.round().await));
    // The server was still at work when the answer was lost.
    let id = outbox.created().remove(0);
    outbox.server.lock().unwrap().sent.push(id.clone());
    outbox.retry();
    let got = outbox.round().await;
    let Attempt::Delivered(d) = got else {
        panic!("{got:?}");
    };
    assert_eq!(d.message_id, Some(id));
    assert_eq!(outbox.created().len(), 1);
    assert!(outbox.store.outbox().unwrap().is_empty());
}

#[tokio::test]
async fn a_held_letter_absent_from_sent_items_goes_with_the_same_message_id() {
    let outbox = Outbox::with([Answer::Close]).await;
    assert!(held(&outbox.round().await));
    outbox.retry();
    assert!(matches!(outbox.round().await, Attempt::Delivered(_)));
    let created = outbox.created();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0], created[1]);
}

#[tokio::test]
async fn a_letter_cut_short_by_a_quit_is_looked_for_before_it_goes_again() {
    for sent in [true, false] {
        let outbox = Outbox::with([]).await;
        let id = outbox.store.outbox().unwrap()[0].id;
        let letter = outbox.store.outbox_sending(id, 1).unwrap().unwrap();
        if sent {
            outbox.server.lock().unwrap().sent.push(letter.message_id.clone());
        }
        assert!(outbox::hold_interrupted(&outbox.store, 2, &English).unwrap());
        outbox.retry();
        let got = outbox.round().await;
        let Attempt::Delivered(d) = got else {
            panic!("{got:?}");
        };
        assert_eq!(d.message_id.as_ref(), Some(&letter.message_id));
        let want = if sent { vec![] } else { vec![letter.message_id] };
        assert_eq!(outbox.created(), want);
    }
}

#[tokio::test]
async fn a_repeat_waits_until_sent_items_can_be_looked_in() {
    let outbox = Outbox::with([Answer::Status("503 Service Unavailable")]).await;
    assert!(matches!(outbox.round().await, Attempt::Failed { transient: true, .. }));
    assert_eq!(outbox.lookups(), 0, "the first attempt has nothing to look for");
    outbox.server.lock().unwrap().lookups_fail = true;
    assert!(matches!(outbox.round().await, Attempt::Failed { transient: true, .. }));
    assert_eq!((outbox.lookups(), outbox.created().len()), (1, 1));
    outbox.server.lock().unwrap().lookups_fail = false;
    assert!(matches!(outbox.round().await, Attempt::Delivered(_)));
    let created = outbox.created();
    assert_eq!((outbox.lookups(), created.len()), (2, 2));
    assert_eq!(created[0], created[1]);
}

#[tokio::test]
async fn a_letter_taken_back_and_queued_again_is_another_letter() {
    let outbox = Outbox::with([Answer::Close]).await;
    assert!(held(&outbox.round().await));
    let id = outbox.store.outbox().unwrap()[0].id;
    let Withdrawn::Draft(draft) = outbox.store.outbox_withdraw(id).unwrap() else {
        panic!("taken back");
    };
    outbox.queue(*draft);
    let looked = outbox.lookups();
    assert!(matches!(outbox.round().await, Attempt::Delivered(_)));
    assert_eq!(outbox.lookups(), looked);
    let created = outbox.created();
    assert_ne!(created[0], created[1]);
}
