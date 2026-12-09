#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Body, Fake, NO_LETTER, NO_MAILBOX, call_stateless, json_of, letter, start, tool};
use depesha_mcp::{Drafted, OldDraft, Outcome, Right};
use serde_json::json;

const BOB: &str = "Bob <bob@example.org>";
const GONE: &str = "That draft is gone: the user changed, sent or deleted it. Write a new one without replaces.";

/// A letter of Bob in the inbox of `a`, and its id.
fn inbox(fake: &Fake) -> String {
    fake.put("a", "INBOX", 1, &letter(BOB, "Deal", "m1", None, 1, "x"), Body::Cached);
    fake.id("a", "INBOX", "m1")
}

async fn write(server: &depesha_mcp::Server, args: serde_json::Value) -> common::Tool {
    tool(server.addr(), "write_draft", &args.to_string()).await
}

async fn refused(server: &depesha_mcp::Server, fake: &Fake, args: serde_json::Value) -> String {
    let said = write(server, args).await;
    assert!(said.error, "{}", said.text);
    assert!(fake.drafts.lock().unwrap().is_empty());
    said.text
}

#[tokio::test]
async fn a_reader_does_not_see_the_tool_and_a_writer_does() {
    let fake = Fake::new(&["a"]);
    let id = inbox(&fake);
    let server = start(&fake).await;
    let names = |list: serde_json::Value| -> Vec<String> {
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let list = call_stateless(server.addr(), "tools/list", "").await;
    assert!(!names(json_of(&list)).contains(&"write_draft".to_owned()));
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(r#""name":"write_draft","arguments":{{"reply_to":"{id}","text":"Hi"}},"#),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.drafts.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;

    let fake = Fake::writer(&["a"]);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    assert!(names(json_of(&list)).contains(&"write_draft".to_owned()));
    server.stop().await;
}

async fn listed(server: &depesha_mcp::Server) -> Vec<String> {
    let list = call_stateless(server.addr(), "tools/list", "").await;
    json_of(&list)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_right_to_drafts_does_not_open_the_tools_that_put_mail_in_order() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Drafts]);
    let id = inbox(&fake);
    let server = start(&fake).await;
    let names = listed(&server).await;
    assert!(names.contains(&"write_draft".to_owned()), "{names:?}");
    assert!(names.contains(&"read_letter".to_owned()), "{names:?}");
    for hidden in ["mark_letters", "move_letters", "snooze_letters", "undo"] {
        assert!(!names.contains(&hidden.to_owned()), "{hidden} in {names:?}");
    }
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(r#""name":"move_letters","arguments":{{"ids":["{id}"],"to":"archive"}},"#),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.changes.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;
}

#[tokio::test]
async fn a_right_to_put_mail_in_order_does_not_open_write_draft() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Order]);
    let id = inbox(&fake);
    let server = start(&fake).await;
    let names = listed(&server).await;
    assert!(names.contains(&"move_letters".to_owned()), "{names:?}");
    assert!(!names.contains(&"write_draft".to_owned()), "{names:?}");
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(r#""name":"write_draft","arguments":{{"reply_to":"{id}","text":"Hi"}},"#),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.drafts.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;
}

#[tokio::test]
async fn an_answer_goes_to_the_host_with_its_letter() {
    let fake = Fake::writer(&["a"]);
    let id = inbox(&fake);
    let server = start(&fake).await;
    let said = write(&server, json!({ "reply_to": id, "reply_all": true, "text": "Thanks" })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "The draft is in Drafts of a@example.org. The user reads it and sends it."
    );
    let drafts = fake.drafts.lock().unwrap().clone();
    assert_eq!(drafts.len(), 1);
    let (client, letter) = &drafts[0];
    assert_eq!(client, "c1");
    assert_eq!(letter.account_id, "a");
    assert_eq!(letter.reply_to.as_ref().unwrap().id, fake.row("a", "INBOX", "m1").id);
    assert!(letter.reply_all && letter.to.is_empty() && letter.cc.is_empty() && letter.replaces.is_none());
    assert_eq!((letter.subject.as_str(), letter.text.as_str()), ("", "Thanks"));
    let call = fake.calls.lock().unwrap()[0].clone();
    assert_eq!(
        (call.tool.as_str(), call.letters, call.mailbox.as_deref()),
        ("write_draft", 1, Some("a"))
    );
    assert_eq!(call.outcome, Outcome::Done);
    assert!(!format!("{call:?}").contains("Thanks"));
    server.stop().await;
}

