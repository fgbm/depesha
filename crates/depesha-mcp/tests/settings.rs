#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use chrono::{Local, NaiveDateTime, TimeZone};
use common::{CLOSED_SECRET, Fake, NO_MAILBOX, call_stateless, json_of, start, tool};
use depesha_mcp::{Outcome, PluginSwitch, Server, SetNote, SettingsDone};
use serde_json::{Value, json};

const CLOSED: [&str; 15] = [
    "updates",
    "autostart",
    "close_action",
    "background_without_tray",
    "tray_always",
    "attachments_dir",
    "oauth_clients",
    "disabled_extensions",
    "plugin_settings",
    "enabled_plugins",
    "disabled_plugins",
    "templates",
    "list_sort",
    "view_sorts",
    "keybindings",
];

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
    tool(server.addr(), "change_settings", &arguments.to_string()).await
}

/// What the host was last asked to set, by key.
fn asked(fake: &Fake) -> serde_json::Map<String, Value> {
    let changes = fake.setting_changes.lock().unwrap();
    changes.last().unwrap().1.settings.iter().cloned().collect()
}

#[tokio::test]
async fn only_a_client_with_the_right_to_settings_sees_the_tools_and_undo() {
    for fake in [Fake::new(&["a"]), Fake::writer(&["a"])] {
        let server = start(&fake).await;
        let names = listed(&server).await;
        assert!(!names.contains(&"read_settings".to_owned()), "{names:?}");
        assert!(!names.contains(&"change_settings".to_owned()), "{names:?}");
        let reply = call_stateless(
            server.addr(),
            "tools/call",
            r#""name":"change_settings","arguments":{"settings":{"theme":"dark"}},"#,
        )
        .await;
        assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
        assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::NoRight);
        assert!(fake.setting_changes.lock().unwrap().is_empty());
        server.stop().await;
    }

    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let names = listed(&server).await;
    for name in ["read_settings", "change_settings", "undo"] {
        assert!(names.contains(&name.to_owned()), "{name}");
    }
    for name in ["mark_letters", "move_letters", "write_draft"] {
        assert!(!names.contains(&name.to_owned()), "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn a_client_with_only_the_right_to_settings_may_undo() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = tool(server.addr(), "undo", r#"{"action":3}"#).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(*fake.undos.lock().unwrap(), [("c1".to_owned(), 3)]);
    server.stop().await;
}

#[tokio::test]
async fn closed_and_unknown_keys_and_plugins_are_refused_and_the_host_is_not_asked() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    for key in CLOSED {
        let said = change(&server, &json!({ "settings": { key: "x", "theme": "dark" } })).await;
        assert!(said.error, "{key}");
        assert_eq!(said.text, format!("{key} is closed to agents. Nothing was changed."));
    }
    let said = change(&server, &json!({ "settings": { "colour\u{202E}": "red" } })).await;
    assert_eq!(
        said.text,
        "Unknown setting colour. read_settings lists the settings you may change. Nothing was changed."
    );
    for (plugins, refusal) in [
        (
            json!({ "mcp": false }),
            "The plugin of agents is closed to agents. Nothing was changed.",
        ),
        (
            json!({ "nope": true }),
            "nope is not a built-in plugin. Nothing was changed.",
        ),
    ] {
        let said = change(&server, &json!({ "settings": { "theme": "dark" }, "plugins": plugins })).await;
        assert!(said.error);
        assert_eq!(said.text, refusal);
    }
    assert!(fake.setting_changes.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn a_bad_value_or_count_refuses_the_whole_call() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    for (key, value, refusal) in [
        (
            "bulk_ask_above",
            json!(0),
            "bulk_ask_above must be a whole number from 1 to 999.",
        ),
        (
            "bulk_ask_above",
            json!(1000),
            "bulk_ask_above must be a whole number from 1 to 999.",
        ),
        ("notify", json!("x"), "notify must be people, all or none."),
        (
            "work_days",
            json!([8]),
            "work_days must be a list of days from 1 (Monday) to 7 (Sunday), maybe empty.",
        ),
        (
            "day_start",
            json!("25:00"),
            "day_start must be a time as H:MM, from 0:00 to 23:59.",
        ),
        ("threads", json!("yes"), "threads must be true or false."),
        (
            "undo_send_secs",
            json!(15),
            "undo_send_secs must be 0, 5, 10, 20 or 30.",
        ),
        (
            "quota_levels",
            json!([90]),
            "quota_levels must be two whole numbers from 1 to 99, as [90, 95].",
        ),
        (
            "dnd_until",
            json!("soon"),
            "dnd_until must be local time like 2026-12-12 09:00. It also takes off or forever.",
        ),
    ] {
        let said = change(&server, &json!({ "settings": { "theme": "dark", key: value } })).await;
        assert!(said.error, "{key}");
        assert_eq!(said.text, format!("{refusal} Nothing was changed."), "{key}");
    }
    let refusal = "Give from 1 to 40 settings and plugins in one call. Nothing was changed.";
    assert_eq!(change(&server, &json!({})).await.text, refusal);
    assert_eq!(
        change(&server, &json!({ "settings": {}, "plugins": {} })).await.text,
        refusal
    );
    let many: serde_json::Map<String, Value> = (0..41).map(|n| (format!("k{n}"), json!(1))).collect();
    assert_eq!(change(&server, &json!({ "settings": many })).await.text, refusal);
    assert!(fake.setting_changes.lock().unwrap().is_empty());
    server.stop().await;
}

#[tokio::test]
async fn values_reach_the_host_as_the_settings_keep_them() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = change(
        &server,
        &json!({ "settings": {
            "notify": " ALL ", "work_days": [5, 1, 1, 3], "quota_levels": [95, 80], "day_start": "930",
            "undo_send_secs": "20", "offline": 90, "dnd_until": "forever", "threads": false
        } }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    let set = asked(&fake);
    assert_eq!(set["notify"], json!("all"));
    assert_eq!(set["work_days"], json!([1, 3, 5]));
    assert_eq!(set["quota_levels"], json!([80, 95]));
    assert_eq!(set["day_start"], json!("9:30"));
    assert_eq!(set["undo_send_secs"], json!(20));
    assert_eq!(set["offline"], json!("90"));
    assert_eq!(set["dnd_until"], json!(4_102_444_800_i64));
    assert_eq!(set["threads"], json!(false));
    assert_eq!(fake.setting_changes.lock().unwrap()[0].0, "c1");

    change(&server, &json!({ "settings": { "dnd_until": "Off" } })).await;
    assert_eq!(asked(&fake)["dnd_until"], json!(0));

    let later = (Local::now() + chrono::Duration::days(2))
        .format("%Y-%m-%d 09:00")
        .to_string();
    let naive = NaiveDateTime::parse_from_str(&later, "%Y-%m-%d %H:%M").unwrap();
    let at = Local.from_local_datetime(&naive).earliest().unwrap().timestamp();
    let said = change(&server, &json!({ "settings": { "dnd_until": later } })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(asked(&fake)["dnd_until"], json!(at));
    server.stop().await;
}

#[tokio::test]
async fn the_default_mailbox_is_one_the_agent_sees() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    for outside in ["b", "b@example.org", "Box b", "nobody"] {
        let said = change(&server, &json!({ "settings": { "default_account_id": outside } })).await;
        assert!(said.error, "{outside}");
        assert_eq!(said.text, format!("{NO_MAILBOX} Nothing was changed."), "{outside}");
    }
    assert!(fake.setting_changes.lock().unwrap().is_empty());
    change(
        &server,
        &json!({ "settings": { "default_account_id": "A@example.org" } }),
    )
    .await;
    assert_eq!(asked(&fake)["default_account_id"], json!("a"));
    change(&server, &json!({ "settings": { "default_account_id": "none" } })).await;
    assert_eq!(asked(&fake)["default_account_id"], Value::Null);
    server.stop().await;
}

#[tokio::test]
async fn a_default_mailbox_the_agent_does_not_see_stays_as_it_is() {
    let fake = Fake::settings(&["a"]);
    let hidden = |id: &str| {
        fake.view
            .lock()
            .unwrap()
            .values
            .insert("default_account_id".into(), json!(id));
    };
    hidden("b");
    let server = start(&fake).await;
    for wanted in [json!("a"), json!("none"), Value::Null] {
        let said = change(
            &server,
            &json!({ "settings": { "theme": "dark", "default_account_id": wanted } }),
        )
        .await;
        assert!(said.error, "{wanted}");
        assert_eq!(
            said.text, "The default mailbox is one you do not see. Nothing was changed.",
            "{wanted}"
        );
    }
    assert!(fake.setting_changes.lock().unwrap().is_empty());
    let said = change(&server, &json!({ "settings": { "theme": "dark" } })).await;
    assert!(!said.error, "{}", said.text);
    // A mailbox that is gone is no one's: read_settings shows such a default as none.
    hidden("gone");
    let said = change(&server, &json!({ "settings": { "default_account_id": "a" } })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(asked(&fake)["default_account_id"], json!("a"));
    server.stop().await;
}

#[tokio::test]
async fn the_end_of_do_not_disturb_as_read_is_taken_back_as_the_same_time() {
    let fake = Fake::settings(&["a"]);
    let later = (Local::now() + chrono::Duration::days(2))
        .format("%Y-%m-%d 09:00")
        .to_string();
    let naive = NaiveDateTime::parse_from_str(&later, "%Y-%m-%d %H:%M").unwrap();
    let at = Local.from_local_datetime(&naive).earliest().unwrap().timestamp();
    fake.view.lock().unwrap().values.insert("dnd_until".into(), json!(at));
    let server = start(&fake).await;
    let read = tool(server.addr(), "read_settings", "{}").await.text;
    let shown = read
        .lines()
        .find_map(|line| line.strip_prefix("dnd_until: "))
        .and_then(|line| line.split(" — ").next())
        .unwrap()
        .to_owned();
    let said = change(&server, &json!({ "settings": { "dnd_until": shown } })).await;
    assert!(!said.error, "{shown}: {}", said.text);
    assert_eq!(asked(&fake)["dnd_until"], json!(at), "{shown}");
    server.stop().await;
}

#[tokio::test]
async fn a_client_revoked_while_its_settings_are_read_gets_no_answer() {
    let fake = Fake::settings(&["a"]);
    *fake.revoke_in_settings.lock().unwrap() = true;
    let server = start(&fake).await;
    let reply = call_stateless(server.addr(), "tools/call", r#""name":"read_settings","arguments":{},"#).await;
    assert!(!reply.body.contains("notify"), "{}", reply.body);
    assert!(reply.body.contains("access was revoked"), "{}", reply.body);
    assert_eq!(fake.calls.lock().unwrap()[0].outcome, Outcome::Refused);
    server.stop().await;
}

#[tokio::test]
async fn the_settings_are_read_without_closed_keys_and_with_the_plugins() {
    let fake = Fake::settings(&["a"]);
    fake.view
        .lock()
        .unwrap()
        .values
        .insert("dnd_until".into(), json!(4_102_444_800_i64));
    let server = start(&fake).await;
    let said = tool(server.addr(), "read_settings", "{}").await;
    assert!(!said.error, "{}", said.text);
    let text = said.text;
    assert!(
        text.contains("notify: people — which new letters bring a notification"),
        "{text}"
    );
    assert!(text.contains("; allowed: people, all or none\n"), "{text}");
    assert!(text.contains("\nbulk_ask_above: 20 — "), "{text}");
    assert!(text.contains("\ndnd_until: forever — "), "{text}");
    assert!(text.contains("\ndefault_account_id: none — "), "{text}");
    assert!(text.contains("\nwork_days: [1,2,3,4,5] — "), "{text}");
    assert!(
        text.contains("Built-in plugins (on or off; switch them with change_settings plugins):\n"),
        "{text}"
    );
    assert!(text.contains("\nsnooze: on\n"), "{text}");
    assert!(text.contains("\ntypography: off\n"), "{text}");
    assert!(!text.contains("\nmcp:"), "{text}");
    assert!(
        !text.contains(CLOSED_SECRET) && !text.contains("/home/user/secret"),
        "{text}"
    );
    // The plugin `templates` shares its name with the closed key of the old templates.
    let (settings, _) = text.split_once("Built-in plugins").unwrap();
    for key in CLOSED {
        assert!(!settings.contains(&format!("\n{key}:")), "{key}: {text}");
    }
    assert!(text.ends_with(
        "Closed to agents: updates, start with the system, the closing of the window and the tray icon, the \
         attachments folder, sign-in keys, extensions and the plugin of agents."
    ));
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.tool.as_str(), call.outcome), ("read_settings", Outcome::Done));

    fake.view
        .lock()
        .unwrap()
        .values
        .insert("default_account_id".into(), json!("a"));
    let said = tool(server.addr(), "read_settings", "{}").await;
    assert!(
        said.text.contains("\ndefault_account_id: a@example.org — "),
        "{}",
        said.text
    );
    fake.view
        .lock()
        .unwrap()
        .values
        .insert("default_account_id".into(), json!("b"));
    let said = tool(server.addr(), "read_settings", "{}").await;
    assert!(
        said.text.contains("\ndefault_account_id: a mailbox you do not see — "),
        "{}",
        said.text
    );
    server.stop().await;
}

#[tokio::test]
async fn the_answer_names_the_undo_and_the_journal_keeps_what_was_set() {
    let fake = Fake::settings(&["a"]);
    let server = start(&fake).await;
    let said = change(
        &server,
        &json!({ "settings": { "notify": "none", "theme": "dark" }, "plugins": { "typography": true } }),
    )
    .await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(
        said.text,
        "Changed: notify, theme; plugins: typography on. To take it back, call undo with action 3."
    );
    assert_eq!(
        fake.setting_changes.lock().unwrap()[0].1.plugins,
        [("typography".to_owned(), true)]
    );
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!(
        (call.tool.as_str(), call.outcome, call.action, call.letters),
        ("change_settings", Outcome::Done, Some(3), 0)
    );
    assert_eq!(
        call.set,
        Some(SetNote::Settings {
            settings: vec!["notify".into(), "theme".into()],
            plugins: vec![PluginSwitch {
                id: "typography".into(),
                on: true
            }],
        })
    );
    assert_eq!(
        serde_json::to_value(call.set.unwrap()).unwrap(),
        json!({ "what": "settings", "settings": ["notify", "theme"], "plugins": [{ "id": "typography", "on": true }] })
    );
    server.stop().await;
}

#[tokio::test]
async fn a_change_to_what_already_is_has_no_action() {
    let fake = Fake::settings(&["a"]);
    *fake.settings_done.lock().unwrap() = Some(Ok(SettingsDone::default()));
    let server = start(&fake).await;
    let said = change(&server, &json!({ "settings": { "notify": "people" } })).await;
    assert!(!said.error, "{}", said.text);
    assert_eq!(said.text, "Nothing changed: the settings already are so.");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.action, call.set), (Outcome::Done, None, None));

    *fake.settings_done.lock().unwrap() = Some(Err("The settings could not be saved.".into()));
    let said = change(&server, &json!({ "settings": { "notify": "all" } })).await;
    assert!(said.error);
    assert_eq!(said.text, "The settings could not be saved.");
    let call = fake.calls.lock().unwrap().pop().unwrap();
    assert_eq!((call.outcome, call.set), (Outcome::Failed, None));
    server.stop().await;
}
