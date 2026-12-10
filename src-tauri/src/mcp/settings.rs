//! The settings an agent with the right to them reads and changes: the work of `Host::settings` and
//! `Host::change_settings`, and the taking back of such a change.

use std::sync::Arc;

use chrono::Utc;
use depesha_core::ErrorKind;
use depesha_mcp::{
    BuiltinPlugin, Grant, PLUGIN, PluginSwitch, Right, SetNote, SettingsChange, SettingsDone, SettingsView,
    builtin_plugins, is_open,
};
use serde_json::{Map, Value, json};
use tauri::AppHandle;

use super::changes::{INTERRUPTED, NotUndone, REVOKED, Undoable, Undos, app_state, still_member};
use super::{rules, signatures};
use crate::commands::{apply_side_effects, merged_settings};
use crate::config::Settings;
use crate::error::{CmdError, CmdResult};
use crate::state::{AppState, lock};

pub(super) const NO_RIGHT: &str = "The settings need their own right. Nothing was changed.";
const CLOSED: &str = "That setting or plugin is closed to agents. Nothing was changed.";
const NOT_READ: &str = "The settings could not be read.";
const NOT_SAVED: &str = "The settings could not be saved. Nothing was changed.";
const NO_LIST: &str = "The list of built-in plugins could not be read.";
const HIDDEN_DEFAULT: &str = "The default mailbox is one you do not see. Nothing was changed.";
const DEFAULT_MAILBOX: &str = "default_account_id";
const QUIET: &str = "dnd_until";

/// What a change does: each key with its value before and after, each plugin with whether it was on before.
#[derive(Debug, Default, PartialEq)]
struct Diff {
    settings: Vec<(String, Value, Value)>,
    plugins: Vec<(String, bool)>,
}

impl Diff {
    fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.plugins.is_empty()
    }
}

/// On or off by the rule the window's plugin host follows (src/plugin-host/host.svelte.ts).
fn enabled(settings: &Settings, plugin: &BuiltinPlugin) -> bool {
    if plugin.default_off {
        settings.enabled_plugins.contains(&plugin.id)
    } else {
        !settings.disabled_plugins.contains(&plugin.id)
    }
}

/// Changes the one list that decides the plugin, as `setEnabled` in src/plugin-host/host.svelte.ts does.
fn switch(settings: &mut Settings, plugin: &BuiltinPlugin, on: bool) {
    let list = if plugin.default_off {
        &mut settings.enabled_plugins
    } else {
        &mut settings.disabled_plugins
    };
    list.retain(|id| id != &plugin.id);
    if on == plugin.default_off {
        list.push(plugin.id.clone());
    }
}

fn plugin<'a>(known: &'a [BuiltinPlugin], id: &str) -> Option<&'a BuiltinPlugin> {
    known.iter().find(|p| p.id == id)
}

/// Every key of the settings, as the config file keeps it.
fn values_of(settings: &Settings) -> CmdResult<Map<String, Value>> {
    match serde_json::to_value(settings) {
        Ok(Value::Object(values)) => Ok(values),
        Ok(_) => Err(CmdError::new(ErrorKind::Other, "the settings are not an object")),
        Err(e) => Err(CmdError::new(ErrorKind::Other, e.to_string())),
    }
}

fn view_of(settings: &Settings, known: &[BuiltinPlugin]) -> CmdResult<SettingsView> {
    let values = values_of(settings)?
        .into_iter()
        .filter(|(key, _)| is_open(key))
        .collect();
    let plugins = known.iter().map(|p| (p.id.clone(), enabled(settings, p))).collect();
    Ok(SettingsView {
        values,
        plugins,
        ..SettingsView::default()
    })
}

// The host's own check, whatever the server let through. `accounts` are all the user's mailboxes: a default that is
// gone is no one's.
fn refusal(
    settings: &Settings,
    change: &SettingsChange,
    client: &Grant,
    accounts: &[String],
    known: &[BuiltinPlugin],
) -> Option<&'static str> {
    let open = change.settings.iter().all(|(key, _)| is_open(key));
    let built_in = change
        .plugins
        .iter()
        .all(|(id, _)| id != PLUGIN && plugin(known, id).is_some());
    if !open || !built_in {
        return Some(CLOSED);
    }
    let hidden = settings
        .default_account_id
        .as_ref()
        .is_some_and(|id| !client.accounts.contains(id) && accounts.contains(id));
    let asked = change.settings.iter().any(|(key, _)| key == DEFAULT_MAILBOX);
    (hidden && asked).then_some(HIDDEN_DEFAULT)
}

