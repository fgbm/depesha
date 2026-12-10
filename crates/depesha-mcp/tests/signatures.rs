#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Fake, NO_MAILBOX, call_stateless, json_of, roles, start, tool};
use depesha_mcp::{Outcome, RuleChange, RuleDone, RuleView, SetNote, SignatureChange, SignatureDone, SignatureWrite};
use serde_json::{Value, json};

const TOOLS: [&str; 3] = ["write_signature", "delete_signature", "set_contact_rule"];
const ROLES: &str = " Now new letters get \"Work\" and replies get \"Short\".";

async fn call(fake: &Fake, server: &depesha_mcp::Server, name: &str, arguments: &Value) -> common::Tool {
    let said = tool(server.addr(), name, &arguments.to_string()).await;
    assert!(!fake.calls.lock().unwrap().is_empty());
    said
}

fn nothing_asked(fake: &Fake) {
    assert!(fake.signature_writes.lock().unwrap().is_empty());
    assert!(fake.signature_deletes.lock().unwrap().is_empty());
    assert!(fake.rule_changes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_tools_are_hidden_without_the_right_to_settings() {
    for fake in [Fake::new(&["a"]), Fake::writer(&["a"])] {
        let server = start(&fake).await;
        let list = call_stateless(server.addr(), "tools/list", "").await;
        let names: Vec<String> = json_of(&list)["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        for name in TOOLS {
            assert!(!names.contains(&name.to_owned()), "{name}");
            let params = format!(r#""name":"{name}","arguments":{{"email":"bob@example.org","format":"plain"}},"#);
            let reply = call_stateless(server.addr(), "tools/call", &params).await;
            assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
            assert_eq!(fake.calls.lock().unwrap().pop().unwrap().outcome, Outcome::NoRight);
        }
        nothing_asked(&fake);
        server.stop().await;
    }

    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    let tools = json_of(&list)["result"]["tools"].as_array().unwrap().clone();
    for name in TOOLS {
        assert!(tools.iter().any(|t| t["name"] == name), "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn a_mailbox_out_of_reach_is_refused_without_asking_the_host() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    for outside in ["b", "b@example.org", "Box b", "nobody"] {
        let said = call(
            &fake,
            &server,
            "write_signature",
            &json!({ "mailbox": outside, "name": "N", "text": "T" }),
        )
        .await;
        assert!(said.error, "{outside}");
        assert_eq!(said.text, NO_MAILBOX, "{outside}");
        let said = call(
            &fake,
            &server,
            "delete_signature",
            &json!({ "mailbox": outside, "signature": "s1" }),
        )
        .await;
        assert_eq!(said.text, NO_MAILBOX, "{outside}");
    }
    nothing_asked(&fake);
    server.stop().await;

    let fake = Fake::settings(&["a", "b"]);
    let server = start(&fake).await;
    let said = call(&fake, &server, "write_signature", &json!({ "name": "N", "text": "T" })).await;
    assert_eq!(
        said.text,
        "You have more than one mailbox: say which with mailbox. Call list_mailboxes."
    );
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn an_unknown_signature_is_refused_by_the_host_and_the_rules_are_not_read() {
    let fake = Fake::settings(&["a"]);
    *fake.settings_unread.lock().unwrap() = true;
    let server = start(&fake).await;
    let unknown = "No signature s9 in a@example.org. read_settings lists them.";
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s9", "name": "N", "text": "T" }),
    )
    .await;
    assert!(said.error);
    assert_eq!(said.text, unknown);
    let said = call(&fake, &server, "delete_signature", &json!({ "signature": " s9 " })).await;
    assert_eq!(said.text, unknown);
    assert_eq!(fake.signature_deletes.lock().unwrap()[0].2, "s9");
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s1", "name": "Work", "text": "Ivan" }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    let said = call(&fake, &server, "delete_signature", &json!({ "signature": "s2" })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(fake.signature_writes.lock().unwrap().len(), 2);
    server.stop().await;
}

#[tokio::test]
async fn a_name_text_or_html_out_of_limits_is_refused() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let name = "name must be from 1 to 100 characters. Nothing was changed.";
    let text = "text must be from 1 to 5000 characters. Nothing was changed.";
    for (arguments, refusal) in [
        (json!({ "name": "", "text": "T" }), name),
        (json!({ "name": " \u{200B} ", "text": "T" }), name),
        (json!({ "name": "x".repeat(101), "text": "T" }), name),
        (json!({ "name": "N", "text": " \n " }), text),
        (json!({ "name": "N", "text": "x".repeat(5001) }), text),
        (
            json!({ "name": "N", "text": "T", "html": "x".repeat(50_001) }),
            "html must be at most 50000 characters. Nothing was changed.",
        ),
    ] {
        let said = call(&fake, &server, "write_signature", &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
    }
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn a_write_needs_what_it_changes_and_html_comes_with_text() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let new = "name and text are needed for a new signature. Nothing was changed.";
    let html = "Give text with html: the plain version goes into plain-text letters. Nothing was changed.";
    let nothing = "Give what to change. Nothing was changed.";
    for (arguments, refusal) in [
        (json!({ "name": "N" }), new),
        (json!({ "text": "T", "for_new": true }), new),
        (json!({ "name": "N", "html": "<b>T</b>" }), new),
        (json!({ "signature": "s1", "html": "<b>T</b>" }), html),
        (json!({ "signature": "s1", "name": "Work", "html": "<b>T</b>" }), html),
        (json!({ "signature": "s1" }), nothing),
        (json!({ "signature": "s1", "html": " " }), nothing),
    ] {
        let said = call(&fake, &server, "write_signature", &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
    }
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn a_signature_changed_keeps_what_is_left_out_and_says_when_its_formatting_went() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let changed = |name: &str, plain: &str| {
        format!(
            "Changed the signature \"{name}\" of a@example.org.{plain} To take it back, call undo with action 5.{ROLES}"
        )
    };
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s2", "for_replies": true }),
    )
    .await;
    assert_eq!(said.text, changed("Short", ""));
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s1", "name": "Office" }),
    )
    .await;
    assert_eq!(said.text, changed("Office", ""));
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s1", "text": "Ivan" }),
    )
    .await;
    assert_eq!(said.text, changed("Work", " Its formatting is now plain text."));
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s1", "text": "Ivan", "html": "<b>Ivan</b>" }),
    )
    .await;
    assert_eq!(said.text, changed("Work", ""));
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "name": "Team", "text": "Ivan" }),
    )
    .await;
    assert_eq!(
        said.text,
        format!(
            "Added the signature \"Team\" to a@example.org. Its id is s3. To take it back, call undo with action 5.{ROLES}"
        )
    );
    let asked: Vec<_> = fake
        .signature_writes
        .lock()
        .unwrap()
        .iter()
        .map(|(_, w)| w.clone())
        .collect();
    let changing = |id: &str, name: Option<&str>, text: Option<&str>, html: Option<&str>| SignatureWrite {
        account_id: "a".into(),
        id: Some(id.into()),
        name: name.map(str::to_owned),
        text: text.map(str::to_owned),
        html: html.map(str::to_owned),
        for_new: None,
        for_replies: None,
    };
    assert_eq!(
        asked[..4],
        [
            SignatureWrite {
                for_replies: Some(true),
                ..changing("s2", None, None, None)
            },
            changing("s1", Some("Office"), None, None),
            changing("s1", None, Some("Ivan"), None),
            changing("s1", None, Some("Ivan"), Some("<b>Ivan</b>")),
        ]
    );
    server.stop().await;
}