#[tokio::test]
async fn the_answer_names_the_saved_draft() {
    let fake = Fake::writer(&["a"]);
    fake.put(
        "a",
        "Drafts",
        1,
        &letter(BOB, "Re: Deal", "d1", None, 2, "x"),
        Body::Cached,
    );
    let row = fake.row("a", "Drafts", "d1");
    *fake.drafted.lock().unwrap() = Some(Ok(Drafted {
        row: Some(row.clone()),
        old: None,
    }));
    let draft = fake.id("a", "Drafts", "d1");
    let server = start(&fake).await;
    let said = write(&server, json!({ "text": "Hello" })).await;
    assert_eq!(
        said.text,
        format!(
            "The draft is in Drafts of a@example.org, id {draft}. The user reads it and sends it. To change it, call write_draft with replaces {draft}.\nThis link opens the draft in Depesha; give it to the user:\ndepesha://test/a/{}",
            row.id
        )
    );
    *fake.links.lock().unwrap() = false;
    let said = write(&server, json!({ "text": "Hello" })).await;
    assert_eq!(
        said.text,
        format!(
            "The draft is in Drafts of a@example.org, id {draft}. The user reads it and sends it. To change it, call write_draft with replaces {draft}."
        )
    );
    server.stop().await;
}

#[tokio::test]
async fn the_answer_tells_where_the_replaced_draft_of_another_went_and_the_journal_keeps_its_undo() {
    let fake = Fake::writer(&["a"]);
    *fake.drafted.lock().unwrap() = Some(Ok(Drafted {
        row: None,
        old: Some(OldDraft::Trashed(Some(5))),
    }));
    let server = start(&fake).await;
    let said = write(&server, json!({ "mailbox": "a", "text": "Hello" })).await;
    assert_eq!(
        said.text,
        "The draft is in Drafts of a@example.org. The user reads it and sends it. The old version went to the Trash. To take it back, call undo with action 5."
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.letters, call.action), (Outcome::Done, 1, Some(5)));
    *fake.drafted.lock().unwrap() = Some(Ok(Drafted {
        row: None,
        old: Some(OldDraft::Kept),
    }));
    let said = write(&server, json!({ "mailbox": "a", "text": "Hello" })).await;
    assert!(!said.error, "{}", said.text);
    assert!(
        said.text
            .ends_with(" The old version could not be moved to the Trash and stayed in Drafts.")
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.action), (Outcome::Done, None));
    server.stop().await;
}