// A «Do not disturb» that has ended is off, whatever time it still holds.
fn working(key: &str, value: &Value, now: i64) -> Value {
    match value.as_i64() {
        Some(until) if key == QUIET && until <= now => Value::from(0),
        _ => value.clone(),
    }
}

/// The keys and plugins of `change` that differ from `settings` at `now`, in Unix seconds.
fn differences(settings: &Settings, change: &SettingsChange, known: &[BuiltinPlugin], now: i64) -> CmdResult<Diff> {
    let values = values_of(settings)?;
    let mut diff = Diff::default();
    for (key, after) in &change.settings {
        let before = values.get(key).cloned().unwrap_or(Value::Null);
        if working(key, &before, now) != working(key, after, now) {
            diff.settings.push((key.clone(), before, after.clone()));
        }
    }
    for (id, on) in &change.plugins {
        let Some(found) = plugin(known, id) else {
            continue;
        };
        let was = enabled(settings, found);
        if was != *on {
            diff.plugins.push((id.clone(), was));
        }
    }
    Ok(diff)
}

/// Sets every key of `diff` to its value after and switches every plugin of it over.
fn apply(settings: &mut Settings, diff: &Diff, known: &[BuiltinPlugin]) -> CmdResult<()> {
    let patch: Map<String, Value> = diff
        .settings
        .iter()
        .map(|(key, _, after)| (key.clone(), after.clone()))
        .collect();
    let mut merged = merged_settings(settings, Value::Object(patch))?;
    for (id, was) in &diff.plugins {
        if let Some(found) = plugin(known, id) {
            switch(&mut merged, found, !was);
        }
    }
    *settings = merged;
    Ok(())
}

/// Applies what of `change` differs from `settings`, and answers that.
fn changed(settings: &mut Settings, change: &SettingsChange, known: &[BuiltinPlugin], now: i64) -> CmdResult<Diff> {
    let diff = differences(settings, change, known, now)?;
    if !diff.is_empty() {
        apply(settings, &diff, known)?;
    }
    Ok(diff)
}

/// Keeps the undo of a change and words its `mcp-set` event; `None` when nothing changed.
fn settle(undos: &mut Undos, client: &Grant, diff: Diff) -> Option<(SettingsDone, Value)> {
    if diff.is_empty() {
        return None;
    }
    let keys: Vec<String> = diff.settings.iter().map(|(key, _, _)| key.clone()).collect();
    let switched: Vec<(String, bool)> = diff.plugins.iter().map(|(id, was)| (id.clone(), !was)).collect();
    let action = undos.push(
        &client.client_id,
        Undoable::Settings {
            settings: diff.settings,
            plugins: diff.plugins,
        },
    );
    let note = SetNote::Settings {
        settings: keys.clone(),
        plugins: switched
            .iter()
            .map(|(id, on)| PluginSwitch {
                id: id.clone(),
                on: *on,
            })
            .collect(),
    };
    let event = event(&note, &client.client_name, Some(action));
    let done = SettingsDone {
        action: Some(action),
        settings: keys,
        plugins: switched,
    };
    Some((done, event))
}

/// The note flattened, with the action and the agent's name beside it.
pub(super) fn event(note: &SetNote, client: &str, action: Option<u64>) -> Value {
    let mut payload = serde_json::to_value(note).unwrap_or_else(|_| json!({}));
    if let Value::Object(fields) = &mut payload {
        fields.insert("action".into(), json!(action));
        fields.insert("client".into(), json!(client));
    }
    payload
}

/// Puts back each key and plugin that is still as the agent set it; `NotUndone::Changed` when none is.
fn put_back(
    settings: &mut Settings,
    changed: &[(String, Value, Value)],
    switched: &[(String, bool)],
    known: &[BuiltinPlugin],
) -> Result<(), NotUndone> {
    let values = values_of(settings).map_err(NotUndone::Unfit)?;
    let back = Diff {
        settings: changed
            .iter()
            .filter(|(key, _, set)| values.get(key) == Some(set))
            .map(|(key, was, set)| (key.clone(), set.clone(), was.clone()))
            .collect(),
        plugins: switched
            .iter()
            .filter(|(id, was)| plugin(known, id).is_some_and(|p| enabled(settings, p) != *was))
            .map(|(id, was)| (id.clone(), !was))
            .collect(),
    };
    if back.is_empty() {
        return Err(NotUndone::Changed);
    }
    apply(settings, &back, known).map_err(NotUndone::Unfit)
}

