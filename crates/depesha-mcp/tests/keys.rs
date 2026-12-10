#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Fake, call_stateless, json_of, start, tool};
use depesha_mcp::{KeyProblem, KeysChange, KeysDone, KeysNotDone, Outcome, Server, SetNote};
use serde_json::{Value, json};

const SILENT: &str =
    "Depesha's main window did not answer. Keys can be read and changed while Depesha runs with its window.";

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
    tool(server.addr(), "change_keys", &arguments.to_string()).await
}

fn last_call(fake: &Fake) -> depesha_mcp::Call {
    fake.calls.lock().unwrap().pop().unwrap()
}

#[tokio::test]
async fn only_a_client_with_the_right_to_settings_sees_the_keys() {
    for fake in [Fake::new(&["a"]), Fake::writer(&["a"]), Fake::mailboxes(&["a"])] {
        let server = start(&fake).await;
        let names = listed(&server).await;
        assert!(!names.contains(&"read_keys".to_owned()), "{names:?}");
        assert!(!names.contains(&"change_keys".to_owned()), "{names:?}");
        let reply = call_stateless(
            server.addr(),
            "tools/call",
            r#""name":"change_keys","arguments":{"command":"core.reply","keys":["q"]},"#,
        )
        .await;
        assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
        assert_eq!(last_call(&fake).outcome, Outcome::NoRight);
        assert!(fake.key_changes.lock().unwrap().is_empty());
        server.stop().await;
    }

    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let names = listed(&server).await;
    for name in ["read_keys", "change_keys", "undo"] {
        assert!(names.contains(&name.to_owned()), "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn the_limits_are_refused_without_asking_the_host() {
    let fake = Fake::settings(&["a"]);
    // Asked, the host would answer this instead of the refusal.
    *fake.key_list.lock().unwrap() = Err(SILENT.into());
    let server = start(&fake).await;
    let command = "command must be the id of a command from read_keys, at most 100 characters. Nothing was changed.";
    for (arguments, refusal) in [
        (json!({ "command": "", "keys": ["q"] }), command),
        (json!({ "command": "x".repeat(101), "keys": ["q"] }), command),
        (
            json!({ "command": "core.reply", "keys": ["a", "b", "c", "d", "e"] }),
            "Give at most 4 keys. Nothing was changed.",
        ),
        (
            json!({ "command": "core.reply", "keys": ["q", "x".repeat(41)] }),
            "Each key must be at most 40 characters. Nothing was changed.",
        ),
    ] {
        let said = change(&server, &arguments).await;
        assert!(said.error, "{arguments}");
        assert_eq!(said.text, refusal, "{arguments}");
    }
    assert!(fake.key_changes.lock().unwrap().is_empty());
    let longest = json!({ "command": "x".repeat(100), "keys": ["a", "b", "c", "x".repeat(40)] });
    assert_eq!(
        change(&server, &longest).await.text,
        format!("{SILENT} Nothing was changed.")
    );
    server.stop().await;
}

#[tokio::test]
async fn a_change_the_window_does_not_list_for_says_nothing_was_changed() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let unreadable = "The answer of Depesha's main window could not be read.";
    let no_right = "The settings need their own right. Nothing was changed.";
    for (listed, refusal) in [
        (SILENT.to_owned(), format!("{SILENT} Nothing was changed.")),
        (unreadable.to_owned(), format!("{unreadable} Nothing was changed.")),
        (no_right.to_owned(), no_right.to_owned()),
    ] {
        *fake.key_list.lock().unwrap() = Err(listed);
        let said = change(&server, &json!({ "command": "core.reply", "keys": ["q"] })).await;
        assert!(said.error, "{refusal}");
        assert_eq!(said.text, refusal);
    }
    assert!(fake.key_changes.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn the_keys_are_read_as_the_page_groups_them() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = tool(server.addr(), "read_keys", "{}").await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Keys of the commands of Depesha (change them with change_keys).\n\
         Keys are named as Depesha saves them: Mod is Ctrl, ⌘ on macOS. Give change_keys keys like Ctrl+K, Shift+R or \
         g; a Russian letter counts as the key it sits on.\n\
         \n\
         Everywhere (in the main window; the palette and printing in the letter window too):\n\
         core.palette — Command palette: Mod+k (default: Mod+k), cannot be changed\n\
         \n\
         List and letter (in the main window, when no text field has the focus):\n\
         core.reply — Reply: r (default: r)\n\
         core.reply-all — Reply all: Shift+r (default: a), changed\n\
         snooze.open — Snooze: h (default: h)\n\
         \n\
         Letter window (in the letter window only; single letters type into the text there):\n\
         core.send — Send: Mod+Enter (default: Mod+Enter)\n\
         \n\
         Other commands (from the command palette, in the main window):\n\
         core.print — Print: no key (default: none)\n"
    );
    let call = last_call(&fake);
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.set),
        ("read_keys", Outcome::Done, None)
    );

    *fake.key_list.lock().unwrap() = Err(SILENT.into());
    let said = tool(server.addr(), "read_keys", "{}").await;
    assert!(said.error);
    assert_eq!(said.text, SILENT);
    server.stop().await;
}