#[tokio::test]
async fn a_rule_needs_a_part_known_values_and_an_address() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    for (arguments, refusal) in [
        (
            json!({ "email": "bob@example.org" }),
            "Give format, view or both. Nothing was changed.",
        ),
        (
            json!({ "email": "bob@example.org", "format": "x" }),
            "format must be plain, html, markdown or mailbox. Nothing was changed.",
        ),
        (
            json!({ "email": "bob@example.org", "view": "plain" }),
            "view must be html, markdown, text or mailbox. Nothing was changed.",
        ),
        (
            json!({ "email": "bob", "format": "plain" }),
            "email must be an address like a@b.org. Nothing was changed.",
        ),
        (
            json!({ "email": "bob@exa\u{200B}mple.org", "format": "plain" }),
            "email must be an address like a@b.org. Nothing was changed.",
        ),
    ] {
        let said = call(&fake, &server, "set_contact_rule", &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
    }
    nothing_asked(&fake);

    let said = call(
        &fake,
        &server,
        "set_contact_rule",
        &json!({ "email": " Bob@Example.org ", "format": "Mailbox", "view": "TEXT" }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        fake.rule_changes.lock().unwrap()[0],
        (
            "c1".to_owned(),
            RuleChange {
                email: "Bob@Example.org".into(),
                format: Some(String::new()),
                view: Some("text".into()),
            }
        )
    );
    server.stop().await;
}

#[tokio::test]
async fn read_settings_lists_the_signatures_of_the_agents_mailboxes_and_the_rules() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = tool(server.addr(), "read_settings", "{}").await;
    assert!(!said.error, "{}", said.text);
    let text = said.text;
    assert!(
        text.contains(
            "\nSignatures (change them with write_signature and delete_signature):\na@example.org:\n  \
             s1 \"Work\", for new letters: Ivan Petrov · Acme\n  s2 \"Short\", for replies: Ivan\n\n"
        ),
        "{text}"
    );
    assert!(
        !text.contains("\nb@example.org:") && !text.contains("Secret of b"),
        "{text}"
    );
    assert!(
        text.contains(
            "\nContact rules (change them with set_contact_rule):\nbob@example.org: format plain; view mailbox\n\
             eve@example.org: format mailbox; view text\n\nClosed to agents: "
        ),
        "{text}"
    );

    fake.view.lock().unwrap().rules = (0..205)
        .map(|n| RuleView {
            email: format!("p{n:03}@example.org"),
            format: "html".into(),
            view: String::new(),
        })
        .collect();
    let text = tool(server.addr(), "read_settings", "{}").await.text;
    assert_eq!(text.matches("@example.org: format html; view mailbox\n").count(), 200);
    assert!(
        text.contains(
            "\np199@example.org: format html; view mailbox\nand more: only the first 200 by address are listed\n"
        ),
        "{text}"
    );
    assert!(!text.contains("p200@"), "{text}");
    server.stop().await;
}

