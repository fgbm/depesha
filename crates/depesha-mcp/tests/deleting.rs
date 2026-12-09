#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use std::{sync::atomic::Ordering, time::Duration};

use common::{Body, Fake, NO_LETTER, auth, call_stateless, json_of, letter, request, start, stateless, tool};
use depesha_mcp::{Changed, NotDone, Outcome, Right};
use tokio::{io::AsyncWriteExt, net::TcpStream};

const BOB: &str = "Bob <bob@example.org>";

/// Drafts `d1`..`d<n>` in Drafts of `a`, and the ids that name them.
fn drafts(fake: &Fake, n: u32) -> Vec<String> {
    (1..=n)
        .map(|k| {
            let mid = format!("d{k}");
            fake.put("a", "Drafts", k, &letter(BOB, "d", &mid, None, k, "x"), Body::Cached);
            fake.id("a", "Drafts", &mid)
        })
        .collect()
}

async fn delete(server: &depesha_mcp::Server, ids: &[String]) -> common::Tool {
    let ids = serde_json::to_string(ids).unwrap();
    tool(server.addr(), "delete_drafts", &format!(r#"{{"ids":{ids}}}"#)).await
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
async fn the_tool_needs_the_right_to_drafts() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Order]);
    let ids = drafts(&fake, 1);
    let server = start(&fake).await;
    assert!(!listed(&server).await.contains(&"delete_drafts".to_owned()));
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(r#""name":"delete_drafts","arguments":{{"ids":["{}"]}},"#, ids[0]),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.deletes.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;

    let fake = Fake::with(&["a"], &[Right::Read, Right::Drafts]);
    let server = start(&fake).await;
    assert!(listed(&server).await.contains(&"delete_drafts".to_owned()));
    server.stop().await;
}

#[tokio::test]
async fn a_letter_that_is_not_a_draft_refuses_the_whole_call() {
    let fake = Fake::writer(&["a"]);
    let mut ids = drafts(&fake, 2);
    fake.put("a", "INBOX", 1, &letter(BOB, "i", "m1", None, 5, "x"), Body::Cached);
    fake.put("b", "Drafts", 1, &letter(BOB, "o", "other", None, 6, "x"), Body::Cached);
    let server = start(&fake).await;
    let said = delete(&server, &[ids[0].clone(), fake.id("a", "INBOX", "m1")]).await;
    assert!(said.error, "{}", said.text);
    assert!(
        said.text.contains("Letter number 2") && said.text.contains("not a draft"),
        "{}",
        said.text
    );
    for bad in [fake.id("b", "Drafts", "other"), "garbage".to_owned()] {
        let said = delete(&server, &[ids[0].clone(), bad]).await;
        assert!(said.error && said.text.contains(NO_LETTER), "{}", said.text);
    }
    assert!(delete(&server, &[]).await.error);
    ids = (0..51).map(|_| ids[0].clone()).collect();
    let many = delete(&server, &ids).await;
    assert!(many.error && many.text.contains("50"), "{}", many.text);
    assert!(fake.deletes.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn drafts_go_to_the_host_and_the_answer_names_undo_only_with_the_right_to_order() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Drafts]);
    let ids = drafts(&fake, 2);
    let server = start(&fake).await;
    let said = delete(&server, &ids).await;
    assert_eq!(said.text, "Moved 2 drafts to the Trash.");
    assert_eq!(
        *fake.deletes.lock().unwrap(),
        [(
            "c1".to_owned(),
            vec![fake.row("a", "Drafts", "d1").id, fake.row("a", "Drafts", "d2").id]
        )]
    );
    let call = fake.calls.lock().unwrap()[0].clone();
    assert_eq!((call.outcome, call.letters, call.action), (Outcome::Done, 2, Some(1)));
    assert_eq!(call.mailbox.as_deref(), Some("a"));
    server.stop().await;

    let fake = Fake::writer(&["a"]);
    let ids = drafts(&fake, 1);
    let server = start(&fake).await;
    let said = delete(&server, &ids).await;
    assert_eq!(
        said.text,
        "Moved 1 draft to the Trash. To take it back, call undo with action 1."
    );
    server.stop().await;
}

#[tokio::test]
async fn a_declined_or_unanswered_question_is_journaled_as_such() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Drafts, Right::OthersDrafts]);
    let ids = drafts(&fake, 2);
    let server = start(&fake).await;
    for (answer, outcome, text) in [
        (
            NotDone::Declined,
            Outcome::Declined,
            "The user declined. Nothing was deleted.",
        ),
        (
            NotDone::Unanswered,
            Outcome::Unanswered,
            "The user did not answer in 5 minutes. Nothing was deleted.",
        ),
        (
            NotDone::Refused("The mailbox changed meanwhile. Search again.".into()),
            Outcome::Failed,
            "The mailbox changed meanwhile. Search again.",
        ),
    ] {
        *fake.deleted.lock().unwrap() = Some(Err(answer));
        let said = delete(&server, &ids).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, text);
        let call = fake.calls.lock().unwrap().pop().unwrap();
        assert_eq!(
            (call.tool.as_str(), call.outcome, call.action),
            ("delete_drafts", outcome, None)
        );
    }
    *fake.deleted.lock().unwrap() = Some(Ok(Changed {
        letters: 1,
        action: Some(4),
        left: Some("The mail server refused.".into()),
        asked: true,
    }));
    let said = delete(&server, &ids).await;
    assert_eq!(
        said.text,
        "Moved 1 of 2 drafts to the Trash. The rest stayed: The mail server refused."
    );
    assert_eq!(fake.calls.lock().unwrap().pop().unwrap().outcome, Outcome::Allowed);
    server.stop().await;
}

#[tokio::test]
async fn a_client_that_hangs_up_withdraws_the_wait_for_the_answer() {
    let fake = Fake::with(&["a"], &[Right::Read, Right::Drafts, Right::OthersDrafts]);
    let ids = drafts(&fake, 1);
    *fake.hold.lock().unwrap() = true;
    let server = start(&fake).await;
    let params = format!(r#""name":"delete_drafts","arguments":{{"ids":["{}"]}},"#, ids[0]);
    let (body, extra) = stateless("tools/call", &params);
    let (k, v) = auth();
    let mut headers = vec![
        (k, v.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("Mcp-Name", "delete_drafts"),
    ];
    headers.extend(extra.iter().map(|(k, v)| (*k, v.as_str())));
    let mut stream = TcpStream::connect(server.addr()).await.unwrap();
    let text = request(server.addr(), "POST", &headers, &body);
    stream.write_all(text.as_bytes()).await.unwrap();
    let asked = || !fake.deletes.lock().unwrap().is_empty();
    for _ in 0..200 {
        if asked() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(asked());
    drop(stream);
    for _ in 0..200 {
        if fake.withdrawn.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(fake.withdrawn.load(Ordering::SeqCst));
    server.stop().await;
}
