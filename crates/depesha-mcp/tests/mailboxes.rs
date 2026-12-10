#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Fake, NO_MAILBOX, call_stateless, json_of, start, tool};
use depesha_core::account::{Security, ServerConfig};
use depesha_mcp::{
    MailboxAdded, MailboxChange, MailboxDone, NewServers, NotDone, Outcome, Server, SetNote, SignInChange, UNENCRYPTED,
    WaitingChange,
};
use serde_json::{Value, json};

const TOOLS: [&str; 5] = [
    "read_mailbox",
    "change_mailbox",
    "add_mailbox",
    "change_mailbox_sign_in",
    "remove_mailbox",
];
/// A password no answer, journal entry or `Debug` may carry.
const PASSWORD: &str = "Tr0ub4dor-&3-sample";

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
    assert!(fake.mailbox_adds.lock().unwrap().is_empty());
    assert!(fake.sign_ins.lock().unwrap().is_empty());
    assert!(fake.mailbox_removes.lock().unwrap().is_empty());
}

async fn add(server: &Server, arguments: &Value) -> common::Tool {
    tool(server.addr(), "add_mailbox", &arguments.to_string()).await
}

async fn sign_in(server: &Server, arguments: &Value) -> common::Tool {
    tool(server.addr(), "change_mailbox_sign_in", &arguments.to_string()).await
}

async fn remove(server: &Server, arguments: &Value) -> common::Tool {
    tool(server.addr(), "remove_mailbox", &arguments.to_string()).await
}

fn imap(security: &str) -> Value {
    json!({ "host": "imap.example.org", "port": 993, "security": security })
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
    for name in [
        "read_mailbox",
        "change_mailbox",
        "add_mailbox",
        "change_mailbox_sign_in",
        "remove_mailbox",
        "undo",
        "list_mailboxes",
    ] {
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
        let said = remove(&server, &json!({ "mailbox": outside })).await;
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
            "\nConnection (change_mailbox_sign_in changes it):\nkind: IMAP and SMTP with a password\naddress: \
             a@example.org\n\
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

#[tokio::test]
async fn a_password_is_asked_as_text_and_the_servers_go_together() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    let tools = json_of(&list)["result"]["tools"].as_array().unwrap().clone();
    let schema = &tools.iter().find(|t| t["name"] == "add_mailbox").unwrap()["inputSchema"];
    assert_eq!(schema["properties"]["password"]["type"], "string", "{schema}");
    let required = schema["required"].as_array().unwrap();
    assert!(
        required.contains(&json!("email")) && required.contains(&json!("password")),
        "{schema}"
    );

    let said = add(&server, &json!({ "email": "new@example.org" })).await;
    assert!(said.error);
    assert!(said.text.ends_with("missing field `password`"), "{}", said.text);
    for given in [json!(739_182), json!(["x"])] {
        let said = add(&server, &json!({ "email": "new@example.org", "password": given })).await;
        assert!(said.error && !said.text.contains("739182"), "{}", said.text);
        assert!(said.text.ends_with("password must be text"), "{}", said.text);
    }

    let only = "Give both imap and smtp, or neither of them. Nothing was added.";
    for (arguments, refusal) in [
        (
            json!({ "email": "new@example.org", "password": "" }),
            "password must not be empty. Nothing was added.",
        ),
        (
            json!({ "email": "new", "password": PASSWORD }),
            "email must be an address, like name@example.org. Nothing was added.",
        ),
        (
            json!({ "email": "new@example.org", "password": PASSWORD, "imap": imap("tls") }),
            only,
        ),
        (
            json!({ "email": "new@example.org", "password": PASSWORD, "smtp": imap("tls") }),
            only,
        ),
        (
            json!({ "email": "new@example.org", "password": PASSWORD, "imap": imap("plain"), "smtp": imap("tls") }),
            UNENCRYPTED,
        ),
        (
            json!({ "email": "new@example.org", "password": PASSWORD, "imap": imap("tls"), "exchange": {} }),
            "Give exchange or imap and smtp, not both. Nothing was added.",
        ),
        (
            json!({ "email": "new@example.org", "password": PASSWORD, "exchange": {} }),
            "Give exchange with server, like mail.example.org: Depesha does not search for the Exchange server with \
             a password on an agent's behalf. Nothing was added.",
        ),
        (
            json!({ "email": "new@example.org", "password": PASSWORD, "exchange": { "server": "http://localhost" } }),
            UNENCRYPTED,
        ),
    ] {
        let said = add(&server, &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
        let call = fake.calls.lock().unwrap().pop().unwrap();
        assert_eq!((call.outcome, call.set, call.mailbox), (Outcome::Failed, None, None));
    }

    let none = "Give at least one of password, username, imap, smtp and exchange_server. Nothing was changed.";
    for (arguments, refusal) in [
        (json!({}), none),
        (json!({ "mailbox": "a" }), none),
        (json!({ "smtp": imap("Plain") }), UNENCRYPTED),
        (
            json!({ "exchange_server": "http://mail.example.org/EWS/Exchange.asmx" }),
            UNENCRYPTED,
        ),
        (json!({ "mailbox": "b", "password": PASSWORD }), NO_MAILBOX),
    ] {
        let said = sign_in(&server, &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
    }
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn an_added_mailbox_is_told_without_its_password_and_cannot_be_undone() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let said = add(
        &server,
        &json!({
            "email": " new@example.org ", "password": PASSWORD, "label": "Work",
            "imap": imap("TLS"), "smtp": { "host": "smtp.example.org", "port": 587, "security": "starttls" }
        }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Added new@example.org (IMAP and SMTP). Depesha is fetching its mail; read_mailbox shows its state. It \
         cannot be undone with undo; remove_mailbox asks the person."
    );
    let (client, new) = fake.mailbox_adds.lock().unwrap().pop().unwrap();
    assert_eq!(
        (client.as_str(), new.email.as_str(), new.label.as_str()),
        ("c1", "new@example.org", "Work")
    );
    assert_eq!(new.password.reveal(), PASSWORD);
    assert_eq!(
        new.servers,
        NewServers::Given {
            imap: ServerConfig::new("imap.example.org", 993, Security::Tls),
            smtp: ServerConfig::new("smtp.example.org", 587, Security::StartTls),
        }
    );
    assert!(!format!("{new:?}").contains(PASSWORD));
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert!(!format!("{call:?}").contains(PASSWORD));
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.action, call.mailbox.as_deref()),
        ("add_mailbox", Outcome::Done, None, Some("new-1"))
    );
    let note = call.set.unwrap();
    assert_eq!(
        serde_json::to_value(note).unwrap(),
        json!({ "what": "mailbox_added", "mailbox": "new@example.org" })
    );

    let said = add(
        &server,
        &json!({ "email": "x@example.org", "password": PASSWORD, "exchange": { "server": "mail.example.org" } }),
    )
    .await;
    assert!(
        said.text.starts_with("Added x@example.org (Exchange). "),
        "{}",
        said.text
    );
    assert_eq!(
        fake.mailbox_adds.lock().unwrap().pop().unwrap().1.servers,
        NewServers::Exchange {
            server: "mail.example.org".into()
        }
    );

    *fake.mailbox_added.lock().unwrap() = Some(Err("a@example.org is already in Depesha.".into()));
    let said = add(&server, &json!({ "email": "a@example.org", "password": PASSWORD })).await;
    assert!(said.error);
    assert_eq!(said.text, "a@example.org is already in Depesha.");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.set, call.mailbox), (Outcome::Failed, None, None));
    server.stop().await;
}