#[tokio::test]
async fn a_signature_written_or_deleted_names_the_undo_and_is_journaled() {
    let fake = Fake::settings(&["a", "b"]);
    let server = start(&fake).await;
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "mailbox": "Box b", "name": " Team ", "text": "Ivan\r\nTeam\n", "for_new": true }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        format!(
            "Added the signature \"Team\" to b@example.org. Its id is s3. To take it back, call undo with action 5.{ROLES}"
        )
    );
    assert_eq!(
        fake.signature_writes.lock().unwrap()[0],
        (
            "c1".to_owned(),
            SignatureWrite {
                account_id: "b".into(),
                id: None,
                name: Some("Team".into()),
                text: Some("Ivan\nTeam".into()),
                html: None,
                for_new: Some(true),
                for_replies: None,
            }
        )
    );
    let call_of = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (
            call_of.tool.as_str(),
            call_of.outcome,
            call_of.action,
            call_of.mailbox.as_deref()
        ),
        ("write_signature", Outcome::Done, Some(5), Some("b"))
    );
    let note = SetNote::Signature {
        mailbox: "b@example.org".into(),
        name: "Team".into(),
        change: SignatureChange::Added,
    };
    assert_eq!(call_of.set, Some(note.clone()));
    assert_eq!(
        serde_json::to_value(note).unwrap(),
        json!({ "what": "signature", "mailbox": "b@example.org", "name": "Team", "change": "added" })
    );

    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "mailbox": "a", "signature": "s1", "name": "Work", "text": "Ivan", "html": "<b>Ivan</b>", "for_replies": false }),
    )
    .await;
    assert_eq!(
        said.text,
        format!("Changed the signature \"Work\" of a@example.org. To take it back, call undo with action 5.{ROLES}")
    );
    let asked = fake.signature_writes.lock().unwrap()[1].1.clone();
    assert_eq!(
        (asked.id.as_deref(), asked.html.as_deref(), asked.for_replies),
        (Some("s1"), Some("<b>Ivan</b>"), Some(false))
    );

    let said = call(
        &fake,
        &server,
        "delete_signature",
        &json!({ "mailbox": "a@example.org", "signature": "s2" }),
    )
    .await;
    assert_eq!(
        said.text,
        format!("Deleted the signature \"Short\" of a@example.org. To take it back, call undo with action 5.{ROLES}")
    );
    assert_eq!(
        *fake.signature_deletes.lock().unwrap(),
        [("c1".to_owned(), "a".to_owned(), "s2".to_owned())]
    );
    let call_of = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(call_of.mailbox.as_deref(), Some("a"));
    assert_eq!(
        call_of.set,
        Some(SetNote::Signature {
            mailbox: "a@example.org".into(),
            name: "Short".into(),
            change: SignatureChange::Deleted,
        })
    );
    server.stop().await;
}

