use std::{collections::BTreeMap, sync::LazyLock};

use chrono::Utc;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{
    changing::{parse_until, take_back},
    host::{PluginSwitch, SetNote, SettingsChange, SettingsDone},
    letters,
    reading::{Env, Out, text},
    rules, signatures,
};

const MOST_ENTRIES: usize = 40;
// What the window's «Do not disturb» sets for «until switched off» (DndButton.svelte): 2100-01-01 UTC.
const DND_FOREVER: i64 = 4_102_444_800;
/// The id of the built-in plugin «ИИ-агенты», which runs this server and is closed to agents.
pub const PLUGIN: &str = "mcp";
pub(crate) const NOTHING_CHANGED: &str = "Nothing was changed.";
const DEFAULT_MAILBOX: &str = "default_account_id";
const HIDDEN_DEFAULT: &str = "The default mailbox is one you do not see.";
const NO_LIST: &str = "The list of built-in plugins could not be read.";
const CLOSED_TO_AGENTS: &str = "Closed to agents: updates, start with the system, the closing of the window and the \
tray icon, the attachments folder, sign-in keys, extensions and the plugin of agents.";

// `keybindings` is refused like the others but left out of `CLOSED_TO_AGENTS`: keys have their own tools, read_keys
// and change_keys.
const CLOSED: &[&str] = &[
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

#[derive(Clone, Copy)]
enum Kind {
    Flag,
    Word(&'static [&'static str]),
    Number(&'static [u64]),
    Whole(u64, u64),
    /// Two percents, kept in ascending order.
    Levels,
    /// `H:MM`.
    Clock,
    /// ISO weekdays, 1 Monday to 7 Sunday, each once and in order.
    Days,
    /// Unix seconds; 0 is off.
    Quiet,
    /// The id of an account, or null for none.
    Mailbox,
}

struct Open {
    key: &'static str,
    kind: Kind,
    what: &'static str,
}

const fn open(key: &'static str, kind: Kind, what: &'static str) -> Open {
    Open { key, kind, what }
}

// In the order of `Settings`; the values and ranges are those of src/lib/settingsCatalog.ts and settingsEdit.ts.
const OPEN: &[Open] = &[
    open(
        "undo_send_secs",
        Kind::Number(&[0, 5, 10, 20, 30]),
        "seconds a sent letter waits in the Outbox, while the user can still take it back",
    ),
    open(
        "notify",
        Kind::Word(&["people", "all", "none"]),
        "which new letters bring a notification; people leaves out newsletters",
    ),
    open("dnd_until", Kind::Quiet, "do not disturb: no notifications until then"),
    open("threads", Kind::Flag, "the list groups letters into conversations"),
    open(
        "list_avatars",
        Kind::Flag,
        "a round picture of the sender in each row of the list",
    ),
    open(
        "bulk_ask_above",
        Kind::Whole(1, 999),
        "deleting, moving, archiving or marking as spam more letters than this asks the user first",
    ),
    open(
        "language",
        Kind::Word(&["auto", "en", "ru"]),
        "the language of Depesha; auto follows the system",
    ),
    open(
        "theme",
        Kind::Word(&["system", "light", "dark"]),
        "light or dark; system follows the system",
    ),
    open(
        "look",
        Kind::Word(&["ink", "pine", "office", "wax", "salt", "paper", "snow"]),
        "the colours of Depesha",
    ),
    open(
        "offline",
        Kind::Word(&["off", "30", "90", "365", "all"]),
        "the last days of mail downloaded whole, for reading without a network and for searching the text",
    ),
    open(
        "offline_attachments",
        Kind::Flag,
        "the offline download takes letters with attachments too",
    ),
    open(
        "brand_logos",
        Kind::Flag,
        "brand logos next to mail that passed DMARC: a DNS lookup and a download from the brand's site; the right to the logo is not checked, so a look-alike domain can show another's",
    ),
    open(
        "large_mb",
        Kind::Whole(1, 10_485_760),
        "megabytes from which a letter counts as large in the ready-made searches",
    ),
    open(
        "image_max_px",
        Kind::Whole(200, 8000),
        "pixels: a picture put into the text of a letter is drawn no larger on its long side",
    ),
    open(
        "compose_format",
        Kind::Word(&["plain", "html", "markdown"]),
        "how new letters are written; a mailbox may have its own",
    ),
    open(
        "letter_view",
        Kind::Word(&["sender", "markdown", "text"]),
        "which form of a letter the reader shows when the letter has it; sender is the form the sender put last",
    ),
    open(
        "meeting_letter",
        Kind::Word(&["stay", "archive", "trash"]),
        "what becomes of a meeting invitation in the inbox once its answer is sent, on Exchange",
    ),
    open(
        "default_account_id",
        Kind::Mailbox,
        "the mailbox new letters are written from; none follows the open folder or letter",
    ),
    open("quota_warn", Kind::Flag, "warn when a mailbox fills up"),
    open(
        "quota_levels",
        Kind::Levels,
        "the two levels of that warning, in percent",
    ),
    open(
        "quota_repeat",
        Kind::Word(&["threshold", "daily"]),
        "warn once per level crossed, or again every day while above",
    ),
    open(
        "tray_count",
        Kind::Flag,
        "the number of unread letters on the tray icon",
    ),
    open("hints", Kind::Flag, "the suggestions Depesha shows"),
    open(
        "markdown_parts_note",
        Kind::Flag,
        "the note about the three parts of a Markdown letter in the format menu",
    ),
    open(
        "day_start",
        Kind::Clock,
        "when the day begins for snoozing; the start of the working time in the calendar",
    ),
    open(
        "evening_start",
        Kind::Clock,
        "when the evening begins for snoozing; the end of the working time in the calendar",
    ),
    open(
        "work_days",
        Kind::Days,
        "the working days for snoozing and in the calendar",
    ),
];

/// Whether an agent with `Right::Settings` may read and change this key of the settings.
pub fn is_open(key: &str) -> bool {
    OPEN.iter().any(|o| o.key == key)
}

/// The keys of the settings an agent with `Right::Settings` may read and change.
pub fn open_keys() -> impl Iterator<Item = &'static str> {
    OPEN.iter().map(|o| o.key)
}