#[tokio::test]
async fn a_changed_sign_in_names_the_fields_and_never_the_password() {
    let fake = Fake::mailboxes(&["a", "b"]);
    let server = start(&fake).await;
    let said = sign_in(
        &server,
        &json!({ "mailbox": "Box a", "imap": imap("starttls"), "password": PASSWORD }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Changed the sign-in of a@example.org: password, imap. Depesha connects with it now. It cannot be undone \
         with undo."
    );
    assert!(!said.text.contains(PASSWORD));
    let (client, change) = fake.sign_ins.lock().unwrap().pop().unwrap();
    assert_eq!(client, "c1");
    assert_eq!(change.password.as_ref().map(|p| p.reveal()), Some(PASSWORD));
    assert_eq!(
        SignInChange {
            password: None,
            ..change.clone()
        },
        SignInChange {
            account_id: "a".into(),
            imap: Some(ServerConfig::new("imap.example.org", 993, Security::StartTls)),
            ..SignInChange::default()
        }
    );
    assert!(!format!("{change:?}").contains(PASSWORD));
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert!(!format!("{call:?}").contains(PASSWORD));
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.action, call.mailbox.as_deref()),
        ("change_mailbox_sign_in", Outcome::Done, None, Some("a"))
    );
    let note = call.set.unwrap();
    assert_eq!(
        serde_json::to_value(note).unwrap(),
        json!({ "what": "mailbox_sign_in", "mailbox": "a@example.org", "fields": ["password", "imap"] })
    );

    let refusal = "The server did not accept the login. Nothing was changed. Do not try the same password again: ask \
                   the person.";
    *fake.signed_in.lock().unwrap() = Some(Err(NotDone::Refused(refusal.into())));
    let said = sign_in(
        &server,
        &json!({ "mailbox": "b", "exchange_server": "mail.example.org" }),
    )
    .await;
    assert!(said.error);
    assert_eq!(said.text, refusal);
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.outcome, call.set, call.mailbox.as_deref()),
        (Outcome::Failed, None, Some("b"))
    );
    assert_eq!(
        fake.sign_ins
            .lock()
            .unwrap()
            .pop()
            .unwrap()
            .1
            .exchange_server
            .as_deref(),
        Some("mail.example.org")
    );
    server.stop().await;
}