#[tokio::test]
async fn a_rule_set_names_the_undo_and_is_journaled() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = call(
        &fake,
        &server,
        "set_contact_rule",
        &json!({ "email": "bob@example.org", "format": "plain", "view": "text" }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Set the rule of bob@example.org: format plain; view text. To take it back, call undo with action 6."
    );
    let call_of = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call_of.tool.as_str(), call_of.outcome, call_of.action, call_of.mailbox),
        ("set_contact_rule", Outcome::Done, Some(6), None)
    );
    let note = SetNote::Rule {
        email: "bob@example.org".into(),
    };
    assert_eq!(call_of.set, Some(note.clone()));
    assert_eq!(
        serde_json::to_value(note).unwrap(),
        json!({ "what": "rule", "email": "bob@example.org" })
    );
    server.stop().await;
}

#[tokio::test]
async fn a_change_to_what_already_is_has_no_action_and_no_note() {
    let fake = Fake::settings(&["a"]);
    *fake.signature_done.lock().unwrap() = Some(Ok(SignatureDone {
        id: "s1".into(),
        name: "Work".into(),
        pictures_dropped: true,
        ..roles()
    }));
    *fake.rule_done.lock().unwrap() = Some(Ok(RuleDone {
        format: "plain".into(),
        ..RuleDone::default()
    }));
    let server = start(&fake).await;
    let said = call(
        &fake,
        &server,
        "write_signature",
        &json!({ "signature": "s1", "name": "Work", "text": "Ivan Petrov\nAcme" }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        format!(
            "Nothing changed: the signature already is so. Pictures that are not inline PNG, GIF, JPEG or WebP were \
             removed.{ROLES}"
        )
    );
    let call_of = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call_of.outcome, call_of.action, call_of.set),
        (Outcome::Done, None, None)
    );

    let said = call(
        &fake,
        &server,
        "set_contact_rule",
        &json!({ "email": "bob@example.org", "format": "plain" }),
    )
    .await;
    assert_eq!(said.text, "Nothing changed: the rule already is so.");
    let call_of = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call_of.action, call_of.set), (None, None));

    *fake.signature_done.lock().unwrap() = Some(Err("The signatures could not be saved. Nothing was changed.".into()));
    let said = call(&fake, &server, "delete_signature", &json!({ "signature": "s2" })).await;
    assert!(said.error);
    let call_of = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call_of.outcome, call_of.set), (Outcome::Failed, None));
    server.stop().await;
}