/// A built-in plugin as `plugins/builtin.json` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinPlugin {
    pub id: String,
    /// Off until the user switches it on: its id is then in `enabled_plugins`, not in `disabled_plugins`.
    #[serde(default)]
    pub default_off: bool,
}

static BUILTIN: LazyLock<Option<Vec<BuiltinPlugin>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../../plugins/builtin.json")).ok());

/// The built-in plugins in the order they start; `None` only when the list does not parse.
pub fn builtin_plugins() -> Option<&'static [BuiltinPlugin]> {
    BUILTIN.as_deref()
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ChangeSettingsArgs {
    /// Settings by the names read_settings gives, with their new values, as {"theme": "dark", "bulk_ask_above": 50}.
    pub settings: Option<Map<String, Value>>,
    /// Built-in plugins by id: true switches one on, false switches it off, as {"typography": true}.
    pub plugins: Option<BTreeMap<String, bool>>,
}

/// `a`, `a or b`, `a, b or c`.
pub(crate) fn either<T: ToString>(items: &[T]) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => {
            let rest: Vec<String> = rest.iter().map(ToString::to_string).collect();
            format!("{} or {}", rest.join(", "), last.to_string())
        }
    }
}

fn allowed(kind: Kind) -> String {
    match kind {
        Kind::Flag => "true or false".to_owned(),
        Kind::Word(words) => either(words),
        Kind::Number(numbers) => either(numbers),
        Kind::Whole(lo, hi) => format!("a whole number from {lo} to {hi}"),
        Kind::Levels => "two whole numbers from 1 to 99, as [90, 95]".to_owned(),
        Kind::Clock => "a time as H:MM, from 0:00 to 23:59".to_owned(),
        Kind::Days => "a list of days from 1 (Monday) to 7 (Sunday), maybe empty".to_owned(),
        Kind::Quiet => "off, forever or local time like 2026-12-12 09:00, within a year".to_owned(),
        Kind::Mailbox => "none, or the id, address or name of a mailbox from list_mailboxes".to_owned(),
    }
}