#[tokio::test]
async fn a_mailbox_added_but_not_given_is_added_all_the_same() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    *fake.mailbox_added.lock().unwrap() = Some(Ok(MailboxAdded {
        account_id: "new-1".into(),
        address: "new@example.org".into(),
        exchange: false,
        given: false,
    }));
    let said = add(&server, &json!({ "email": "new@example.org", "password": PASSWORD })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Added new@example.org, but it could not be given to you. Ask the person to give it to you in Depesha."
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.mailbox.as_deref()), (Outcome::Done, Some("new-1")));
    assert_eq!(
        serde_json::to_value(call.set.unwrap()).unwrap(),
        json!({ "what": "mailbox_added", "mailbox": "new@example.org" })
    );
    server.stop().await;
}

#[tokio::test]
async fn a_new_server_for_a_mailbox_waits_for_the_user_and_says_the_answer() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    let tools = json_of(&list)["result"]["tools"].as_array().unwrap().clone();
    let found = tools.iter().find(|t| t["name"] == "change_mailbox_sign_in").unwrap();
    assert_eq!(found["annotations"]["destructiveHint"], json!(true), "{found}");
    assert!(
        found["description"].as_str().unwrap().contains("waits up to 5 minutes"),
        "{found}"
    );

    let arguments = json!({ "imap": imap("tls"), "password": PASSWORD });
    *fake.signed_in.lock().unwrap() = Some(Ok(true));
    let said = sign_in(&server, &arguments).await;
    assert!(!said.error, "{}", said.text);
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.tool.as_str(), call.outcome),
        ("change_mailbox_sign_in", Outcome::Allowed)
    );
    assert!(call.set.is_some());
    for (answer, outcome, text) in [
        (
            NotDone::Declined,
            Outcome::Declined,
            "The user did not allow changing the sign-in of a@example.org. Nothing was changed.",
        ),
        (
            NotDone::Unanswered,
            Outcome::Unanswered,
            "The user did not answer in 5 minutes. Nothing was changed.",
        ),
    ] {
        *fake.signed_in.lock().unwrap() = Some(Err(answer));
        let said = sign_in(&server, &arguments).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, text);
        let call = fake.calls.lock().unwrap().pop().unwrap();
        assert_eq!(
            (call.outcome, call.set, call.mailbox.as_deref()),
            (outcome, None, Some("a"))
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn a_removal_names_its_mailbox_even_when_there_is_one() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    let list = call_stateless(server.addr(), "tools/list", "").await;
    let tools = json_of(&list)["result"]["tools"].as_array().unwrap().clone();
    let found = tools.iter().find(|t| t["name"] == "remove_mailbox").unwrap();
    assert_eq!(found["inputSchema"]["required"], json!(["mailbox"]), "{found}");
    assert_eq!(
        (
            &found["annotations"]["destructiveHint"],
            &found["annotations"]["idempotentHint"]
        ),
        (&json!(true), &json!(false)),
        "{found}"
    );
    let said = remove(&server, &json!({})).await;
    assert!(said.error);
    assert!(said.text.ends_with("missing field `mailbox`"), "{}", said.text);
    nothing_asked(&fake);
    server.stop().await;
}

#[tokio::test]
async fn a_removed_mailbox_is_journaled_by_its_address_and_cannot_be_undone() {
    let fake = Fake::mailboxes(&["a", "b"]);
    let server = start(&fake).await;
    let said = remove(&server, &json!({ "mailbox": "Box b" })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Removed b@example.org from Depesha. The mail on its server stays. It cannot be undone with undo; \
         add_mailbox can add it again."
    );
    assert_eq!(
        *fake.mailbox_removes.lock().unwrap(),
        [("c1".to_owned(), "b".to_owned())]
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.action, call.mailbox.as_deref()),
        ("remove_mailbox", Outcome::Allowed, None, Some("b"))
    );
    assert_eq!(
        serde_json::to_value(call.set.unwrap()).unwrap(),
        json!({ "what": "mailbox_removed", "mailbox": "b@example.org" })
    );
    server.stop().await;
}

#[tokio::test]
async fn a_removal_declined_unanswered_or_refused_removes_nothing_and_says_so() {
    let fake = Fake::mailboxes(&["a"]);
    let server = start(&fake).await;
    for (answer, outcome, text) in [
        (
            NotDone::Declined,
            Outcome::Declined,
            "The user did not allow removing a@example.org. Nothing was removed.",
        ),
        (
            NotDone::Unanswered,
            Outcome::Unanswered,
            "The user did not answer in 5 minutes. Nothing was removed.",
        ),
        (
            NotDone::Refused("The user revoked your access.".into()),
            Outcome::Failed,
            "The user revoked your access.",
        ),
    ] {
        *fake.mailbox_removed.lock().unwrap() = Some(Err(answer));
        let said = remove(&server, &json!({ "mailbox": "a@example.org" })).await;
        assert!(said.error, "{}", said.text);
        assert_eq!(said.text, text);
        let call = fake.calls.lock().unwrap().pop().unwrap();
        assert_eq!(
            (call.tool.as_str(), call.outcome, call.set, call.mailbox.as_deref()),
            ("remove_mailbox", outcome, None, Some("a"))
        );
    }
    server.stop().await;
}
