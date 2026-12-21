// The keys of commands an agent with the right to settings reads and changes: the work of `Host::keys` and
// `Host::change_keys`, and the taking back of such a change. The main window knows the commands, their titles and
// their default keys, so the host asks it; the host alone writes the settings.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use depesha_core::ErrorKind;
use depesha_mcp::{Grant, KeyInfo, KeyProblem, KeysChange, KeysDone, KeysNotDone, Right, SetNote};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
use tokio::sync::oneshot;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Told, Undoable, Undos, app_state, still_member};
use super::settings::{NO_RIGHT, event};
use crate::config::{Config, Settings};
use crate::error::CmdError;
use crate::state::{AppState, lock, update_locked};

const ANSWER_WAIT: Duration = Duration::from_secs(10);
const ASKS_MAX: usize = 100;
const SILENT: &str =
    "Depesha's main window did not answer. Keys can be read and changed while Depesha runs with its window.";
const UNREADABLE: &str = "The answer of Depesha's main window could not be read.";
const CHANGED_MEANWHILE: &str = "The keys changed meanwhile. Call read_keys and try again. Nothing was changed.";
const NOT_SAVED: &str = "The keys could not be saved. Nothing was changed.";
const NOTHING_CHANGED: &str = "Nothing was changed.";

// A command's entry of `keybindings.custom`; `None` is no entry, which gives it its default keys.
type Entry = Option<Vec<String>>;

// `keybindings.custom`: the user's keys by command.
type Custom = BTreeMap<String, Vec<String>>;

// The calls waiting for the window, by the number of their question; a late answer finds no one.
pub type Asks = Mutex<BTreeMap<u64, oneshot::Sender<Value>>>;

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Op<'a> {
    List,
    Check { command: &'a str, keys: &'a [String] },
}

/// What `mcp-keys` carries. Only the main window knows the commands, so the backend asks it and waits for `mcp_keys`.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpKeys<'a> {
    ask: u64,
    #[serde(flatten)]
    op: &'a Op<'a>,
}

// What the window answers to `check`: `KeyCheck` of src/plugin-api/index.ts.
#[derive(Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Check {
    Ok(Fit),
    Unknown(bool),
    Locked(bool),
    Bad {
        key: String,
    },
    Problem {
        key: String,
        kind: KeyProblem,
    },
    Conflict {
        key: String,
        other: String,
        #[serde(rename = "otherTitle")]
        other_title: String,
    },
}

#[derive(Deserialize, Debug, PartialEq)]
struct Fit {
    // As saved: the keys in force after the change.
    keys: Vec<String>,
    // Required: a missing entry is not a return to the defaults.
    #[serde(deserialize_with = "Option::deserialize")]
    entry: Entry,
    // The user's keys the window checked against.
    base: Custom,
}

fn window_ask(ask: u64, op: &Op<'_>) -> Value {
    json!(McpKeys { ask, op })
}

// Hands the window's answer to the call that waits for it; an unknown number is ignored.
pub(super) fn answered(asks: &Asks, ask: u64, answer: Value) {
    if let Some(waiting) = lock(asks).remove(&ask) {
        depesha_core::unheard(waiting.send(answer));
    }
}

// `tell` hands the payload to the window; `None` when no answer came within `wait`.
async fn ask_with(
    asks: &Asks,
    last: &AtomicU64,
    wait: Duration,
    op: &Op<'_>,
    tell: impl FnOnce(Value),
) -> Option<Value> {
    let (sender, receiver) = oneshot::channel();
    let ask = last.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut asks = lock(asks);
        asks.insert(ask, sender);
        while asks.len() > ASKS_MAX {
            asks.pop_first();
        }
    }
    tell(window_ask(ask, op));
    let answer = tokio::time::timeout(wait, receiver).await;
    lock(asks).remove(&ask);
    answer.ok()?.ok()
}