fn whole(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

fn word(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(|s| s.trim().to_lowercase())
        .or_else(|| value.as_u64().map(|n| n.to_string()))
}

fn wholes(value: &Value, lo: u64, hi: u64) -> Option<Vec<u64>> {
    value
        .as_array()?
        .iter()
        .map(|v| whole(v).filter(|n| (lo..=hi).contains(n)))
        .collect()
}

/// `9`, `930`, `9:30`, `09.30` or `9 30` as `9:30`, the way the window reads a time.
fn clock(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.is_ascii() {
        return None;
    }
    let (h, m) = match text.find([':', '.', ' ']) {
        Some(at) => (&text[..at], &text[at + 1..]),
        None if text.len() > 2 => text.split_at(text.len() - 2),
        None => (text, "00"),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(h) || h.len() > 2 || !digits(m) || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h <= 23 && m <= 59).then(|| format!("{h}:{m:02}"))
}

fn quiet(until: i64, now: i64) -> String {
    if until >= DND_FOREVER {
        "forever".to_owned()
    } else if until <= now {
        "off".to_owned()
    } else {
        letters::date(until)
    }
}

fn open_of(key: &str) -> Result<&'static Open, String> {
    if let Some(open) = OPEN.iter().find(|o| o.key == key) {
        return Ok(open);
    }
    // The name comes from the agent.
    let name = letters::field(key);
    Err(if CLOSED.contains(&key) {
        format!("{name} is closed to agents. {NOTHING_CHANGED}")
    } else {
        format!("Unknown setting {name}. read_settings lists the settings you may change. {NOTHING_CHANGED}")
    })
}

