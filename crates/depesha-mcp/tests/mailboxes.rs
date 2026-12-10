#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Fake, NO_MAILBOX, call_stateless, json_of, start, tool};
use depesha_mcp::{MailboxChange, MailboxDone, Outcome, Server, SetNote, WaitingChange};
use serde_json::{Value, json};

const TOOLS: [&str; 2] = ["read_mailbox", "change_mailbox"];

async fn listed(server: &Server) -> Vec<String> {
    let list = call_stateless(server.addr(), "tools/list", "").await;
    json_of(&list)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn change(server: &Server, arguments: &Value) -> common::Tool {
    tool(server.addr(), "change_mailbox", &arguments.to_string()).await
}

fn nothing_asked(fake: &Fake) {
    assert!(fake.mailbox_reads.lock().unwrap().is_empty());
    assert!(fake.mailbox_changes.lock().unwrap().is_empty());
}

fn last_change(fake: &Fake) -> MailboxChange {
    fake.mailbox_changes.lock().unwrap().last().unwrap().1.clone()
}

#[tokio::test]
async fn the_tools_are_hidden_without_the_right_to_mailboxes() {
    for fake in [Fake::new(&["a"]), Fake::writer(&["a"]), Fake::settings(&["a"])] {
        let server = start(&fake).await;
        let names = listed(&server).await;
        for name in TOOLS {
            assert!(!names.contains(&name.to_owned()), "{name}");
            let params = format!(r#""name":"{name}","arguments":{{"label":"Work"}},"#);
            let reply = call_stateless(server.addr(), "tools/call", &params).await;
            assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
            assert_eq!(fake.calls.lock().unwrap().pop().unwrap().outcome, Outcome::NoRight);
        }
        nothing_asked(&fake);
        server.stop().await;
    }

    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let names = listed(&server).await;
    for name in ["read_mailbox", "change_mailbox", "undo", "list_mailboxes"] {
        assert!(names.contains(&name.to_owned()), "{name}");
    }
    for name in ["read_settings", "change_settings", "write_signature", "move_letters"] {
        assert!(!names.contains(&name.to_owned()), "{name}");
    }
    let said = tool(server.addr(), "undo", r#"{"action":8}"#).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(*fake.undos.lock().unwrap(), [("c1".to_owned(), 8)]);
    server.stop().await;
}

#[tokio::test]
async fn a_mailbox_out_of_reach_is_refused_without_asking_the_host() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    for outside in ["b", "b@example.org", "Box b", "nobody"] {
        let said = tool(
            server.addr(),
            "read_mailbox",
            &json!({ "mailbox": outside }).to_string(),
        )
        .await;
        assert!(said.error, "{outside}");
        assert_eq!(said.text, NO_MAILBOX, "{outside}");
        let said = change(&server, &json!({ "mailbox": outside, "label": "Work" })).await;
        assert!(said.error, "{outside}");
        assert_eq!(said.text, NO_MAILBOX, "{outside}");
    }
    nothing_asked(&fake);
    server.stop().await;

    let fake = Fake::mailboxes(&["a", "b"]);
    let server = start(&fake).await;
    let more = "You have more than one mailbox: say which with mailbox. Call list_mailboxes.";
    assert_eq!(tool(server.addr(), "read_mailbox", "{}").await.text, more);
    assert_eq!(change(&server, &json!({ "label": "Work" })).await.text, more);
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn a_bad_value_refuses_the_whole_call() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let given = "Give at least one of label, color, display_name, save_sent_copy, compose_format, letter_view, \
                 waiting, trust_by_address, quota_warn and quota_limit_mb. Nothing was changed.";
    let folder = "waiting.folder must be a folder of this mailbox without a role, by its name from list_mailboxes, \
                  or empty for the default one. Nothing was changed.";
    for (arguments, refusal) in [
        (json!({}), given),
        (json!({ "mailbox": "a" }), given),
        (
            json!({ "label": "x".repeat(61), "color": "#3f7cc4" }),
            "label must be at most 60 characters. Nothing was changed.",
        ),
        (
            json!({ "display_name": "я".repeat(101) }),
            "display_name must be at most 100 characters. Nothing was changed.",
        ),
        (
            json!({ "label": "Work", "color": "blue" }),
            "color must be #rrggbb, like #3f7cc4, or none. Nothing was changed.",
        ),
        (
            json!({ "compose_format": "text" }),
            "compose_format must be plain, html, markdown or app. Nothing was changed.",
        ),
        (
            json!({ "letter_view": "sender" }),
            "letter_view must be html, markdown, text or app. Nothing was changed.",
        ),
        (
            json!({ "quota_limit_mb": 10_485_761 }),
            "quota_limit_mb must be 0 for the server's quota, or a whole number up to 10485760. Nothing was changed.",
        ),
        (
            json!({ "label": "Work", "waiting": {} }),
            "waiting needs park, folder or stop_to_archive. Nothing was changed.",
        ),
        (json!({ "waiting": { "folder": "INBOX" } }), folder),
        (json!({ "waiting": { "folder": "Calendar" } }), folder),
        (json!({ "waiting": { "folder": "Noselect" } }), folder),
        (json!({ "waiting": { "park": true, "folder": "Nowhere" } }), folder),
    ] {
        let said = change(&server, &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
        assert_eq!(fake.calls.lock().unwrap().pop().unwrap().outcome, Outcome::Failed);
    }
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn values_reach_the_host_as_the_mailbox_keeps_them() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let said = change(
        &server,
        &json!({
            "label": " Work\u{202E} ", "color": "#3F7CC4", "display_name": "", "save_sent_copy": false,
            "compose_format": "App", "letter_view": "TEXT", "waiting": { "park": true, "folder": " работа " },
            "trust_by_address": true, "quota_warn": false, "quota_limit_mb": 0
        }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        last_change(&fake),
        MailboxChange {
            account_id: "a".into(),
            label: Some("Work".into()),
            color: Some("#3f7cc4".into()),
            display_name: Some(String::new()),
            save_sent_copy: Some(false),
            compose_format: Some(String::new()),
            letter_view: Some("text".into()),
            waiting: Some(WaitingChange {
                park: Some(true),
                folder: Some("Work".into()),
                stop_to_archive: None,
            }),
            trust_by_address: Some(true),
            quota_warn: Some(false),
            quota_limit_mb: Some(0),
        }
    );
    for (folder, kept) in [("Work", "Work"), ("", ""), ("  ", "")] {
        change(&server, &json!({ "waiting": { "folder": folder } })).await;
        let waiting = last_change(&fake).waiting.unwrap();
        assert_eq!(waiting.folder.as_deref(), Some(kept), "{folder}");
        assert_eq!((waiting.park, waiting.stop_to_archive), (None, None));
    }
    change(
        &server,
        &json!({ "color": "none", "waiting": { "stop_to_archive": true } }),
    )
    .await;
    let asked = last_change(&fake);
    assert_eq!(asked.color.as_deref(), Some(""));
    assert_eq!(
        asked.waiting,
        Some(WaitingChange {
            stop_to_archive: Some(true),
            ..WaitingChange::default()
        })
    );
    server.stop().await;
}

#[tokio::test]
async fn read_mailbox_says_whether_the_password_is_saved_and_never_more() {
    let fake = Fake::mailboxes(&["a", "b"]);
    let server = start(&fake).await;
    let said = tool(server.addr(), "read_mailbox", r#"{"mailbox":"a@example.org"}"#).await;
    assert!(!said.error, "{}", said.text);
    let text = said.text;
    assert!(
        text.starts_with("Mailbox a@example.org.\n\nFields you may change with change_mailbox:\nlabel: \"Box a\" — "),
        "{text}"
    );
    assert!(text.contains("\ncolor: #3f7cc4 — "), "{text}");
    assert!(
        text.contains(
            "\nConnection (changed only in Depesha):\nkind: IMAP and SMTP with a password\naddress: a@example.org\n\
             login: a@example.org\nIMAP: imap.example.org:993 tls\nSMTP: smtp.example.org:465 tls\npassword: saved\n"
        ),
        "{text}"
    );
    assert!(text.ends_with("\n\nState: online"), "{text}");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (
            call.tool.as_str(),
            call.outcome,
            call.mailbox.as_deref(),
            call.action,
            call.set
        ),
        ("read_mailbox", Outcome::Done, Some("a"), None, None)
    );

    let text = tool(server.addr(), "read_mailbox", r#"{"mailbox":"b"}"#).await.text;
    assert!(
        text.contains("\nExchange: https://mail.example.org/EWS/Exchange.asmx\npassword: not saved\n"),
        "{text}"
    );
    assert!(
        text.ends_with(
            "State: paused, the user has to fix it in Depesha: No saved password: enter it in the account settings"
        ),
        "{text}"
    );
    assert_eq!(
        *fake.mailbox_reads.lock().unwrap(),
        [("c1".to_owned(), "a".to_owned()), ("c1".to_owned(), "b".to_owned())]
    );
    server.stop().await;
}

#[tokio::test]
async fn a_change_names_the_undo_and_is_journaled() {
    let fake = Fake::mailboxes(&["a", "b"]);
    let server = start(&fake).await;
    let said = change(
        &server,
        &json!({ "mailbox": "Box b", "label": "Work", "color": "#3f7cc4" }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Changed b@example.org: label, color. To take it back, call undo with action 8."
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.action, call.mailbox.as_deref()),
        ("change_mailbox", Outcome::Done, Some(8), Some("b"))
    );
    let note = SetNote::Mailbox {
        mailbox: "b@example.org".into(),
        fields: vec!["label".into(), "color".into()],
    };
    assert_eq!(call.set, Some(note.clone()));
    assert_eq!(
        serde_json::to_value(note).unwrap(),
        json!({ "what": "mailbox", "mailbox": "b@example.org", "fields": ["label", "color"] })
    );
    server.stop().await;
}

#[tokio::test]
async fn a_change_to_what_already_is_has_no_action_and_no_note() {
    let fake = Fake::mailboxes(&["a"]);
    *fake.mailbox_done.lock().unwrap() = Some(Ok(MailboxDone::default()));
    let server = start(&fake).await;
    let said = change(&server, &json!({ "label": "Box a" })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(said.text, "Nothing changed: the mailbox already is so.");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.outcome, call.action, call.set, call.mailbox.as_deref()),
        (Outcome::Done, None, None, Some("a"))
    );

    *fake.mailbox_done.lock().unwrap() = Some(Err("The mailbox could not be saved. Nothing was changed.".into()));
    let said = change(&server, &json!({ "label": "Work" })).await;
    assert!(said.error);
    assert_eq!(said.text, "The mailbox could not be saved. Nothing was changed.");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.action, call.set), (Outcome::Failed, None, None));
    server.stop().await;
}
