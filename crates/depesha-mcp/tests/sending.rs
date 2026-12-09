#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use chrono::{Local, TimeZone};
use common::{Body, Fake, LEAVES, NO_LETTER, call_stateless, json_of, letter, start, tool};
use depesha_mcp::{NotDone, Outcome, Right, Sent, SentTo};

const BOB: &str = "Bob <bob@example.org>";
const SENDING: &[Right] = &[Right::Read, Right::Drafts, Right::Send];

/// A draft `d1` in Drafts of `a`, and the id that names it.
fn draft(fake: &Fake) -> String {
    fake.put("a", "Drafts", 1, &letter(BOB, "d", "d1", None, 1, "x"), Body::Cached);
    fake.id("a", "Drafts", "d1")
}

async fn send(server: &depesha_mcp::Server, id: &str) -> common::Tool {
    tool(server.addr(), "send_draft", &format!(r#"{{"id":"{id}"}}"#)).await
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
async fn the_tool_is_hidden_and_refused_without_its_right() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Order, Right::Drafts, Right::OthersDrafts]);
    let id = draft(&fake);
    let server = start(&fake).await;
    assert!(!listed(&server).await.contains(&"send_draft".to_owned()));
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(r#""name":"send_draft","arguments":{{"id":"{id}"}},"#),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.sends.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;

    let fake = Fake::with(&["a"], SENDING);
    let server = start(&fake).await;
    assert!(listed(&server).await.contains(&"send_draft".to_owned()));
    server.stop().await;
}

#[tokio::test]
async fn a_draft_goes_to_the_host_and_the_answer_says_when_it_leaves() {
    let fake = Fake::with(&["a"], SENDING);
    let id = draft(&fake);
    let server = start(&fake).await;
    let said = send(&server, &id).await;
    assert!(!said.error, "{}", said.text);
    let leaves = Local
        .timestamp_opt(LEAVES, 0)
        .unwrap()
        .format("%Y-%m-%d %H:%M %:z")
        .to_string();
    assert_eq!(
        said.text,
        format!("Queued. It leaves {leaves} unless the user cancels it first; until then it waits in the Outbox.")
    );
    assert_eq!(
        *fake.sends.lock().unwrap(),
        [("c1".to_owned(), fake.row("a", "Drafts", "d1").id)]
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.letters, call.action),
        ("send_draft", Outcome::Allowed, 1, None)
    );
    assert_eq!(call.mailbox.as_deref(), Some("a"));
    assert_eq!(
        call.to,
        Some(SentTo {
            first: "bob@example.org".into(),
            more: 0
        })
    );
    server.stop().await;
}

#[tokio::test]
async fn the_journal_keeps_the_first_recipient_cleaned_and_cut_and_counts_the_others() {
    let fake = Fake::with(&["a"], SENDING);
    let id = draft(&fake);
    let server = start(&fake).await;
    let long = format!("ann\u{202E}@{}.test", "x".repeat(300));
    *fake.sent.lock().unwrap() = Some(Ok(Sent {
        at: LEAVES,
        to: vec![long, "bob@example.org".into(), "eve@example.org".into()],
    }));
    assert!(!send(&server, &id).await.error);
    let to = fake.calls.lock().unwrap().pop().unwrap().to.unwrap();
    assert_eq!(to.more, 2);
    assert_eq!(to.first.chars().count(), 200);
    assert!(to.first.starts_with("ann@xxx"), "{}", to.first);
    *fake.sent.lock().unwrap() = Some(Ok(Sent {
        at: LEAVES,
        to: Vec::new(),
    }));
    assert!(!send(&server, &id).await.error);
    assert_eq!(fake.calls.lock().unwrap().pop().unwrap().to, None);
    server.stop().await;
}

#[tokio::test]
async fn a_letter_that_is_not_a_draft_or_cannot_be_had_is_refused_before_the_host() {
    let fake = Fake::with(&["a"], SENDING);
    fake.put("a", "INBOX", 1, &letter(BOB, "i", "m1", None, 5, "x"), Body::Cached);
    fake.put("a", "Sent", 1, &letter(BOB, "s", "s1", None, 6, "x"), Body::Cached);
    fake.put("b", "Drafts", 1, &letter(BOB, "o", "other", None, 7, "x"), Body::Cached);
    let server = start(&fake).await;
    for id in [fake.id("a", "INBOX", "m1"), fake.id("a", "Sent", "s1")] {
        let said = send(&server, &id).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(
            said.text,
            "That letter is not a draft: only a draft can be sent. Nothing was sent."
        );
    }
    for id in [fake.id("b", "Drafts", "other"), "garbage".to_owned(), String::new()] {
        let said = send(&server, &id).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, NO_LETTER);
    }
    assert!(fake.sends.lock().unwrap().is_empty());
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.outcome == Outcome::Failed && c.letters == 0)
    );
    server.stop().await;
}

#[tokio::test]
async fn the_tool_takes_one_id_only() {
    let fake = Fake::with(&["a"], SENDING);
    let id = draft(&fake);
    let server = start(&fake).await;
    for arguments in [format!(r#"{{"ids":["{id}"]}}"#), format!(r#"{{"id":["{id}","{id}"]}}"#)] {
        let params = format!(r#""name":"send_draft","arguments":{arguments},"#);
        let reply = call_stateless(server.addr(), "tools/call", &params).await;
        let value = json_of(&reply);
        assert!(
            value["error"].is_object() || value["result"]["isError"] == true,
            "{value}"
        );
    }
    assert!(fake.sends.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn a_declined_unanswered_or_refused_call_is_journaled_as_such() {
    let fake = Fake::with(&["a"], SENDING);
    let id = draft(&fake);
    let server = start(&fake).await;
    for (answer, outcome, letters, text) in [
        (
            NotDone::Declined,
            Outcome::Declined,
            1,
            "The user declined. Nothing was sent.",
        ),
        (
            NotDone::Unanswered,
            Outcome::Unanswered,
            1,
            "The user did not answer in 5 minutes. Nothing was sent.",
        ),
        (
            NotDone::Refused("The letter was not queued.".into()),
            Outcome::Failed,
            0,
            "The letter was not queued.",
        ),
    ] {
        *fake.sent.lock().unwrap() = Some(Err(answer));
        let said = send(&server, &id).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, text);
        let call = fake.calls.lock().unwrap().pop().unwrap();
        assert_eq!(
            (call.tool.as_str(), call.outcome, call.letters, call.action),
            ("send_draft", outcome, letters, None)
        );
        assert_eq!(call.to, None);
    }
    *fake.sent.lock().unwrap() = Some(Ok(Sent {
        at: LEAVES,
        to: vec!["bob@example.org".into()],
    }));
    assert!(!send(&server, &id).await.error);
    server.stop().await;
}