/// With the signatures of the client's mailboxes and the rules of contacts, which are read from the mail cache.
pub(super) async fn view(app: AppHandle, client: Grant) -> Result<SettingsView, String> {
    if !client.may(Right::Settings) {
        return Err(NO_RIGHT.to_owned());
    }
    let known = builtin_plugins().ok_or_else(|| NO_LIST.to_owned())?;
    let state = app_state(&app)?;
    let mut view = view_of(&state.settings(), known).map_err(|e| {
        tracing::debug!(error = %e, "mcp: the settings were not read");
        NOT_READ.to_owned()
    })?;
    view.signatures = signatures::of(&state.accounts(), &client);
    let store = state.store.clone();
    view.rules = tauri::async_runtime::spawn_blocking(move || rules::all(&store))
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
        .map_err(|e| {
            tracing::debug!(error = %e, "mcp: the rules of contacts were not read");
            NOT_READ.to_owned()
        })?;
    Ok(view)
}

/// Runs to its end even when the call that asked for it is dropped: the change, its undo and its event are one.
pub(super) async fn change(app: AppHandle, client: Grant, change: SettingsChange) -> Result<SettingsDone, String> {
    tauri::async_runtime::spawn_blocking(move || change_now(&app, &client, &change))
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
}

fn change_now(app: &AppHandle, client: &Grant, change: &SettingsChange) -> Result<SettingsDone, String> {
    // The server checks all of this too; the settings do not rely on it.
    if !client.may(Right::Settings) {
        return Err(NO_RIGHT.to_owned());
    }
    let known = builtin_plugins().ok_or_else(|| NO_LIST.to_owned())?;
    let state = app_state(app)?;
    let accounts: Vec<String> = state.accounts().into_iter().map(|a| a.id).collect();
    let before = state.settings();
    if let Some(why) = refusal(&before, change, client, &accounts, known) {
        return Err(why.to_owned());
    }
    if !still_member(&state, client) {
        return Err(REVOKED.to_owned());
    }
    let now = Utc::now().timestamp();
    if differences(&before, change, known, now).is_ok_and(|diff| diff.is_empty()) {
        return Ok(SettingsDone::default());
    }
    let (mut diff, mut refused) = (Diff::default(), None);
    let after = state.update_settings(|settings| {
        // Again under the lock: the user may have chosen another default mailbox meanwhile.
        if let Some(why) = refusal(settings, change, client, &accounts, known) {
            refused = Some(why);
            return Err(CmdError::new(ErrorKind::BadRequest, why));
        }
        diff = changed(settings, change, known, now)?;
        Ok(())
    });
    if let Some(why) = refused {
        return Err(why.to_owned());
    }
    let after = after.map_err(|e| {
        tracing::debug!(error = %e, "mcp: the settings were not changed");
        NOT_SAVED.to_owned()
    })?;
    let Some((done, event)) = settle(&mut lock(&state.mcp.undos), client, diff) else {
        return Ok(SettingsDone::default());
    };
    apply_side_effects(&state, before, after);
    state.emit_main("mcp-set", event);
    Ok(done)
}

/// Takes back a change of the settings under one write, with the side effects a change has.
pub(super) async fn restore(
    state: Arc<AppState>,
    changed: Vec<(String, Value, Value)>,
    switched: Vec<(String, bool)>,
) -> Result<(), NotUndone> {
    tauri::async_runtime::spawn_blocking(move || restore_now(&state, &changed, &switched))
        .await
        .map_err(|_| NotUndone::Interrupted)?
}