#[tokio::test]
async fn a_forward_goes_to_the_host_with_its_letter_and_recipients() {
    let fake = Fake::writer(&["a", "b"]);
    let id = inbox(&fake);
    fake.put("a", "Drafts", 1, &letter(BOB, "d", "d1", None, 6, "x"), Body::Cached);
    let server = start(&fake).await;
    let said = write(
        &server,
        json!({
            "forward": id,
            "to": ["Ann Lee <ann@example.org>"],
            "cc": ["c@example.org"],
            "text": "For you",
            "replaces": fake.id("a", "Drafts", "d1"),
        }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "The draft is in Drafts of a@example.org. The user reads it and sends it."
    );
    let drafts = fake.drafts.lock().unwrap().clone();
    assert_eq!(drafts.len(), 1);
    let (client, letter) = &drafts[0];
    assert_eq!(client, "c1");
    assert_eq!(letter.account_id, "a");
    assert_eq!(letter.forward.as_ref().unwrap().id, fake.row("a", "INBOX", "m1").id);
    assert!(letter.reply_to.is_none() && !letter.reply_all);
    let to: Vec<_> = letter
        .to
        .iter()
        .map(|a| (a.name.as_deref(), a.email.as_str()))
        .collect();
    assert_eq!(to, [(Some("Ann Lee"), "ann@example.org")]);
    assert_eq!(letter.cc[0].email, "c@example.org");
    assert_eq!((letter.subject.as_str(), letter.text.as_str()), ("", "For you"));
    assert_eq!(letter.replaces.as_ref().unwrap().id, fake.row("a", "Drafts", "d1").id);
    server.stop().await;
}

#[tokio::test]
async fn a_forward_is_checked() {
    let fake = Fake::writer(&["a"]);
    let id = inbox(&fake);
    fake.put("b", "INBOX", 1, &letter(BOB, "o", "other", None, 5, "x"), Body::Cached);
    fake.put("a", "Drafts", 1, &letter(BOB, "d", "d1", None, 6, "x"), Body::Cached);
    let server = start(&fake).await;
    let to = ["ann@example.org"];
    let text = refused(
        &server,
        &fake,
        json!({ "forward": id, "reply_to": id, "to": to, "text": "Hi" }),
    )
    .await;
    assert_eq!(
        text,
        "A draft either answers a letter or forwards one: give reply_to or forward, not both."
    );
    let text = refused(
        &server,
        &fake,
        json!({ "forward": id, "reply_all": true, "to": to, "text": "Hi" }),
    )
    .await;
    assert_eq!(text, "reply_all goes with reply_to.");
    let text = refused(
        &server,
        &fake,
        json!({ "forward": id, "to": to, "text": "x".repeat(50_001) }),
    )
    .await;
    assert!(text.contains("50000"), "{text}");
    for extra in [json!({ "mailbox": "a" }), json!({ "subject": "s" })] {
        let mut args = json!({ "forward": id, "to": to, "text": "Hi" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let text = refused(&server, &fake, args).await;
        assert_eq!(
            text,
            "A forward takes its mailbox and subject from the letter: leave out mailbox and subject."
        );
    }
    for args in [
        json!({ "forward": id, "text": "Hi" }),
        json!({ "forward": id, "to": [], "text": "Hi" }),
        json!({ "forward": id, "cc": to, "text": "Hi" }),
    ] {
        let text = refused(&server, &fake, args).await;
        assert_eq!(text, "Say who gets the forward: give to.");
    }
    let text = refused(
        &server,
        &fake,
        json!({ "forward": fake.id("a", "Drafts", "d1"), "to": to, "text": "Hi" }),
    )
    .await;
    assert_eq!(text, "That letter is a draft: a draft cannot be forwarded.");
    let text = refused(
        &server,
        &fake,
        json!({ "forward": fake.id("b", "INBOX", "other"), "to": to, "text": "Hi" }),
    )
    .await;
    assert_eq!(text, NO_LETTER);
    server.stop().await;
}

#[tokio::test]
async fn a_forward_needs_no_words_of_its_own_and_a_letter_does() {
    let fake = Fake::writer(&["a"]);
    let id = inbox(&fake);
    let server = start(&fake).await;
    let empty = "text is empty. Write what the letter says.";
    for args in [
        json!({ "reply_to": id, "text": "" }),
        json!({ "to": ["ann@example.org"], "text": " \n\u{7} " }),
    ] {
        assert_eq!(refused(&server, &fake, args).await, empty);
    }
    for text in ["", " \n\u{7} "] {
        let said = write(
            &server,
            json!({ "forward": id, "to": ["ann@example.org"], "text": text }),
        )
        .await;
        assert!(!said.error, "{}", said.text);
    }
    let drafts = fake.drafts.lock().unwrap().clone();
    assert_eq!(drafts.len(), 2);
    assert!(
        drafts
            .iter()
            .all(|(_, letter)| letter.text.is_empty() && letter.forward.is_some())
    );
    server.stop().await;
}

#[tokio::test]
async fn a_new_letter_needs_a_mailbox_when_there_are_two() {
    let fake = Fake::writer(&["a", "b"]);
    let server = start(&fake).await;
    let text = refused(&server, &fake, json!({ "text": "Hi" })).await;
    assert!(text.contains("mailbox"), "{text}");
    for wanted in ["b", "b@example.org", "Box B"] {
        let said = write(&server, json!({ "mailbox": wanted, "text": "Hi" })).await;
        assert!(!said.error, "{}", said.text);
    }
    assert!(fake.drafts.lock().unwrap().iter().all(|d| d.1.account_id == "b"));
    let said = write(&server, json!({ "mailbox": "c", "text": "Hi" })).await;
    assert_eq!(said.text, NO_MAILBOX);
    server.stop().await;
}

#[tokio::test]
async fn a_new_letter_in_the_only_mailbox_has_its_addresses_and_subject() {
    let fake = Fake::writer(&["a"]);
    let server = start(&fake).await;
    let said = write(
        &server,
        json!({
            "to": ["Ann Lee <ann@example.org>", "c@example.org"],
            "cc": ["\"Dee\" <dee@example.org>"],
            "subject": "Plans\r\nfor May",
            "text": "  one\r\ntwo\u{7}  ",
        }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    let letter = fake.drafts.lock().unwrap()[0].1.clone();
    assert_eq!(letter.account_id, "a");
    assert!(letter.reply_to.is_none() && !letter.reply_all);
    let to: Vec<_> = letter
        .to
        .iter()
        .map(|a| (a.name.as_deref(), a.email.as_str()))
        .collect();
    assert_eq!(to, [(Some("Ann Lee"), "ann@example.org"), (None, "c@example.org")]);
    assert_eq!(letter.cc[0].name.as_deref(), Some("Dee"));
    assert_eq!(letter.subject, "Plans  for May");
    assert_eq!(letter.text, "one\ntwo");
    let said = write(&server, json!({ "mailbox": "a", "text": "Hi" })).await;
    assert!(!said.error, "{}", said.text);
    assert!(fake.drafts.lock().unwrap()[1].1.to.is_empty());
    server.stop().await;
}

#[tokio::test]
async fn the_arguments_are_checked() {
    let fake = Fake::writer(&["a"]);
    let id = inbox(&fake);
    fake.put("b", "INBOX", 1, &letter(BOB, "o", "other", None, 5, "x"), Body::Cached);
    fake.put("a", "Drafts", 1, &letter(BOB, "d", "d1", None, 6, "x"), Body::Cached);
    let server = start(&fake).await;
    for extra in [
        json!({ "mailbox": "a" }),
        json!({ "to": ["a@b.org"] }),
        json!({ "cc": ["a@b.org"] }),
        json!({ "subject": "s" }),
    ] {
        let mut args = json!({ "reply_to": id, "text": "Hi" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let text = refused(&server, &fake, args).await;
        assert!(text.contains("leave out"), "{text}");
    }
    let text = refused(&server, &fake, json!({ "reply_all": true, "text": "Hi" })).await;
    assert!(text.contains("reply_all"), "{text}");
    for bad in ["", " \n\t ", "\u{7}"] {
        refused(&server, &fake, json!({ "reply_to": id, "text": bad })).await;
    }
    let text = refused(&server, &fake, json!({ "reply_to": id, "text": "x".repeat(50_001) })).await;
    assert!(text.contains("50000"), "{text}");
    let text = refused(
        &server,
        &fake,
        json!({ "to": ["a@b.org", "a@b@c.org\nsecret"], "text": "Hi" }),
    )
    .await;
    assert!(text.contains("number 2 of to"), "{text}");
    assert!(!text.contains("secret"), "{text}");
    let text = refused(&server, &fake, json!({ "cc": ["a b@c.org"], "text": "Hi" })).await;
    assert!(text.contains("number 1 of cc"), "{text}");
    let many: Vec<String> = (0..26).map(|n| format!("u{n}@b.org")).collect();
    refused(&server, &fake, json!({ "to": many, "cc": many, "text": "Hi" })).await;
    let text = refused(
        &server,
        &fake,
        json!({ "reply_to": fake.id("b", "INBOX", "other"), "text": "Hi" }),
    )
    .await;
    assert_eq!(text, NO_LETTER);
    let text = refused(
        &server,
        &fake,
        json!({ "reply_to": fake.id("a", "Drafts", "d1"), "text": "Hi" }),
    )
    .await;
    assert!(text.contains("draft"), "{text}");
    server.stop().await;
}

#[tokio::test]
async fn a_replaced_draft_is_found_and_belongs_to_the_mailbox() {
    let fake = Fake::writer(&["a", "b"]);
    let id = inbox(&fake);
    fake.put("a", "Drafts", 1, &letter(BOB, "d", "d1", None, 6, "x"), Body::Cached);
    fake.put("b", "Drafts", 1, &letter(BOB, "d", "d2", None, 6, "x"), Body::Cached);
    let server = start(&fake).await;
    let text = refused(
        &server,
        &fake,
        json!({ "mailbox": "a", "replaces": "garbage", "text": "Hi" }),
    )
    .await;
    assert_eq!(text, GONE);
    let text = refused(
        &server,
        &fake,
        json!({ "mailbox": "a", "replaces": fake.id("a", "Drafts", "d1").replace('1', "9"), "text": "Hi" }),
    )
    .await;
    assert_eq!(text, GONE);
    let text = refused(
        &server,
        &fake,
        json!({ "mailbox": "a", "replaces": fake.id("b", "Drafts", "d2"), "text": "Hi" }),
    )
    .await;
    assert!(text.contains("another mailbox"), "{text}");
    let text = refused(
        &server,
        &fake,
        json!({ "reply_to": id, "replaces": fake.id("b", "Drafts", "d2"), "text": "Hi" }),
    )
    .await;
    assert!(text.contains("another mailbox"), "{text}");
    let text = refused(&server, &fake, json!({ "mailbox": "a", "replaces": id, "text": "Hi" })).await;
    assert!(text.contains("not a draft"), "{text}");
    let said = write(
        &server,
        json!({ "reply_to": id, "replaces": fake.id("a", "Drafts", "d1"), "text": "Hi" }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    let letter = fake.drafts.lock().unwrap()[0].1.clone();
    assert_eq!(letter.replaces.unwrap().id, fake.row("a", "Drafts", "d1").id);
    server.stop().await;
}

#[tokio::test]
async fn a_refusal_of_the_host_is_the_answer_and_the_journal_counts_no_letter() {
    let fake = Fake::writer(&["a"]);
    *fake.drafted.lock().unwrap() = Some(Err("The draft could not be saved.".to_owned()));
    let server = start(&fake).await;
    let said = write(&server, json!({ "text": "Secret words" })).await;
    assert!(said.error);
    assert_eq!(said.text, "The draft could not be saved.");
    let call = fake.calls.lock().unwrap()[0].clone();
    assert_eq!((call.outcome, call.letters), (Outcome::Failed, 0));
    assert!(!format!("{call:?}").contains("Secret"));
    server.stop().await;
}