#[tokio::test]
async fn a_change_names_the_keys_and_the_undo_and_the_journal_keeps_it() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = change(&server, &json!({ "command": "snooze.open", "keys": ["z", "Shift+z"] })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Snooze (snooze.open) now has z, Shift+z. To take it back, call undo with action 9."
    );
    assert_eq!(
        fake.key_changes.lock().unwrap()[0],
        (
            "c1".to_owned(),
            KeysChange {
                command: "snooze.open".into(),
                title: "Snooze".into(),
                keys: vec!["z".into(), "Shift+z".into()],
            }
        )
    );
    let call = last_call(&fake);
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.action, call.letters),
        ("change_keys", Outcome::Done, Some(9), 0)
    );
    assert_eq!(
        serde_json::to_value(call.set.unwrap()).unwrap(),
        json!({ "what": "keys", "command": "snooze.open", "title": "Snooze", "keys": ["z", "Shift+z"] })
    );

    let said = change(&server, &json!({ "command": "core.reply", "keys": [] })).await;
    assert_eq!(
        said.text,
        "Reply (core.reply) now has no key. To take it back, call undo with action 9."
    );
    assert_eq!(
        last_call(&fake).set,
        Some(SetNote::Keys {
            command: "core.reply".into(),
            title: "Reply".into(),
            keys: vec![],
        })
    );
    server.stop().await;
}

#[tokio::test]
async fn keys_the_command_already_has_change_nothing() {
    let fake = Fake::settings(&["a"]);
    *fake.keys_done.lock().unwrap() = Some(Ok(KeysDone {
        action: None,
        keys: vec!["r".into()],
    }));
    let server = start(&fake).await;
    let said = change(&server, &json!({ "command": "core.reply", "keys": ["R"] })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(said.text, "Nothing changed: Reply already has these keys.");
    let call = last_call(&fake);
    assert_eq!((call.outcome, call.action, call.set), (Outcome::Done, None, None));
    server.stop().await;
}

#[tokio::test]
async fn a_command_the_window_does_not_list_is_not_asked_for() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = change(&server, &json!({ "command": "core.nope\u{202E}", "keys": ["q"] })).await;
    assert!(said.error);
    assert_eq!(said.text, "No command core.nope. Call read_keys. Nothing was changed.");
    assert!(fake.key_changes.lock().unwrap().is_empty());
    assert_eq!(last_call(&fake).outcome, Outcome::Failed);
    server.stop().await;
}

#[tokio::test]
async fn each_refusal_of_the_window_is_worded_for_the_agent() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let problem = |kind| KeysNotDone::Problem {
        key: "Mod+c".into(),
        kind,
    };
    for (command, why, text) in [
        (
            "core.reply",
            KeysNotDone::Unknown,
            "No command core.reply. Call read_keys. Nothing was changed.",
        ),
        (
            "core.palette",
            KeysNotDone::Locked,
            "Command palette keeps its key. Nothing was changed.",
        ),
        (
            "core.reply",
            KeysNotDone::Bad { key: "Hyper+q".into() },
            "Hyper+q is not a key. Write keys like Ctrl+K, Shift+R or g. Nothing was changed.",
        ),
        (
            "core.reply",
            problem(KeyProblem::System),
            "Mod+c stays with copy, paste and cut. Nothing was changed.",
        ),
        (
            "core.reply",
            problem(KeyProblem::Palette),
            "Mod+c opens the command palette. Nothing was changed.",
        ),
        (
            "core.send",
            KeysNotDone::Problem {
                key: "q".into(),
                kind: KeyProblem::Letter,
            },
            "Send works in the letter window, where q types text: use Ctrl or Alt with it. Nothing was changed.",
        ),
        (
            "core.reply",
            KeysNotDone::Conflict {
                key: "h".into(),
                other: "snooze.open".into(),
                other_title: "Snooze\u{202E}".into(),
            },
            "h is the key of Snooze (snooze.open). Take it off that command first, or choose another key. Nothing \
             was changed.",
        ),
        (
            "core.reply",
            KeysNotDone::Refused(
                "The keys changed meanwhile. Call read_keys and try again. Nothing was changed.".into(),
            ),
            "The keys changed meanwhile. Call read_keys and try again. Nothing was changed.",
        ),
    ] {
        *fake.keys_done.lock().unwrap() = Some(Err(why));
        let said = change(&server, &json!({ "command": command, "keys": ["q"] })).await;
        assert!(said.error, "{text}");
        assert_eq!(said.text, text);
        let call = last_call(&fake);
        assert_eq!(
            (call.outcome, call.action, call.set),
            (Outcome::Failed, None, None),
            "{text}"
        );
    }
    server.stop().await;
}