fn plugin_checked(known: &[BuiltinPlugin], id: &str) -> Result<(), String> {
    if id == PLUGIN {
        return Err(format!("The plugin of agents is closed to agents. {NOTHING_CHANGED}"));
    }
    if !known.iter().any(|p| p.id == id) {
        return Err(format!(
            "{} is not a built-in plugin. {NOTHING_CHANGED}",
            letters::field(id)
        ));
    }
    Ok(())
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn changed(done: &SettingsDone) -> String {
    let mut parts = Vec::new();
    if !done.settings.is_empty() {
        parts.push(done.settings.join(", "));
    }
    if !done.plugins.is_empty() {
        let switched: Vec<String> = done
            .plugins
            .iter()
            .map(|(id, on)| format!("{id} {}", on_off(*on)))
            .collect();
        parts.push(format!("plugins: {}", switched.join(", ")));
    }
    let mut out = format!("Changed: {}.", parts.join("; "));
    if let Some(action) = done.action {
        out.push_str(&take_back(action));
    }
    out
}

impl Env {
    /// The value as `Settings` stores it, or why it cannot be set.
    fn checked(&self, open: &Open, value: &Value, now: i64) -> Result<Value, String> {
        let bad = || format!("{} must be {}.", open.key, allowed(open.kind));
        match open.kind {
            Kind::Flag => value.as_bool().map(Value::Bool).ok_or_else(bad),
            Kind::Word(words) => {
                let wanted = word(value).ok_or_else(bad)?;
                let found = words.iter().find(|w| **w == wanted).ok_or_else(bad)?;
                Ok(Value::from(*found))
            }
            Kind::Number(numbers) => whole(value)
                .filter(|n| numbers.contains(n))
                .map(Value::from)
                .ok_or_else(bad),
            Kind::Whole(lo, hi) => whole(value)
                .filter(|n| (lo..=hi).contains(n))
                .map(Value::from)
                .ok_or_else(bad),
            Kind::Levels => {
                let mut levels = wholes(value, 1, 99).filter(|l| l.len() == 2).ok_or_else(bad)?;
                levels.sort_unstable();
                Ok(Value::from(levels))
            }
            Kind::Clock => value.as_str().and_then(clock).map(Value::from).ok_or_else(bad),
            Kind::Days => {
                let mut days = wholes(value, 1, 7).ok_or_else(bad)?;
                days.sort_unstable();
                days.dedup();
                Ok(Value::from(days))
            }
            Kind::Quiet => {
                let wanted = value.as_str().map(str::trim).ok_or_else(bad)?;
                match wanted.to_lowercase().as_str() {
                    "off" => Ok(Value::from(0)),
                    "forever" => Ok(Value::from(DND_FOREVER)),
                    _ => parse_until(wanted, now, open.key)
                        .map(Value::from)
                        .map_err(|why| format!("{why} It also takes off or forever.")),
                }
            }
            Kind::Mailbox => match value {
                Value::Null => Ok(Value::Null),
                Value::String(wanted) if wanted.trim().eq_ignore_ascii_case("none") => Ok(Value::Null),
                Value::String(wanted) => self.resolve(wanted).map(Value::from),
                _ => Err(bad()),
            },
        }
    }

    /// The value as the agent reads it; what came from the user goes through `letters::field`.
    fn shown(&self, kind: Kind, value: &Value, now: i64) -> String {
        match (kind, value) {
            (Kind::Flag, Value::Bool(on)) => on.to_string(),
            (Kind::Quiet, _) => value
                .as_i64()
                .map_or_else(|| "off".to_owned(), |until| quiet(until, now)),
            (Kind::Mailbox, Value::String(id)) => match self.mailboxes().into_iter().find(|m| &m.id == id) {
                Some(seen) => letters::field(&seen.email),
                None if self.hidden(id) => "a mailbox you do not see".to_owned(),
                None => "none".to_owned(),
            },
            (Kind::Mailbox, _) => "none".to_owned(),
            (_, Value::String(text)) => letters::field(text),
            _ => letters::field(&value.to_string()),
        }
    }

    // A mailbox that is gone is not hidden: it reads as none.
    fn hidden(&self, id: &str) -> bool {
        !self.mailboxes().iter().any(|m| m.id == id) && self.host.mailboxes().iter().any(|m| m.id == id)
    }

    async fn default_is_hidden(&self) -> Result<bool, String> {
        let view = self.host.settings(&self.grant).await?;
        let current = view.values.get(DEFAULT_MAILBOX).and_then(Value::as_str);
        Ok(current.is_some_and(|id| self.hidden(id)))
    }

    pub async fn read_settings(&self) -> Out {
        let view = self.host.settings(&self.grant).await?;
        let now = Utc::now().timestamp();
        let mut out = String::from("Settings (change them with change_settings settings):\n");
        for open in OPEN {
            let Some(value) = view.values.get(open.key) else {
                continue;
            };
            out.push_str(&format!(
                "{}: {} — {}; allowed: {}\n",
                open.key,
                self.shown(open.kind, value, now),
                open.what,
                allowed(open.kind)
            ));
        }
        out.push_str("\nBuilt-in plugins (on or off; switch them with change_settings plugins):\n");
        for (id, on) in view.plugins.iter().filter(|(id, _)| id != PLUGIN) {
            out.push_str(&format!("{}: {}\n", letters::field(id), on_off(*on)));
        }
        out.push('\n');
        out.push_str(&signatures::listed(&view.signatures, &self.grant.accounts));
        out.push('\n');
        out.push_str(&rules::listed(&view.rules));
        out.push('\n');
        out.push_str(CLOSED_TO_AGENTS);
        text(out)
    }

    pub async fn change_settings(&self, args: ChangeSettingsArgs) -> Out {
        let (settings, plugins) = (args.settings.unwrap_or_default(), args.plugins.unwrap_or_default());
        let total = settings.len() + plugins.len();
        if total == 0 || total > MOST_ENTRIES {
            return Err(format!(
                "Give from 1 to {MOST_ENTRIES} settings and plugins in one call. {NOTHING_CHANGED}"
            ));
        }
        let now = Utc::now().timestamp();
        let mut change = SettingsChange {
            settings: Vec::new(),
            plugins: Vec::new(),
        };
        for (key, value) in &settings {
            let open = open_of(key)?;
            let value = self
                .checked(open, value, now)
                .map_err(|why| format!("{why} {NOTHING_CHANGED}"))?;
            change.settings.push((open.key.to_owned(), value));
        }
        if !plugins.is_empty() {
            let known = builtin_plugins().ok_or_else(|| NO_LIST.to_owned())?;
            for (id, on) in plugins {
                plugin_checked(known, &id)?;
                change.plugins.push((id, on));
            }
        }
        if change.settings.iter().any(|(key, _)| key == DEFAULT_MAILBOX) && self.default_is_hidden().await? {
            return Err(format!("{HIDDEN_DEFAULT} {NOTHING_CHANGED}"));
        }
        let done = self.host.change_settings(&self.grant, change).await?;
        if done.settings.is_empty() && done.plugins.is_empty() {
            return text("Nothing changed: the settings already are so.".to_owned());
        }
        self.note.action(done.action);
        self.note.set(SetNote::Settings {
            settings: done.settings.clone(),
            plugins: done
                .plugins
                .iter()
                .map(|(id, on)| PluginSwitch {
                    id: id.clone(),
                    on: *on,
                })
                .collect(),
        });
        text(changed(&done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_built_in_plugins_parses_and_names_the_plugin_of_agents_off_by_default() {
        let list = builtin_plugins().unwrap();
        assert!(list.len() >= 2);
        let agents = list.iter().find(|p| p.id == PLUGIN).unwrap();
        assert!(agents.default_off);
        let mut ids: Vec<&str> = list.iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), list.len());
    }

    #[test]
    fn no_key_is_both_open_and_closed() {
        for key in CLOSED {
            assert!(!is_open(key), "{key}");
        }
        let mut keys: Vec<&str> = OPEN.iter().map(|o| o.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), OPEN.len());
    }

    #[test]
    fn a_time_is_read_as_the_window_reads_it() {
        for (given, kept) in [
            ("9", "9:00"),
            ("9:30", "9:30"),
            ("09:30", "9:30"),
            ("930", "9:30"),
            ("0930", "9:30"),
            ("9.05", "9:05"),
            (" 18 00 ", "18:00"),
            ("23:59", "23:59"),
            ("0:00", "0:00"),
        ] {
            assert_eq!(clock(given).as_deref(), Some(kept), "{given}");
        }
        for bad in [
            "", "25:00", "9:60", "9:5", "123:00", "12345", "9:", ":30", "a:bc", "９:00", "9:30 pm",
        ] {
            assert_eq!(clock(bad), None, "{bad}");
        }
    }

    #[test]
    fn choices_are_listed_with_or() {
        assert_eq!(either(&["a"]), "a");
        assert_eq!(either(&["a", "b"]), "a or b");
        assert_eq!(either(&[0, 5, 10]), "0, 5 or 10");
    }

    #[test]
    fn do_not_disturb_reads_as_off_forever_or_a_time() {
        assert_eq!(quiet(0, 100), "off");
        assert_eq!(quiet(50, 100), "off");
        assert_eq!(quiet(DND_FOREVER, 100), "forever");
        assert_eq!(quiet(1_797_066_000, 100), letters::date(1_797_066_000));
    }

    #[test]
    fn the_answer_names_what_changed_and_the_undo() {
        let done = SettingsDone {
            action: Some(4),
            settings: vec!["notify".into(), "theme".into()],
            plugins: vec![("typography".into(), true)],
        };
        assert_eq!(
            changed(&done),
            "Changed: notify, theme; plugins: typography on. To take it back, call undo with action 4."
        );
        let only = SettingsDone {
            action: None,
            settings: vec![],
            plugins: vec![("snooze".into(), false)],
        };
        assert_eq!(changed(&only), "Changed: plugins: snooze off.");
    }
}
