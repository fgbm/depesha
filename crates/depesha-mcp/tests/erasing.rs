#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Body, Fake, NO_LETTER, call_stateless, json_of, letter, start, tool};
use depesha_mcp::{NotDone, Outcome, Right};

const BOB: &str = "Bob <bob@example.org>";
const ERASING: &[Right] = &[Right::Read, Right::DeleteForever];

/// Letters `m1`..`m<n>` in `folder` of `a`, and the ids that name them.
fn letters(fake: &Fake, folder: &str, n: u32) -> Vec<String> {
    (1..=n)
        .map(|k| {
            let mid = format!("{folder}{k}");
            fake.put("a", folder, k, &letter(BOB, "s", &mid, None, k, "x"), Body::Cached);
            fake.id("a", folder, &mid)
        })
        .collect()
}

async fn erase(server: &depesha_mcp::Server, ids: &[String]) -> common::Tool {
    let ids = serde_json::to_string(ids).unwrap();
    tool(server.addr(), "delete_forever", &format!(r#"{{"ids":{ids}}}"#)).await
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
    let ids = letters(&fake, "INBOX", 1);
    let server = start(&fake).await;
    assert!(!listed(&server).await.contains(&"delete_forever".to_owned()));
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        &format!(r#""name":"delete_forever","arguments":{{"ids":["{}"]}},"#, ids[0]),
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    assert!(fake.erases.lock().unwrap().is_empty());
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
    server.stop().await;

    let fake = Fake::with(&["a"], ERASING);
    let server = start(&fake).await;
    let tools = listed(&server).await;
    assert!(tools.contains(&"delete_forever".to_owned()));
    assert!(!tools.contains(&"delete_drafts".to_owned()));
    server.stop().await;
}

#[tokio::test]
async fn letters_of_two_folders_or_two_mailboxes_are_refused() {
    let fake = Fake::with(&["a", "b"], ERASING);
    let inbox = letters(&fake, "INBOX", 1);
    let archive = letters(&fake, "Archive", 1);
    fake.put("b", "INBOX", 1, &letter(BOB, "o", "other", None, 5, "x"), Body::Cached);
    let server = start(&fake).await;
    for second in [archive[0].clone(), fake.id("b", "INBOX", "other")] {
        let said = erase(&server, &[inbox[0].clone(), second]).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(
            said.text,
            "Letters of one folder of one mailbox at a time. Nothing was deleted."
        );
    }
    assert!(fake.erases.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn a_draft_is_refused_and_sent_to_delete_drafts() {
    let fake = Fake::with(&["a"], ERASING);
    let drafts = letters(&fake, "Drafts", 2);
    let inbox = letters(&fake, "INBOX", 1);
    let server = start(&fake).await;
    for ids in [drafts.clone(), vec![inbox[0].clone(), drafts[0].clone()]] {
        let said = erase(&server, &ids).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, "A draft is deleted with delete_drafts. Nothing was deleted.");
    }
    assert!(fake.erases.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn one_bad_id_or_a_wrong_count_refuses_the_whole_call() {
    let fake = Fake::with(&["a"], ERASING);
    let inbox = letters(&fake, "INBOX", 2);
    fake.put("a", "Trash", 1, &letter(BOB, "t", "trash", None, 6, "x"), Body::Cached);
    fake.put("b", "INBOX", 1, &letter(BOB, "o", "other", None, 5, "x"), Body::Cached);
    let server = start(&fake).await;
    for bad in [
        fake.id("a", "Trash", "trash"),
        fake.id("b", "INBOX", "other"),
        "garbage".to_owned(),
    ] {
        let said = erase(&server, &[inbox[0].clone(), bad]).await;
        assert!(said.error, "{}", said.text);
        assert!(
            said.text.contains("Letter number 2") && said.text.contains(NO_LETTER),
            "{}",
            said.text
        );
    }
    assert!(erase(&server, &[]).await.error);
    let many: Vec<String> = (0..51).map(|_| inbox[0].clone()).collect();
    let said = erase(&server, &many).await;
    assert!(said.error && said.text.contains("50"), "{}", said.text);
    assert!(fake.erases.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn letters_of_one_folder_go_to_the_host_and_the_journal_has_no_undo() {
    let fake = Fake::with(&["a"], ERASING);
    let ids = letters(&fake, "Archive", 2);
    let server = start(&fake).await;
    let said = erase(&server, &ids).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(said.text, "Deleted 2 letters for good.");
    assert_eq!(
        *fake.erases.lock().unwrap(),
        [(
            "c1".to_owned(),
            vec![
                fake.row("a", "Archive", "Archive1").id,
                fake.row("a", "Archive", "Archive2").id
            ]
        )]
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.letters, call.action),
        ("delete_forever", Outcome::Allowed, 2, None)
    );
    assert_eq!(call.mailbox.as_deref(), Some("a"));
    let said = erase(&server, &ids[..1]).await;
    assert_eq!(said.text, "Deleted 1 letter for good.");
    *fake.erased.lock().unwrap() = Some(Ok(1));
    let said = erase(&server, &ids).await;
    assert_eq!(said.text, "Deleted 1 of 2 letters for good. The rest stayed.");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.letters), (Outcome::Allowed, 1));
    server.stop().await;
}

#[tokio::test]
async fn a_declined_unanswered_or_refused_call_is_journaled_as_such() {
    let fake = Fake::with(&["a"], ERASING);
    let ids = letters(&fake, "INBOX", 2);
    let server = start(&fake).await;
    for (answer, outcome, letters, text) in [
        (
            NotDone::Declined,
            Outcome::Declined,
            2,
            "The user declined. Nothing was deleted.",
        ),
        (
            NotDone::Unanswered,
            Outcome::Unanswered,
            2,
            "The user did not answer in 5 minutes. Nothing was deleted.",
        ),
        (
            NotDone::Refused("The user revoked your access.".into()),
            Outcome::Failed,
            0,
            "The user revoked your access.",
        ),
    ] {
        *fake.erased.lock().unwrap() = Some(Err(answer));
        let said = erase(&server, &ids).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, text);
        let call = fake.calls.lock().unwrap().pop().unwrap();
        assert_eq!(
            (call.tool.as_str(), call.outcome, call.letters, call.action),
            ("delete_forever", outcome, letters, None)
        );
    }
    server.stop().await;
}