async fn ask(state: &AppState, op: &Op<'_>) -> Option<Value> {
    // Without the main window nobody would answer.
    state.app.get_webview_window("main")?;
    let tell = |payload| state.emit_main("mcp-keys", payload);
    ask_with(&state.mcp.keys, &state.mcp.ask_last, ANSWER_WAIT, op, tell).await
}

fn read<T: DeserializeOwned>(answer: Option<Value>) -> Result<T, String> {
    let answer = answer.ok_or_else(|| SILENT.to_owned())?;
    serde_json::from_value(answer).map_err(|e| {
        tracing::debug!(error = %e, "mcp: the window's answer about keys was not read");
        UNREADABLE.to_owned()
    })
}

fn verdict(check: Check) -> Result<Fit, KeysNotDone> {
    Err(match check {
        Check::Ok(fit) => return Ok(fit),
        Check::Unknown(true) => KeysNotDone::Unknown,
        Check::Locked(true) => KeysNotDone::Locked,
        Check::Bad { key } => KeysNotDone::Bad { key },
        Check::Problem { key, kind } => KeysNotDone::Problem { key, kind },
        Check::Conflict {
            key,
            other,
            other_title,
        } => KeysNotDone::Conflict {
            key,
            other,
            other_title,
        },
        Check::Unknown(false) | Check::Locked(false) => KeysNotDone::Refused(format!("{UNREADABLE} {NOTHING_CHANGED}")),
    })
}

// A change refused says nothing was changed; `read_keys` gives the same reasons without it.
fn checked(answer: Option<Value>) -> Result<Fit, KeysNotDone> {
    let check = read(answer).map_err(|why| format!("{why} {NOTHING_CHANGED}"))?;
    verdict(check)
}

pub(super) async fn list(app: AppHandle, client: Grant) -> Result<Vec<KeyInfo>, String> {
    if !client.may(Right::Settings) {
        return Err(NO_RIGHT.to_owned());
    }
    let state = app_state(&app)?;
    read(ask(&state, &Op::List).await)
}

// Runs to its end even when the call that asked for it is dropped: the change, its undo and its event are one.
pub(super) async fn change(app: AppHandle, client: Grant, change: KeysChange) -> Result<KeysDone, KeysNotDone> {
    tauri::async_runtime::spawn(async move { change_now(app, client, change).await })
        .await
        .map_err(|_| KeysNotDone::Refused(INTERRUPTED.to_owned()))?
}

async fn change_now(app: AppHandle, client: Grant, change: KeysChange) -> Result<KeysDone, KeysNotDone> {
    // The server checks this too; the settings do not rely on it.
    if !client.may(Right::Settings) {
        return Err(NO_RIGHT.to_owned().into());
    }
    let state = app_state(&app)?;
    let op = Op::Check {
        command: &change.command,
        keys: &change.keys,
    };
    let fit = checked(ask(&state, &op).await)?;
    // The config is written off the async threads.
    tauri::async_runtime::spawn_blocking(move || save(&state, &client, &change, fit))
        .await
        .map_err(|_| KeysNotDone::Refused(INTERRUPTED.to_owned()))?
}

fn save(state: &AppState, client: &Grant, change: &KeysChange, fit: Fit) -> Result<KeysDone, KeysNotDone> {
    if !still_member(state, client) {
        return Err(REVOKED.to_owned().into());
    }
    let Some((before, after)) = put_in(&state.config, &state.config_path, &change.command, &fit)? else {
        return Ok(KeysDone {
            action: None,
            keys: fit.keys,
        });
    };
    let (done, told) = settle(&mut lock(&state.mcp.undos), client, change, (before, after), fit);
    told.tell(state);
    Ok(done)
}

fn set_entry(custom: &mut Custom, command: &str, entry: Entry) {
    match entry {
        Some(keys) => {
            custom.insert(command.to_owned(), keys);
        }
        None => {
            custom.remove(command);
        }
    }
}