fn restore_now(
    state: &AppState,
    changed: &[(String, Value, Value)],
    switched: &[(String, bool)],
) -> Result<(), NotUndone> {
    let known = builtin_plugins().unwrap_or_default();
    let before = state.settings();
    let mut refused = None;
    // A refusal of `put_back` leaves the config unwritten.
    let after = state.update_settings(|settings| {
        put_back(settings, changed, switched, known).map_err(|why| {
            refused = Some(why);
            CmdError::new(ErrorKind::Other, "nothing was put back")
        })
    });
    if let Some(why) = refused {
        return Err(why);
    }
    let after = after.map_err(NotUndone::Unsaved)?;
    apply_side_effects(state, before, after);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> &'static [BuiltinPlugin] {
        builtin_plugins().unwrap()
    }

    fn found(id: &str) -> &'static BuiltinPlugin {
        plugin(known(), id).unwrap()
    }

    const NOW: i64 = 1_000;

    fn agent() -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Settings],
            accounts: vec!["a".into()],
        }
    }

    fn asking(settings: &[(&str, Value)], plugins: &[(&str, bool)]) -> SettingsChange {
        SettingsChange {
            settings: settings.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect(),
            plugins: plugins.iter().map(|(id, on)| ((*id).to_owned(), *on)).collect(),
        }
    }

    #[test]
    fn every_open_key_is_a_setting_and_no_closed_one_is_open() {
        let values = values_of(&Settings::default()).unwrap();
        for key in depesha_mcp::open_keys() {
            assert!(values.contains_key(key), "{key}");
        }
        for key in [
            "attachments_dir",
            "oauth_clients",
            "enabled_plugins",
            "disabled_plugins",
            "plugin_settings",
            "keybindings",
            "autostart",
            "updates",
        ] {
            assert!(!is_open(key), "{key}");
        }
        let view = view_of(&Settings::default(), known()).unwrap();
        assert!(view.values.keys().all(|key| is_open(key)));
        assert_eq!(view.values.len(), depesha_mcp::open_keys().count());
        let ids: Vec<&str> = view.plugins.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, known().iter().map(|p| p.id.as_str()).collect::<Vec<_>>());
    }

    #[test]
    fn a_plugin_off_by_default_is_on_only_while_listed_as_enabled() {
        let typography = found("typography");
        assert!(typography.default_off);
        let mut settings = Settings::default();
        assert!(!enabled(&settings, typography));
        switch(&mut settings, typography, true);
        assert!(enabled(&settings, typography));
        assert_eq!(settings.enabled_plugins, ["typography"]);
        assert!(settings.disabled_plugins.is_empty());
        switch(&mut settings, typography, true);
        assert_eq!(settings.enabled_plugins, ["typography"]);
        switch(&mut settings, typography, false);
        assert!(!enabled(&settings, typography));
        assert!(settings.enabled_plugins.is_empty() && settings.disabled_plugins.is_empty());
    }

    #[test]
    fn a_plugin_on_by_default_is_off_only_while_listed_as_disabled() {
        let snooze = found("snooze");
        assert!(!snooze.default_off);
        let mut settings = Settings::default();
        assert!(enabled(&settings, snooze));
        switch(&mut settings, snooze, false);
        assert!(!enabled(&settings, snooze));
        assert_eq!(settings.disabled_plugins, ["snooze"]);
        assert!(settings.enabled_plugins.is_empty());
        switch(&mut settings, snooze, true);
        assert!(enabled(&settings, snooze));
        assert!(settings.enabled_plugins.is_empty() && settings.disabled_plugins.is_empty());
    }

    #[test]
    fn a_change_to_what_already_is_keeps_no_undo_and_tells_nothing() {
        let mut settings = Settings::default();
        let same = asking(
            &[("notify", json!("people")), ("work_days", json!([1, 2, 3, 4, 5]))],
            &[("typography", false), ("snooze", true)],
        );
        let diff = changed(&mut settings, &same, known(), NOW).unwrap();
        assert!(diff.is_empty());
        assert_eq!(settings, Settings::default());
        let mut undos = Undos::default();
        assert!(settle(&mut undos, &agent(), diff).is_none());
        assert!(!undos.has(1));
    }

    #[test]
    fn a_change_keeps_its_undo_and_tells_the_window() {
        let mut settings = Settings::default();
        let wanted = asking(
            &[("notify", json!("all")), ("theme", json!("system"))],
            &[("typography", true)],
        );
        let diff = changed(&mut settings, &wanted, known(), NOW).unwrap();
        assert_eq!(
            diff,
            Diff {
                settings: vec![("notify".into(), json!("people"), json!("all"))],
                plugins: vec![("typography".into(), false)],
            }
        );
        assert_eq!(settings.notify, "all");
        assert_eq!(settings.enabled_plugins, ["typography"]);
        let mut undos = Undos::default();
        let (done, event) = settle(&mut undos, &agent(), diff).unwrap();
        assert_eq!(
            done,
            SettingsDone {
                action: Some(1),
                settings: vec!["notify".into()],
                plugins: vec![("typography".into(), true)],
            }
        );
        assert!(undos.has(1));
        assert_eq!(
            event,
            json!({
                "action": 1, "client": "Agent", "what": "settings",
                "settings": ["notify"], "plugins": [{ "id": "typography", "on": true }]
            })
        );
    }

    #[test]
    fn a_do_not_disturb_that_has_ended_is_already_off() {
        let mut settings = Settings {
            dnd_until: NOW,
            ..Settings::default()
        };
        let off = asking(&[("dnd_until", json!(0))], &[]);
        let diff = changed(&mut settings, &off, known(), NOW).unwrap();
        assert!(diff.is_empty(), "{diff:?}");
        assert_eq!(settings.dnd_until, NOW);
        settings.dnd_until = NOW + 1;
        let diff = changed(&mut settings, &off, known(), NOW).unwrap();
        assert_eq!(diff.settings, [("dnd_until".to_owned(), json!(NOW + 1), json!(0))]);
        assert_eq!(settings.dnd_until, 0);
    }

    #[test]
    fn the_host_refuses_a_closed_key_or_plugin_the_server_let_through() {
        let settings = Settings::default();
        let accounts = ["a".to_owned(), "b".to_owned()];
        for change in [
            asking(&[("attachments_dir", json!("/tmp"))], &[]),
            asking(&[("theme", json!("dark")), ("oauth_clients", json!({}))], &[]),
            asking(&[("nope", json!(1))], &[]),
            asking(&[], &[(PLUGIN, false)]),
            asking(&[("theme", json!("dark"))], &[("nope", true)]),
        ] {
            assert_eq!(
                refusal(&settings, &change, &agent(), &accounts, known()),
                Some(CLOSED),
                "{:?} {:?}",
                change.settings,
                change.plugins
            );
        }
        let open = asking(&[("theme", json!("dark"))], &[("typography", true)]);
        assert_eq!(refusal(&settings, &open, &agent(), &accounts, known()), None);
    }

    #[test]
    fn the_host_keeps_a_default_mailbox_the_client_does_not_see() {
        let accounts = ["a".to_owned(), "b".to_owned()];
        let mut settings = Settings {
            default_account_id: Some("b".into()),
            ..Settings::default()
        };
        let refused =
            |settings: &Settings, change: &SettingsChange| refusal(settings, change, &agent(), &accounts, known());
        for wanted in [json!("a"), Value::Null] {
            let change = asking(&[("default_account_id", wanted)], &[]);
            assert_eq!(refused(&settings, &change), Some(HIDDEN_DEFAULT));
        }
        assert_eq!(refused(&settings, &asking(&[("theme", json!("dark"))], &[])), None);
        let to_a = asking(&[("default_account_id", json!("a"))], &[]);
        settings.default_account_id = Some("gone".into());
        assert_eq!(refused(&settings, &to_a), None);
        settings.default_account_id = Some("a".into());
        assert_eq!(
            refused(&settings, &asking(&[("default_account_id", Value::Null)], &[])),
            None
        );
        settings.default_account_id = None;
        assert_eq!(refused(&settings, &to_a), None);
    }

    #[test]
    fn undo_puts_back_only_what_is_still_as_the_agent_set_it() {
        let mut settings = Settings::default();
        let wanted = asking(
            &[
                ("notify", json!("all")),
                ("theme", json!("dark")),
                ("dnd_until", json!(4_102_444_800_i64)),
            ],
            &[("typography", true), ("snooze", false)],
        );
        let diff = changed(&mut settings, &wanted, known(), NOW).unwrap();
        settings.theme = "light".into();
        switch(&mut settings, found("snooze"), true);
        put_back(&mut settings, &diff.settings, &diff.plugins, known()).unwrap_or_else(|_| panic!("not put back"));
        assert_eq!(settings.notify, "people");
        assert_eq!(settings.dnd_until, 0);
        assert_eq!(settings.theme, "light");
        assert!(!enabled(&settings, found("typography")));
        assert!(enabled(&settings, found("snooze")));
        assert!(matches!(
            put_back(&mut settings, &diff.settings, &diff.plugins, known()),
            Err(NotUndone::Changed)
        ));
        assert_eq!(settings.theme, "light");
    }
}
