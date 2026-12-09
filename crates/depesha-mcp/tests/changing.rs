#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use std::{sync::Arc, time::Duration};

use chrono::{Local, TimeZone, Utc};
use common::{Body, Fake, NO_LETTER, auth, call_stateless, json_of, letter, start, tool};
use depesha_core::acl::Label;
use depesha_mcp::{Change, Changed, Outcome, Target};
use tokio::{io::AsyncWriteExt, net::TcpStream};

const BOB: &str = "Bob <bob@example.org>";

/// Letters `m1`..`m<n>` in the inbox of `a`, and the ids that name them.
fn inbox(fake: &Fake, n: u32) -> Vec<String> {
    (1..=n)
        .map(|k| {
            let mid = format!("m{k}");
            fake.put("a", "INBOX", k, &letter(BOB, "s", &mid, None, k, "x"), Body::Cached);
            fake.id("a", "INBOX", &mid)
        })
        .collect()
}

fn ids(list: &[String]) -> String {
    serde_json::to_string(list).unwrap()
}

fn label(name: &str) -> Label {
    Label {
        name: name.into(),
        keyword: format!("k-{name}"),
        color: String::new(),
        stripping: false,
    }
}

async fn moved(_fake: &Fake, server: &depesha_mcp::Server, to: &str, letters: &[String]) -> common::Tool {
    tool(
        server.addr(),
        "move_letters",
        &format!(r#"{{"ids":{},"to":{to:?}}}"#, ids(letters)),
    )
    .await
}

fn asked(fake: &Fake) -> Vec<Change> {
    fake.changes.lock().unwrap().iter().map(|c| c.2.clone()).collect()
}

#[tokio::test]
async fn a_reader_does_not_see_the_writing_tools() {
    let fake = Fake::new(&["a"]);
    let letters = inbox(&fake, 1);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    let names: Vec<String> = json_of(&list)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| !["mark_letters", "move_letters", "snooze_letters", "undo"].contains(&n.as_str()))
    );
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(
            r#""name":"move_letters","arguments":{{"ids":{},"to":"archive"}},"#,
            ids(&letters)
        ),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.changes.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;

    let fake = Fake::writer(&["a"]);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    let tools = json_of(&list)["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for name in ["mark_letters", "move_letters", "snooze_letters", "undo"] {
        assert!(names.contains(&name), "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn one_bad_id_refuses_the_whole_call() {
    let fake = Fake::writer(&["a"]);
    let mut letters = inbox(&fake, 2);
    fake.put("b", "INBOX", 1, &letter(BOB, "o", "other", None, 5, "x"), Body::Cached);
    fake.put("a", "Trash", 1, &letter(BOB, "t", "trash", None, 6, "x"), Body::Cached);
    let server = start(&fake).await;
    for bad in [
        fake.id("b", "INBOX", "other"),
        fake.id("a", "Trash", "trash"),
        "garbage".to_owned(),
    ] {
        let mut asked_for = letters.clone();
        asked_for.insert(1, bad.clone());
        let said = moved(&fake, &server, "archive", &asked_for).await;
        assert!(said.error);
        assert!(said.text.contains("Letter number 2"), "{}", said.text);
        assert!(said.text.contains(NO_LETTER), "{}", said.text);
        assert!(!said.text.contains(&bad), "{}", said.text);
    }
    assert!(fake.changes.lock().unwrap().is_empty());
    let none = moved(&fake, &server, "archive", &[]).await;
    assert!(none.error && none.text.contains("50"), "{}", none.text);
    letters = (0..51).map(|_| letters[0].clone()).collect();
    let many = moved(&fake, &server, "archive", &letters).await;
    assert!(many.error && many.text.contains("50"), "{}", many.text);
    assert!(fake.changes.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn a_letter_named_twice_goes_once() {
    let fake = Fake::writer(&["a"]);
    let letters = inbox(&fake, 2);
    let server = start(&fake).await;
    let twice = vec![letters[0].clone(), letters[1].clone(), letters[0].clone()];
    let said = moved(&fake, &server, "archive", &twice).await;
    assert!(!said.error, "{}", said.text);
    let log = fake.changes.lock().unwrap().clone();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].1.len(), 2);
    assert_eq!(log[0].0, "c1");
    assert!(said.text.starts_with("Moved 2 letters."), "{}", said.text);
    server.stop().await;
}

#[tokio::test]
async fn a_draft_is_marked_but_neither_moved_nor_snoozed() {
    let fake = Fake::writer(&["a"]);
    fake.put("a", "Drafts", 1, &letter(BOB, "d", "d1", None, 1, "x"), Body::Cached);
    let draft = vec![fake.id("a", "Drafts", "d1")];
    let server = start(&fake).await;
    let said = moved(&fake, &server, "archive", &draft).await;
    assert!(said.error && said.text.contains("draft"), "{}", said.text);
    let later = (Local::now() + chrono::Duration::days(2))
        .format("%Y-%m-%d 09:00")
        .to_string();
    let said = tool(
        server.addr(),
        "snooze_letters",
        &format!(r#"{{"ids":{},"until":{later:?}}}"#, ids(&draft)),
    )
    .await;
    assert!(said.error, "{}", said.text);
    assert!(fake.changes.lock().unwrap().is_empty());
    let said = tool(
        server.addr(),
        "mark_letters",
        &format!(r#"{{"ids":{},"read":true}}"#, ids(&draft)),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(fake.changes.lock().unwrap().len(), 1);
    server.stop().await;
}

#[tokio::test]
async fn the_target_is_a_word_or_a_folder_of_the_letters_mailbox() {
    let fake = Fake::writer(&["a", "b"]);
    let letters = inbox(&fake, 1);
    fake.put("b", "INBOX", 1, &letter(BOB, "b", "mb", None, 9, "x"), Body::Cached);
    let both = vec![letters[0].clone(), fake.id("b", "INBOX", "mb")];
    let server = start(&fake).await;
    for (word, target) in [
        ("archive", Target::Archive),
        (" INBOX ", Target::Inbox),
        ("Trash", Target::Trash),
        ("spam", Target::Spam),
        ("Work", Target::Folder("Work".into())),
        ("работа", Target::Folder("Work".into())),
    ] {
        let said = moved(&fake, &server, word, &letters).await;
        assert!(!said.error, "{word}: {}", said.text);
        assert_eq!(asked(&fake).last(), Some(&Change::Move(target)), "{word}");
    }
    for no in [
        "Sent", "Drafts", "Snoozed", "Trash/x", "Calendar", "Noselect", "Nowhere", "",
    ] {
        let said = moved(&fake, &server, no, &letters).await;
        assert!(said.error, "{no}: {}", said.text);
    }
    let before = fake.changes.lock().unwrap().len();
    assert!(moved(&fake, &server, "Work", &both).await.error);
    assert!(!moved(&fake, &server, "archive", &both).await.error);
    assert_eq!(fake.changes.lock().unwrap().len(), before + 1);
    server.stop().await;
}

#[tokio::test]
async fn a_label_must_exist_in_every_mailbox_and_comes_with_its_own_spelling() {
    let fake = Fake::writer(&["a", "b"]);
    let letters = inbox(&fake, 1);
    fake.put("b", "INBOX", 1, &letter(BOB, "b", "mb", None, 9, "x"), Body::Cached);
    let both = vec![letters[0].clone(), fake.id("b", "INBOX", "mb")];
    fake.store.save_label("a", &label("Urgent")).unwrap();
    fake.store.save_label("a", &label("Old")).unwrap();
    fake.store.set_label_stripping("a", "Old", true).unwrap();
    fake.store.save_label("b", &label("urgent")).unwrap();
    let server = start(&fake).await;
    let mark = |ids_: &[String], extra: &str| {
        let body = format!(r#"{{"ids":{}{extra}}}"#, ids(ids_));
        let addr = server.addr();
        async move { tool(addr, "mark_letters", &body).await }
    };
    let said = mark(&letters, r#","add_label":"uRGENT","read":false"#).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        asked(&fake),
        [Change::Mark {
            seen: Some(false),
            flagged: None,
            add_label: Some("Urgent".into()),
            remove_label: None
        }]
    );
    for no in [
        r#","add_label":"Nope""#,
        r#","remove_label":"Old""#,
        r#","add_label":" ""#,
    ] {
        let said = mark(&letters, no).await;
        assert!(said.error, "{no}: {}", said.text);
    }
    let said = mark(&both, r#","add_label":"Urgent""#).await;
    assert!(said.error && said.text.contains("spelled differently"), "{}", said.text);
    let said = mark(&[letters[0].clone(), both[1].clone()], r#","add_label":"Nope""#).await;
    assert!(said.error && said.text.contains("a@example.org"), "{}", said.text);
    let said = mark(&letters, "").await;
    assert!(said.error, "{}", said.text);
    assert_eq!(fake.changes.lock().unwrap().len(), 1);
    server.stop().await;
}

#[tokio::test]
async fn labels_are_listed_and_searched_by_name() {
    let fake = Fake::writer(&["a"]);
    fake.put_with(
        "a",
        "INBOX",
        1,
        &letter(BOB, "s", "m1", None, 1, "x"),
        Body::Cached,
        depesha_core::domain::Flags::default(),
        vec!["k-Urgent".into(), "$Forwarded".into(), "plain".into()],
    );
    fake.store.save_label("a", &label("Urgent")).unwrap();
    fake.store.save_label("a", &label("Old")).unwrap();
    fake.store.set_label_stripping("a", "Old", true).unwrap();
    let server = start(&fake).await;
    let list = tool(server.addr(), "list_mailboxes", "{}").await.json();
    assert_eq!(list[0]["labels"], serde_json::json!(["Urgent"]));
    let found = tool(server.addr(), "search_letters", "{}").await.json();
    assert_eq!(found["letters"][0]["labels"], serde_json::json!(["Urgent", "plain"]));
    server.stop().await;
}

fn local(offset: chrono::Duration) -> String {
    (Local::now() + offset).format("%Y-%m-%d 09:00").to_string()
}

#[tokio::test]
async fn the_time_to_snooze_until_is_checked() {
    let fake = Fake::writer(&["a"]);
    let letters = inbox(&fake, 1);
    let server = start(&fake).await;
    let snooze = |until: String| {
        let body = format!(r#"{{"ids":{},"until":{until:?}}}"#, ids(&letters));
        let addr = server.addr();
        async move { tool(addr, "snooze_letters", &body).await }
    };
    for no in [
        local(-chrono::Duration::days(1)),
        local(chrono::Duration::days(400)),
        "soon".to_owned(),
        "2026-13-40 09:00".to_owned(),
    ] {
        assert!(snooze(no.clone()).await.error, "{no}");
    }
    assert!(fake.changes.lock().unwrap().is_empty());
    let day = local(chrono::Duration::days(3));
    let said = snooze(day.clone()).await;
    assert!(!said.error, "{}", said.text);
    let said_t = snooze(day.replacen(' ', "T", 1)).await;
    assert!(!said_t.error, "{}", said_t.text);
    let naive = chrono::NaiveDateTime::parse_from_str(&day, "%Y-%m-%d %H:%M").unwrap();
    let until = Local.from_local_datetime(&naive).earliest().unwrap().timestamp();
    assert_eq!(asked(&fake), [Change::Snooze { until }, Change::Snooze { until }]);
    assert!(
        said.text.starts_with(&format!("Snoozed 1 letter until {day}")),
        "{}",
        said.text
    );
    assert!(until > Utc::now().timestamp());
    server.stop().await;
}

#[tokio::test]
async fn an_undo_carries_the_caller_and_the_answers_say_what_happened() {
    let fake = Fake::writer(&["a"]);
    let letters = inbox(&fake, 3);
    let server = start(&fake).await;
    let said = tool(server.addr(), "undo", r#"{"action":7}"#).await;
    assert_eq!(said.text, "Taken back.");
    assert_eq!(*fake.undos.lock().unwrap(), [("c1".to_owned(), 7)]);

    *fake.answer.lock().unwrap() = Some(Ok(Changed {
        letters: 2,
        action: Some(7),
        left: Some("The mailbox changed meanwhile. Search again.".into()),
        asked: false,
    }));
    let said = moved(&fake, &server, "archive", &letters).await;
    assert_eq!(
        said.text,
        "Moved 2 of 3 letters. The rest stayed: The mailbox changed meanwhile. Search again. To take it back, call undo with action 7."
    );
    *fake.answer.lock().unwrap() = Some(Ok(Changed {
        letters: 0,
        action: None,
        left: None,
        asked: false,
    }));
    assert_eq!(
        moved(&fake, &server, "archive", &letters).await.text,
        "The letters are already there."
    );
    *fake.answer.lock().unwrap() = Some(Err("The mailbox is paused.".into()));
    let said = moved(&fake, &server, "archive", &letters).await;
    assert!(said.error && said.text == "The mailbox is paused.");
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls[1].action, Some(7));
    assert_eq!(calls[1].letters, 2);
    assert_eq!(calls[1].mailbox.as_deref(), Some("a"));
    assert_eq!(calls[3].outcome, Outcome::Failed);
    server.stop().await;
}

#[tokio::test]
async fn a_client_that_leaves_does_not_stop_a_change() {
    let fake: Arc<Fake> = Fake::writer(&["a"]);
    let letters = inbox(&fake, 1);
    *fake.delay.lock().unwrap() = Duration::from_millis(400);
    *fake.answer.lock().unwrap() = Some(Ok(Changed {
        letters: 1,
        action: Some(9),
        left: None,
        asked: false,
    }));
    let server = start(&fake).await;
    let params = format!(
        r#""name":"move_letters","arguments":{{"ids":{},"to":"archive"}},"#,
        ids(&letters)
    );
    let (body, headers) = common::stateless("tools/call", &params);
    let (k, v) = auth();
    let mut text = format!(
        "POST /mcp HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\n{k}: {v}\r\nMcp-Name: move_letters\r\n",
        server.addr(),
        body.len()
    );
    for (name, value) in &headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!("\r\n{body}"));
    let mut stream = TcpStream::connect(server.addr()).await.unwrap();
    stream.write_all(text.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(stream);
    for _ in 0..40 {
        if !fake.calls.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!((calls[0].outcome, calls[0].action), (Outcome::Done, Some(9)));
    server.stop().await;
}