// The window found the keys free among the user's keys `fit.base`: they stay free only while those are the same.
// Answers the entry before and the user's keys after, or `None` when the command already has `fit.entry`.
fn put(settings: &mut Settings, command: &str, fit: &Fit) -> Result<Option<(Entry, Custom)>, &'static str> {
    let custom = &mut settings.keybindings.custom;
    if *custom != fit.base {
        return Err(CHANGED_MEANWHILE);
    }
    let before = custom.get(command).cloned();
    if before == fit.entry {
        return Ok(None);
    }
    set_entry(custom, command, fit.entry.clone());
    Ok(Some((before, custom.clone())))
}

// Under the lock of the config, which is written only when the entry changes.
fn put_in(config: &Mutex<Config>, path: &Path, command: &str, fit: &Fit) -> Result<Option<(Entry, Custom)>, String> {
    let mut outcome = Ok(None);
    let saved = update_locked(config, path, |settings| {
        outcome = put(settings, command, fit);
        match outcome {
            Ok(Some(_)) => Ok(()),
            _ => Err(CmdError::new(ErrorKind::Other, "nothing to write")),
        }
    });
    let done = outcome.map_err(str::to_owned)?;
    if done.is_some()
        && let Err(e) = saved
    {
        tracing::debug!(error = %e, "mcp: the keys were not saved");
        return Err(NOT_SAVED.to_owned());
    }
    Ok(done)
}

// Keeps the undo of a change and words what the windows are told.
fn settle(
    undos: &mut Undos,
    client: &Grant,
    change: &KeysChange,
    (before, after): (Entry, Custom),
    fit: Fit,
) -> (KeysDone, Told) {
    let action = undos.push(
        &client.client_id,
        Undoable::Keys {
            command: change.command.clone(),
            before,
            after,
        },
    );
    let note = SetNote::Keys {
        command: change.command.clone(),
        title: change.title.clone(),
        keys: fit.keys.clone(),
    };
    let told = Told {
        changed: "settings-changed",
        set: event(&note, &client.client_name, Some(action)),
    };
    let done = KeysDone {
        action: Some(action),
        keys: fit.keys,
    };
    (done, told)
}

// The entry goes back only while all the user's keys are as the agent left them: a change since may have given the
// entry's old keys to another command.
pub(super) fn restore(state: &AppState, command: &str, before: &Entry, after: &Custom) -> Result<(), NotUndone> {
    restore_in(&state.config, &state.config_path, command, before, after)?;
    state.emit("settings-changed", json!({}));
    Ok(())
}

fn restore_in(
    config: &Mutex<Config>,
    path: &Path,
    command: &str,
    before: &Entry,
    after: &Custom,
) -> Result<(), NotUndone> {
    let mut still = false;
    let saved = update_locked(config, path, |settings| {
        let custom = &mut settings.keybindings.custom;
        still = *custom == *after;
        if !still {
            return Err(CmdError::new(ErrorKind::Other, "nothing was put back"));
        }
        set_entry(custom, command, before.clone());
        Ok(())
    });
    if !still {
        return Err(NotUndone::Changed);
    }
    saved.map(|_| ()).map_err(NotUndone::Unsaved)
}

#[cfg(test)]
mod tests {
    use depesha_core::removed;
    use depesha_mcp::KeyGroup;

    use super::*;
    use crate::config;

    fn agent() -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Settings],
            accounts: vec!["a".into()],
        }
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| (*k).to_owned()).collect()
    }

    fn custom(entries: &[(&str, &[&str])]) -> Custom {
        entries
            .iter()
            .map(|(id, list)| ((*id).to_owned(), keys(list)))
            .collect()
    }

    fn settings_with(entries: &[(&str, &[&str])]) -> Settings {
        let mut settings = Settings::default();
        settings.keybindings.custom = custom(entries);
        settings
    }

    fn fit(now: &[&str], entry: Option<&[&str]>, base: &[(&str, &[&str])]) -> Fit {
        Fit {
            keys: keys(now),
            entry: entry.map(keys),
            base: custom(base),
        }
    }

    fn change(command: &str, title: &str, wanted: &[&str]) -> KeysChange {
        KeysChange {
            command: command.into(),
            title: title.into(),
            keys: keys(wanted),
        }
    }

    // A config file in a folder of its own, removed with the guard.
    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("depesha-keys-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> std::path::PathBuf {
            self.0.join("accounts.json")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            removed("remove the test folder", std::fs::remove_dir_all(&self.0));
        }
    }

    fn config_with(entries: &[(&str, &[&str])]) -> Mutex<Config> {
        Mutex::new(Config {
            settings: settings_with(entries),
            ..Config::default()
        })
    }

    #[test]
    fn the_window_is_asked_to_list_or_to_check() {
        assert_eq!(window_ask(7, &Op::List), json!({ "ask": 7, "op": "list" }));
        let wanted = keys(&["Ctrl+Q", "g"]);
        let check = Op::Check {
            command: "core.reply",
            keys: &wanted,
        };
        assert_eq!(
            window_ask(8, &check),
            json!({ "ask": 8, "op": "check", "command": "core.reply", "keys": ["Ctrl+Q", "g"] })
        );
    }

    #[tokio::test]
    async fn an_answer_in_time_reaches_the_call_and_none_is_a_refusal() {
        let (asks, last) = (Asks::default(), AtomicU64::new(4));
        let mut told = Value::Null;
        let answer = ask_with(&asks, &last, Duration::from_secs(5), &Op::List, |payload| {
            told = payload;
            answered(&asks, 5, json!([]));
        })
        .await;
        assert_eq!(told, json!({ "ask": 5, "op": "list" }));
        assert_eq!(answer, Some(json!([])));
        assert_eq!(read::<Vec<KeyInfo>>(answer), Ok(Vec::new()));

        let silent = ask_with(&asks, &last, Duration::from_millis(20), &Op::List, |_| ()).await;
        assert_eq!(silent, None);
        assert!(lock(&asks).is_empty(), "a question nobody answered stayed");
        assert_eq!(read::<Vec<KeyInfo>>(silent), Err(SILENT.to_owned()));
        answered(&asks, 6, json!([]));
    }

    #[test]
    fn the_list_is_read_as_the_window_gives_it() {
        let answer = json!([{
            "id": "snooze.open", "title": "Snooze", "keys": ["h"], "defaults": ["h"], "scope": "main",
            "group": "list", "owner": "snooze", "locked": false, "changed": false
        }]);
        assert_eq!(
            read::<Vec<KeyInfo>>(Some(answer)),
            Ok(vec![KeyInfo {
                id: "snooze.open".into(),
                title: "Snooze".into(),
                keys: keys(&["h"]),
                defaults: keys(&["h"]),
                group: KeyGroup::List,
                locked: false,
                changed: false,
            }])
        );
    }

    #[test]
    fn a_malformed_answer_is_a_refusal() {
        for answer in [
            json!({ "commands": [] }),
            json!([{ "id": "x", "title": "X" }]),
            json!([{ "id": "x", "title": "X", "keys": [], "defaults": [], "group": "nowhere", "locked": false, "changed": false }]),
            Value::Null,
        ] {
            assert_eq!(
                read::<Vec<KeyInfo>>(Some(answer.clone())),
                Err(UNREADABLE.to_owned()),
                "{answer}"
            );
        }
        for answer in [
            json!({ "ok": { "keys": ["q"], "base": {} } }),
            json!({ "ok": { "keys": ["q"], "entry": "q", "base": {} } }),
            json!({ "problem": { "key": "q", "kind": "other" } }),
            json!({ "unknown": true, "locked": true }),
            json!({ "maybe": true }),
            json!("ok"),
        ] {
            assert_eq!(
                read::<Check>(Some(answer.clone())),
                Err(UNREADABLE.to_owned()),
                "{answer}"
            );
        }
    }

    #[test]
    fn each_refusal_of_a_change_says_nothing_was_changed() {
        let refused = |why: &str| Err(KeysNotDone::Refused(why.to_owned()));
        assert_eq!(
            checked(None),
            refused(
                "Depesha's main window did not answer. Keys can be read and changed while Depesha runs with its \
                 window. Nothing was changed."
            )
        );
        for answer in [json!("ok"), json!({ "unknown": false }), json!({ "locked": false })] {
            assert_eq!(
                checked(Some(answer.clone())),
                refused("The answer of Depesha's main window could not be read. Nothing was changed."),
                "{answer}"
            );
        }
        let mut settings = settings_with(&[("core.reply", &["q"])]);
        assert_eq!(
            put(&mut settings, "core.archive", &fit(&["g"], Some(&["g"]), &[])),
            Err("The keys changed meanwhile. Call read_keys and try again. Nothing was changed.")
        );
        assert_eq!(
            read::<Vec<KeyInfo>>(None),
            Err("Depesha's main window did not answer. Keys can be read and changed while Depesha runs with its window."
                .to_owned())
        );
        assert_eq!(
            read::<Vec<KeyInfo>>(Some(json!("ok"))),
            Err("The answer of Depesha's main window could not be read.".to_owned())
        );
    }

    #[test]
    fn each_answer_of_the_check_is_read() {
        let verdict_of = |answer| verdict(read::<Check>(Some(answer)).unwrap());
        assert_eq!(
            verdict_of(json!({ "ok": { "keys": ["q"], "entry": ["q"], "base": { "core.archive": [] } } })),
            Ok(fit(&["q"], Some(&["q"]), &[("core.archive", &[])]))
        );
        assert_eq!(
            verdict_of(json!({ "ok": { "keys": ["r"], "entry": null, "base": {} } })),
            Ok(fit(&["r"], None, &[]))
        );
        assert_eq!(verdict_of(json!({ "unknown": true })), Err(KeysNotDone::Unknown));
        assert_eq!(verdict_of(json!({ "locked": true })), Err(KeysNotDone::Locked));
        assert_eq!(
            verdict_of(json!({ "bad": { "key": "Hyper+q" } })),
            Err(KeysNotDone::Bad { key: "Hyper+q".into() })
        );
        assert_eq!(
            verdict_of(json!({ "problem": { "key": "q", "kind": "letter" } })),
            Err(KeysNotDone::Problem {
                key: "q".into(),
                kind: KeyProblem::Letter
            })
        );
        assert_eq!(
            verdict_of(json!({ "conflict": { "key": "h", "other": "snooze.open", "otherTitle": "Snooze" } })),
            Err(KeysNotDone::Conflict {
                key: "h".into(),
                other: "snooze.open".into(),
                other_title: "Snooze".into(),
            })
        );
    }

    #[test]
    fn keys_checked_against_other_keys_are_not_written() {
        let dir = Dir::new("moved");
        let config = config_with(&[("core.reply", &["q"])]);
        let stale = fit(&["g"], Some(&["g"]), &[]);
        assert_eq!(
            put_in(&config, &dir.path(), "core.archive", &stale),
            Err(CHANGED_MEANWHILE.to_owned())
        );
        assert_eq!(lock(&config).settings, settings_with(&[("core.reply", &["q"])]));
        assert!(!dir.path().exists(), "a refused change was written");
    }

    #[test]
    fn free_keys_are_written_and_kept_for_undo_and_the_windows_are_told() {
        let dir = Dir::new("written");
        let config = config_with(&[("core.reply", &["q"])]);
        let wanted = fit(&["g"], Some(&["g"]), &[("core.reply", &["q"])]);
        let after = custom(&[("core.reply", &["q"]), ("core.archive", &["g"])]);
        let done = put_in(&config, &dir.path(), "core.archive", &wanted).unwrap();
        assert_eq!(done, Some((None, after.clone())));
        let written = config::load(&dir.path()).unwrap().config;
        assert_eq!(written.settings.keybindings.custom, after);
        assert_eq!(lock(&config).settings, written.settings);

        let mut undos = Undos::default();
        let (done, told) = settle(
            &mut undos,
            &agent(),
            &change("core.archive", "Archive", &["G"]),
            (None, after),
            wanted,
        );
        assert_eq!(
            done,
            KeysDone {
                action: Some(1),
                keys: keys(&["g"]),
            }
        );
        assert!(undos.has(1));
        assert_eq!(told.changed, "settings-changed");
        assert_eq!(
            told.set,
            json!({
                "action": 1, "client": "Agent", "what": "keys",
                "command": "core.archive", "title": "Archive", "keys": ["g"]
            })
        );
    }

    #[test]
    fn keys_the_command_already_has_write_nothing() {
        let dir = Dir::new("same");
        let config = config_with(&[("core.reply", &["q"])]);
        let same = fit(&["q"], Some(&["q"]), &[("core.reply", &["q"])]);
        assert_eq!(put_in(&config, &dir.path(), "core.reply", &same), Ok(None));
        let defaults = fit(&["a"], None, &[("core.reply", &["q"])]);
        assert_eq!(put_in(&config, &dir.path(), "core.archive", &defaults), Ok(None));
        assert!(!dir.path().exists(), "an unchanged entry was written");
    }

    #[test]
    fn a_null_entry_gives_the_command_its_defaults_again() {
        let mut settings = settings_with(&[("core.reply", &["q"]), ("core.archive", &[])]);
        let back = fit(&["r"], None, &[("core.reply", &["q"]), ("core.archive", &[])]);
        let defaults = custom(&[("core.archive", &[])]);
        assert_eq!(
            put(&mut settings, "core.reply", &back),
            Ok(Some((Some(keys(&["q"])), defaults.clone())))
        );
        assert_eq!(settings.keybindings.custom, defaults);
        let none = fit(&[], Some(&[]), &[("core.archive", &[])]);
        let no_keys = custom(&[("core.archive", &[]), ("core.reply", &[])]);
        assert_eq!(
            put(&mut settings, "core.reply", &none),
            Ok(Some((None, no_keys.clone())))
        );
        assert_eq!(settings.keybindings.custom, no_keys);
    }

    #[test]
    fn undo_is_refused_once_a_freed_key_went_to_another_command() {
        let dir = Dir::new("freed");
        let config = config_with(&[("core.reply", &["q"])]);
        let to_g = fit(&["g"], Some(&["g"]), &[("core.reply", &["q"])]);
        let (before, after) = put_in(&config, &dir.path(), "core.reply", &to_g).unwrap().unwrap();
        let taken = custom(&[("core.reply", &["g"]), ("core.archive", &["q"])]);
        lock(&config).settings.keybindings.custom = taken.clone();
        assert!(matches!(
            restore_in(&config, &dir.path(), "core.reply", &before, &after),
            Err(NotUndone::Changed)
        ));
        assert_eq!(lock(&config).settings.keybindings.custom, taken);
    }

    #[test]
    fn undo_right_after_the_change_puts_the_entry_back_once() {
        let dir = Dir::new("undo");
        let config = config_with(&[("core.reply", &["q"])]);
        let to_g = fit(&["g"], Some(&["g"]), &[("core.reply", &["q"])]);
        let (before, after) = put_in(&config, &dir.path(), "core.reply", &to_g).unwrap().unwrap();
        restore_in(&config, &dir.path(), "core.reply", &before, &after).unwrap_or_else(|_| panic!("not put back"));
        assert_eq!(
            lock(&config).settings.keybindings.custom,
            custom(&[("core.reply", &["q"])])
        );
        assert_eq!(
            config::load(&dir.path()).unwrap().config.settings.keybindings.custom,
            custom(&[("core.reply", &["q"])])
        );
        assert!(matches!(
            restore_in(&config, &dir.path(), "core.reply", &before, &after),
            Err(NotUndone::Changed)
        ));

        let config = config_with(&[]);
        let to_x = fit(&["x"], Some(&["x"]), &[]);
        let (before, after) = put_in(&config, &dir.path(), "core.archive", &to_x).unwrap().unwrap();
        restore_in(&config, &dir.path(), "core.archive", &before, &after).unwrap_or_else(|_| panic!("not put back"));
        assert!(lock(&config).settings.keybindings.custom.is_empty());
    }
}
