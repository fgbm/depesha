use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::lang::{self, Lang};
use depesha_core::account::{Account, OAuthProvider};
use depesha_core::domain::BodyFormat;
use depesha_core::oauth::OAuthClient;
use depesha_core::store::SortKey;
use serde::{Deserialize, Serialize};

/// Account settings without passwords; those live in the OS keyring.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub settings: Settings,
    /// Not in `Settings`: plugin settings are written from letter windows too.
    #[serde(default, deserialize_with = "McpConfig::lenient")]
    pub mcp: McpConfig,
}

pub const MCP_PORT: u16 = 25143;

/// The agent server: where it listens and who may connect.
#[derive(Debug, Clone, Serialize)]
pub struct McpConfig {
    pub port: u16,
    pub clients: Vec<depesha_mcp::Client>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            port: MCP_PORT,
            clients: Vec::new(),
        }
    }
}

impl McpConfig {
    /// A field this version cannot read is dropped alone: the mailboxes next to it must survive.
    fn lenient<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(Self::from_value(&value))
    }

    fn from_value(value: &serde_json::Value) -> Self {
        let port = value
            .get("port")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p >= 1024)
            .unwrap_or(MCP_PORT);
        let clients = value
            .get("clients")
            .and_then(serde_json::Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|c| serde_json::from_value(c.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        Self { port, clients }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Settings {
    /// A sent message waits this long in the outbox so it can be taken back.
    pub undo_send_secs: u32,
    /// `people` (default), `all` or `none`.
    #[cfg_attr(test, ts(type = "\"people\" | \"all\" | \"none\""))]
    pub notify: String,
    /// Do not disturb until this Unix time; 0 when off.
    pub dnd_until: i64,
    /// Group the list into conversations.
    pub threads: bool,
    /// A round picture of the sender at the left of every row of the list (#108): a logo, a
    /// photo or initials. Only the look of the list; the letter has its own always.
    pub list_avatars: bool,
    /// Delete, move, archive and spam ask first when they take more letters than this (#196):
    /// a slip of «select all» must not take thousands of them out.
    pub bulk_ask_above: u32,
    pub templates: Vec<Template>,
    /// `auto` (default), `notify` or `off`, like OpenCode's `autoupdate`.
    #[cfg_attr(test, ts(type = "\"auto\" | \"notify\" | \"off\""))]
    pub updates: String,
    /// `auto` (from the system locale, default), `en` or `ru`.
    #[cfg_attr(test, ts(type = "\"auto\" | \"en\" | \"ru\""))]
    pub language: String,
    /// `system` (light or dark as the system says, default), `light` or `dark`. The themes
    /// before 0.8.12 (`paper`, `night`, `snow`, `graphite`) are read by `src/lib/theme.ts`.
    #[cfg_attr(test, ts(type = "\"system\" | \"light\" | \"dark\""))]
    pub theme: String,
    /// The colours apart from the light: `ink` (default), `pine`, `office`, `wax`, `salt`,
    /// `paper` or `snow`.
    #[cfg_attr(
        test,
        ts(type = "\"ink\" | \"pine\" | \"office\" | \"wax\" | \"salt\" | \"paper\" | \"snow\"")
    )]
    pub look: String,
    /// Built-in plugins switched off, by id (`plugins/<id>`).
    #[serde(alias = "disabled_modules")]
    pub disabled_plugins: Vec<String>,
    /// Built-in plugins the user switched on, by id; only those off by default
    /// (`PluginManifest::default_off`) use it.
    pub enabled_plugins: Vec<String>,
    /// Settings of built-in plugins, by plugin id; each plugin owns its object.
    #[cfg_attr(test, ts(type = "Record<string, Record<string, unknown>>"))]
    pub plugin_settings: std::collections::BTreeMap<String, serde_json::Value>,
    /// The user's keys of commands (Settings → Keys); only what differs from the defaults.
    pub keybindings: Keybindings,
    /// Installed extensions switched off, by id.
    pub disabled_extensions: Vec<String>,
    /// The user's own OAuth clients; they win over the ones built into the app.
    pub oauth_clients: std::collections::BTreeMap<OAuthProvider, OAuthClient>,
    /// Mail downloaded whole for reading without a network and for searching its
    /// text: `off`, the last `30` (default), `90` or `365` days, or `all`.
    #[cfg_attr(test, ts(type = "\"off\" | \"30\" | \"90\" | \"365\" | \"all\""))]
    pub offline: String,
    /// Offline download takes messages with attachments too.
    pub offline_attachments: bool,
    /// Brand logos published with BIMI next to mail that passed DMARC: a DNS
    /// lookup and a download from the brand's site, once a week per domain, in the list
    /// and in the letter. Off, no lookup is made anywhere (#108). Off by default: the mark
    /// certificate is not checked. Not `sender_logos`: every saved file has that one as on.
    pub brand_logos: bool,
    /// Where attachments are saved without asking; empty asks every time.
    /// A mailbox may have its own (`Account::attachments_dir`).
    pub attachments_dir: String,
    /// The order of lists without one of their own; newest first when empty.
    pub list_sort: Vec<SortKey>,
    /// Lists ordered their own way, by view key (`folder:<account>:<name>`, `unified:inbox`…).
    pub view_sorts: std::collections::BTreeMap<String, Vec<SortKey>>,
    /// What counts as a large letter in the ready-made searches (Settings → General → Search), megabytes.
    pub large_mb: u32,
    /// A picture put into a letter's text (HTML or Markdown) is drawn no wider than this on
    /// its long side, pixels (decision on #45): a 4K photo is megabytes otherwise.
    #[serde(default = "image_max_px")]
    pub image_max_px: u32,
    /// How new letters are written; a mailbox may have its own (`Account::compose_format`).
    /// A new install writes HTML; one set up before the choice existed goes on with plain text.
    #[serde(default = "plain")]
    pub compose_format: BodyFormat,
    /// Which form of a letter the reader shows: `sender` (the one the sender put last,
    /// default), `markdown` or `text` when the letter has it. A letter's switch overrides it.
    #[cfg_attr(test, ts(type = "\"sender\" | \"html\" | \"markdown\" | \"text\""))]
    pub letter_view: String,
    /// What becomes of a meeting invitation in the inbox once its answer is sent: `stay`
    /// (default), `archive` or `trash`.
    #[cfg_attr(test, ts(type = "\"stay\" | \"archive\" | \"trash\""))]
    pub meeting_letter: String,
    /// Which mailbox new letters are written from; none follows the context (the open
    /// folder or letter, else the first mailbox). Answers and forwards are unaffected.
    pub default_account_id: Option<String>,
    /// Warn when a mailbox fills up: at the two levels, in percent, and when full.
    /// The same for every mailbox; a mailbox may set its own limit (`Account::quota_limit_mb`).
    pub quota_warn: bool,
    pub quota_levels: [u8; 2],
    /// `threshold`: once per level crossed (default); `daily`: again every day while above.
    #[cfg_attr(test, ts(type = "\"threshold\" | \"daily\""))]
    pub quota_repeat: String,
    /// What closing the main window does: `ask` (default, every install asks once),
    /// `background` (the window hides, mail keeps coming) or `quit`.
    #[cfg_attr(test, ts(type = "\"ask\" | \"background\" | \"quit\""))]
    pub close_action: String,
    /// The user agreed to work in the background with no tray icon to come back by.
    pub background_without_tray: bool,
    /// Start at login: `off` (default), `window` or `background` (only the tray icon).
    #[cfg_attr(test, ts(type = "\"off\" | \"window\" | \"background\""))]
    pub autostart: String,
    /// The number of unread letters in the inboxes drawn on the tray icon.
    pub tray_count: bool,
    /// The tray icon stays while the window is open; otherwise it shows only in the background.
    pub tray_always: bool,
    /// The suggestions of 0.7 (#69): the one switch that turns every one of them off.
    pub hints: bool,
    /// The note about the three parts of a Markdown letter in the format menu (#103): `false`
    /// once the user closed it; Settings → Look → Hints brings it back.
    pub markdown_parts_note: bool,
    /// When the day begins (#95), `H:MM`: «Tomorrow» and the working days of «Snooze» point here,
    /// and the calendar's working time starts here.
    pub day_start: String,
    /// When the evening begins, `H:MM`: «This evening» of «Snooze» points here, and the calendar's
    /// working time ends here.
    pub evening_start: String,
    /// Working days for «Snooze» and the calendar, ISO: 1 Monday … 7 Sunday. Empty means none.
    /// The calendar shades the other days.
    pub work_days: Vec<u8>,
}

fn plain() -> BodyFormat {
    BodyFormat::Plain
}

fn image_max_px() -> u32 {
    1600
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            undo_send_secs: 10,
            notify: "people".into(),
            dnd_until: 0,
            threads: true,
            list_avatars: true,
            bulk_ask_above: 20,
            templates: Vec::new(),
            updates: "auto".into(),
            language: "auto".into(),
            theme: "system".into(),
            look: "ink".into(),
            disabled_plugins: Vec::new(),
            enabled_plugins: Vec::new(),
            plugin_settings: Default::default(),
            keybindings: Keybindings::default(),
            disabled_extensions: Vec::new(),
            oauth_clients: Default::default(),
            offline: "30".into(),
            offline_attachments: false,
            brand_logos: false,
            attachments_dir: String::new(),
            list_sort: Vec::new(),
            view_sorts: Default::default(),
            large_mb: 25,
            image_max_px: 1600,
            compose_format: BodyFormat::Html,
            letter_view: "sender".into(),
            meeting_letter: "stay".into(),
            default_account_id: None,
            quota_warn: true,
            quota_levels: [90, 95],
            quota_repeat: "threshold".into(),
            close_action: "ask".into(),
            background_without_tray: false,
            autostart: "off".into(),
            tray_count: true,
            tray_always: true,
            hints: true,
            markdown_parts_note: true,
            day_start: "9:00".into(),
            evening_start: "18:00".into(),
            work_days: vec![1, 2, 3, 4, 5],
        }
    }
}

impl Settings {
    /// The OAuth client to sign in with: the user's own, or the built-in one.
    pub fn oauth_client(&self, provider: OAuthProvider) -> Option<OAuthClient> {
        self.oauth_clients
            .get(&provider)
            .filter(|c| c.is_set())
            .cloned()
            .or_else(|| OAuthClient::builtin(provider))
    }

    /// The interface language: the chosen one, or Russian for a Russian system locale
    /// and English otherwise.
    pub fn lang(&self) -> Lang {
        match self.language.as_str() {
            "ru" => Lang::Ru,
            "en" => Lang::En,
            _ => sys_locale::get_locale()
                .map(|l| lang::from_locale(&l))
                .unwrap_or(Lang::En),
        }
    }

    /// Since when mail is kept for offline reading, Unix time; `None` when it is off.
    pub fn offline_since(&self) -> Option<i64> {
        match self.offline.as_str() {
            "off" => None,
            "all" => Some(0),
            days => {
                let days: i64 = days.parse().unwrap_or(30);
                Some(chrono::Utc::now().timestamp() - days * 86_400)
            }
        }
    }

    /// Whether a notification about this kind of mail may be shown now.
    pub fn may_notify(&self, bulk: bool) -> bool {
        if self.dnd_until > chrono::Utc::now().timestamp() {
            return false;
        }
        match self.notify.as_str() {
            "none" => false,
            "all" => true,
            _ => !bulk,
        }
    }

    /// Whether a reminder of a meeting may be shown now: the level of notifications is about
    /// mail, so only «Do not disturb» holds it.
    pub fn may_remind(&self) -> bool {
        self.dnd_until <= chrono::Utc::now().timestamp()
    }
}

/// Keys the user changed, by command id (`core.reply`, `snooze.open`); the defaults live
/// in the frontend (`src/lib/keyCommands.ts` and the plugins).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(test, derive(ts_rs::TS), ts(rename = "KeySettings"))]
pub struct Keybindings {
    /// An empty list is a command left without a key.
    pub custom: std::collections::BTreeMap<String, Vec<String>>,
    /// Plugins' keys taken by someone else, `<command>:<key>`, whose notice was seen.
    pub dismissed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Template {
    pub name: String,
    pub text: String,
}

pub struct Loaded {
    pub config: Config,
    pub set_aside: Option<SetAside>,
}

// A file that did not parse.
pub struct SetAside {
    // Where it is now.
    pub path: PathBuf,
    pub why: Unread,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    Damaged,
    // It holds something this version does not know.
    OtherVersion,
}

// No file is a first start. An error means the mailboxes may be there and could not be read
// or kept, so the caller must not go on with an empty config.
pub fn load(path: &Path) -> io::Result<Loaded> {
    let (mut config, set_aside) = match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(config) => (config, None),
            Err(err) => {
                // Not the message: it may quote the file.
                tracing::error!(
                    line = err.line(),
                    column = err.column(),
                    category = ?err.classify(),
                    "accounts.json does not parse, setting it aside"
                );
                let why = match err.classify() {
                    serde_json::error::Category::Data => Unread::OtherVersion,
                    _ => Unread::Damaged,
                };
                let path = move_aside(path)?;
                (Config::default(), Some(SetAside { path, why }))
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Config::default(), None),
        Err(e) => return Err(e),
    };
    // Templates moved into the templates plugin (0.5.0).
    let s = &mut config.settings;
    if !s.templates.is_empty() && !s.plugin_settings.contains_key("templates") {
        let list = std::mem::take(&mut s.templates);
        s.plugin_settings
            .insert("templates".into(), serde_json::json!({ "list": list }));
    }
    Ok(Loaded { config, set_aside })
}

// The next save would overwrite the file, so it moves beside itself first.
fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let secs = chrono::Utc::now().timestamp();
    let mut kept = path.with_file_name(format!("{stem}.broken-{secs}.json"));
    let mut n = 1;
    while kept.try_exists()? {
        n += 1;
        kept = path.with_file_name(format!("{stem}.broken-{secs}-{n}.json"));
    }
    std::fs::rename(path, &kept)?;
    Ok(kept)
}

/// Moves the one plain-text signature of a mailbox from before 0.6.0 into its list of
/// signatures, as the default one (#25). Run once the language is set: the name is worded in it.
pub fn adopt_old_signatures(config: &mut Config) {
    let name = lang::pick("Signature", "Подпись");
    for account in &mut config.accounts {
        account.adopt_old_signature(name);
    }
}

/// Applies a patch over a JSON value: every key the patch names is replaced by what it
/// carries, the rest is left as it is. A patch over the settings changes only what one page
/// or one control owns, so what another window or the tray wrote meanwhile is not rolled back.
pub fn merge(base: &mut serde_json::Value, patch: serde_json::Value) {
    let serde_json::Value::Object(patch) = patch else {
        *base = patch;
        return;
    };
    let Some(obj) = base.as_object_mut() else {
        *base = serde_json::Value::Object(patch);
        return;
    };
    for (key, value) in patch {
        obj.insert(key, value);
    }
}

/// Writes through a temporary file so a crash never leaves half a config.
pub fn save(path: &Path, config: &Config) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(config).map_err(io::Error::other)?;
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(&bytes)?;
    // Without this a power cut can leave the renamed file empty.
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_mcp_field_costs_neither_the_mailboxes_nor_the_good_clients() {
        let account = r#"{"id":"a","display_name":"J","email":"j@x.test","username":"j","imap":{"host":"i","port":993,"security":"tls"},"smtp":{"host":"s","port":465,"security":"tls"}}"#;
        let good = r#"{"id":"c1","name":"Agent","level":"read","accounts":["a"],"token_hash":"h","created_at":5}"#;
        let text = format!(r#"{{"accounts":[{account}],"mcp":{{"port":"x","clients":[{{"level":"send"}},{good}]}}}}"#);
        let config: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(config.accounts.len(), 1);
        assert_eq!(config.mcp.port, MCP_PORT);
        assert_eq!(config.mcp.clients.len(), 1);
        assert_eq!(config.mcp.clients[0].id, "c1");
        let text = format!(r#"{{"accounts":[{account}],"mcp":5}}"#);
        let config: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(config.accounts.len(), 1);
        assert_eq!((config.mcp.port, config.mcp.clients.len()), (MCP_PORT, 0));
        let own: Config = serde_json::from_str(&format!(r#"{{"mcp":{{"port":30000,"clients":[{good}]}}}}"#)).unwrap();
        assert_eq!(own.mcp.port, 30000);
        let again: Config = serde_json::from_str(&serde_json::to_string(&own).unwrap()).unwrap();
        assert_eq!(again.mcp.clients[0].token_hash, "h");
    }

    #[test]
    fn a_client_with_an_unknown_right_or_without_rights_is_dropped() {
        use depesha_mcp::Right::{Drafts, Read};
        let client = |id: &str, access: &str| {
            format!(r#"{{"id":"{id}","name":"Agent",{access}"accounts":["a"],"token_hash":"h","created_at":5}}"#)
        };
        let clients = [
            client("old", r#""level":"read","#),
            client("unknown", r#""rights":["read","teleport"],"#),
            client("bare", ""),
            client("new", r#""rights":["read","drafts"],"#),
        ]
        .join(",");
        let config: Config =
            serde_json::from_str(&format!(r#"{{"mcp":{{"port":30000,"clients":[{clients}]}}}}"#)).unwrap();
        let kept: Vec<(&str, &[_])> = config
            .mcp
            .clients
            .iter()
            .map(|c| (c.id.as_str(), c.rights.as_slice()))
            .collect();
        assert_eq!(kept, [("old", &[Read][..]), ("new", &[Read, Drafts][..])]);
    }

    #[test]
    fn new_installs_write_html_and_old_ones_keep_plain_text() {
        assert_eq!(Settings::default().compose_format, BodyFormat::Html);
        let old: Config = serde_json::from_str(r#"{"accounts":[],"settings":{"undo_send_secs":5}}"#).unwrap();
        assert_eq!(old.settings.compose_format, BodyFormat::Plain);
        assert_eq!(old.settings.undo_send_secs, 5);
        assert_eq!(old.settings.letter_view, "sender");
        // A config from before the choice existed has no default mailbox.
        assert_eq!(old.settings.default_account_id, None);
        assert_eq!(Settings::default().default_account_id, None);
        assert!(old.settings.enabled_plugins.is_empty());
        let chosen: Settings = serde_json::from_str(r#"{"compose_format":"markdown"}"#).unwrap();
        assert_eq!(chosen.compose_format, BodyFormat::Markdown);
    }

    /// Closing the window asks every install once, the old ones too; nothing starts at login.
    #[test]
    fn closing_asks_and_nothing_starts_at_login_by_default() {
        let old: Config = serde_json::from_str(r#"{"accounts":[],"settings":{"undo_send_secs":5}}"#).unwrap();
        for s in [&old.settings, &Settings::default()] {
            assert_eq!(s.close_action, "ask");
            assert!(!s.background_without_tray);
            assert_eq!(s.autostart, "off");
            assert!(s.tray_count && s.tray_always);
        }
    }

    #[test]
    fn brand_logos_are_off_until_asked_for_and_the_old_switch_does_not_count() {
        assert!(!Settings::default().brand_logos);
        let saved: Config = serde_json::from_str(r#"{"settings":{"sender_logos":true}}"#).unwrap();
        assert!(!saved.settings.brand_logos);
        let asked: Settings = serde_json::from_str(r#"{"brand_logos":true}"#).unwrap();
        assert!(asked.brand_logos);
    }

    /// The times of «Snooze» (#95): a config from before them reads with the defaults.
    #[test]
    fn snooze_times_default_for_old_configs() {
        let old: Settings = serde_json::from_str(r#"{"undo_send_secs":5}"#).unwrap();
        for s in [&old, &Settings::default()] {
            assert_eq!((s.day_start.as_str(), s.evening_start.as_str()), ("9:00", "18:00"));
            assert_eq!(s.work_days, vec![1, 2, 3, 4, 5]);
        }
        let mine: Settings = serde_json::from_str(r#"{"day_start":"8:30","work_days":[]}"#).unwrap();
        assert_eq!(mine.day_start, "8:30");
        assert!(mine.work_days.is_empty());
        assert_eq!(mine.evening_start, "18:00");
    }

    /// The note about the three parts of a Markdown letter (#103) shows until it is closed: a
    /// config from before the key reads it as shown, and Settings brings a closed one back.
    #[test]
    fn the_markdown_parts_note_shows_until_it_is_closed() {
        let old: Settings = serde_json::from_str(r#"{"undo_send_secs":5}"#).unwrap();
        assert!(old.markdown_parts_note && Settings::default().markdown_parts_note);
        let closed: Settings = serde_json::from_str(r#"{"markdown_parts_note":false}"#).unwrap();
        assert!(!closed.markdown_parts_note);
    }

    /// A meeting's reminder waits out «Do not disturb», and only that: the level of
    /// notifications is about mail.
    #[test]
    fn a_meeting_reminder_waits_only_for_do_not_disturb() {
        let now = chrono::Utc::now().timestamp();
        for notify in ["none", "people", "all"] {
            let mut s = Settings {
                notify: notify.into(),
                ..Settings::default()
            };
            assert!(s.may_remind(), "{notify}");
            s.dnd_until = now + 3600;
            assert!(!s.may_remind(), "{notify}");
            s.dnd_until = now - 1;
            assert!(s.may_remind(), "{notify}");
        }
    }

    #[test]
    fn keys_keep_only_the_users_changes() {
        let old: Settings = serde_json::from_str(r#"{"undo_send_secs":5}"#).unwrap();
        assert!(old.keybindings.custom.is_empty() && old.keybindings.dismissed.is_empty());
        let mine: Settings = serde_json::from_str(
            r#"{"keybindings":{"custom":{"core.reply-all":["Shift+r"],"core.archive":[]},"dismissed":["snooze.open:h"]}}"#,
        )
        .unwrap();
        assert_eq!(mine.keybindings.custom["core.reply-all"], vec!["Shift+r".to_string()]);
        // No key at all is a choice too: kept, not dropped as empty.
        assert!(mine.keybindings.custom["core.archive"].is_empty());
        assert_eq!(mine.keybindings.dismissed, vec!["snooze.open:h".to_string()]);
        let again: Settings = serde_json::from_str(&serde_json::to_string(&mine).unwrap()).unwrap();
        assert_eq!(again, mine);
    }

    #[test]
    fn a_patch_changes_only_the_keys_it_names() {
        let mut base = Settings::default();
        base.keybindings.custom.insert("core.reply".into(), vec!["q".into()]);
        let mut value = serde_json::to_value(&base).unwrap();
        merge(
            &mut value,
            serde_json::json!({ "dnd_until": 123, "keybindings": { "custom": {}, "dismissed": ["snooze.open:h"] } }),
        );
        let merged: Settings = serde_json::from_value(value).unwrap();
        assert_eq!(merged.dnd_until, 123);
        // An empty object is a value like any other: it clears the key it names («Reset»).
        assert!(merged.keybindings.custom.is_empty());
        assert_eq!(merged.keybindings.dismissed, vec!["snooze.open:h".to_string()]);
        // The keys the patch does not name keep what they had.
        assert_eq!(merged.undo_send_secs, Settings::default().undo_send_secs);
        assert_eq!(merged.theme, Settings::default().theme);
    }

    #[test]
    fn a_signature_from_before_becomes_the_default_one() {
        lang::pin(Lang::Ru);
        let dir = std::env::temp_dir().join(format!("depesha-config-{}", std::process::id()));
        let path = dir.join("accounts.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            r#"{"accounts":[{"id":"a","display_name":"Иван","email":"ivan@example.com","username":"ivan",
                "imap":{"host":"h","port":993,"security":"tls"},"smtp":{"host":"h","port":465,"security":"tls"},
                "signature":"Иван Петров\nexample.com"},
              {"id":"b","display_name":"B","email":"b@example.com","username":"b",
                "imap":{"host":"h","port":993,"security":"tls"},"smtp":{"host":"h","port":465,"security":"tls"}}],
              "settings":{}}"#,
        )
        .unwrap();
        let mut config = load(&path).unwrap().config;
        adopt_old_signatures(&mut config);
        let a = &config.accounts[0];
        assert_eq!(a.signatures.len(), 1);
        assert_eq!(a.signatures[0].name, "Подпись");
        assert_eq!(a.signatures[0].text, "Иван Петров\nexample.com");
        assert_eq!(a.default_signature.as_deref(), Some(a.signatures[0].id.as_str()));
        assert!(config.accounts[1].signatures.is_empty() && config.accounts[1].default_signature.is_none());
        // Saved and read again, it is the same, and the old field is not written back.
        save(&path, &config).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("\"signature\""));
        let mut again = load(&path).unwrap().config;
        adopt_old_signatures(&mut again);
        assert_eq!(again.accounts[0].signatures, config.accounts[0].signatures);
        assert_eq!(
            again.accounts[0].default_signature,
            config.accounts[0].default_signature
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A value the file has and this version does not know (a setting of a newer version, or a
    /// typo) must not cost the mailboxes: the settings keep strings, so it reads as it is (#143).
    #[test]
    fn an_unknown_setting_value_loses_no_mailbox() {
        let dir = std::env::temp_dir().join(format!("depesha-config-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        std::fs::write(
            &path,
            r#"{"accounts":[{"id":"a","display_name":"A","email":"a@example.org","username":"a@example.org",
                "imap":{"host":"imap.example.org","port":993,"security":"tls"},
                "smtp":{"host":"smtp.example.org","port":465,"security":"tls"},"save_sent_copy":true}],
               "settings":{"theme":"future","notify":"sometimes","offline":"forever","letter_view":"hologram",
                "close_action":"explode","autostart":"maybe","updates":"never-ever","language":"klingon","quota_repeat":"hourly"}}"#,
        )
        .unwrap();
        let config = load(&path).unwrap().config;
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(config.accounts.len(), 1, "the mailbox stays");
        assert_eq!(config.accounts[0].email, "a@example.org");
        assert_eq!(config.settings.theme, "future");
        assert_eq!(config.settings.offline, "forever");
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("depesha-config-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_that_does_not_parse_is_set_aside_as_it_was() {
        let unknown_enum = r#"{"accounts":[{"id":"a","display_name":"A","email":"a@example.org","username":"a",
            "imap":{"host":"i","port":993,"security":"quantum"},"smtp":{"host":"s","port":465,"security":"tls"}}]}"#;
        let cases: [(&str, &[u8], Unread); 4] = [
            ("cut", &unknown_enum.as_bytes()[..40], Unread::Damaged),
            ("enum", unknown_enum.as_bytes(), Unread::OtherVersion),
            ("empty", b"", Unread::Damaged),
            ("binary", b"\xff\xfe\x00", Unread::Damaged),
        ];
        for (name, bytes, why) in cases {
            let dir = scratch(name);
            let path = dir.join("accounts.json");
            std::fs::write(&path, bytes).unwrap();
            let loaded = load(&path).unwrap();
            assert!(loaded.config.accounts.is_empty(), "{name}");
            let aside = loaded.set_aside.unwrap();
            assert_eq!(aside.why, why, "{name}");
            let kept = aside.path;
            assert_eq!(kept.parent(), Some(dir.as_path()), "{name}");
            let file = kept.file_name().unwrap().to_str().unwrap();
            assert!(
                file.starts_with("accounts.broken-") && file.ends_with(".json"),
                "{file}"
            );
            assert_eq!(std::fs::read(&kept).unwrap(), bytes, "{name}");
            assert!(!path.exists(), "{name}");
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn a_second_broken_file_does_not_overwrite_the_first() {
        let dir = scratch("twice");
        let path = dir.join("accounts.json");
        std::fs::write(&path, "first").unwrap();
        let first = load(&path).unwrap().set_aside.unwrap().path;
        std::fs::write(&path, "second").unwrap();
        let second = load(&path).unwrap().set_aside.unwrap().path;
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "second");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_file_is_a_first_start() {
        let dir = scratch("none");
        let loaded = load(&dir.join("accounts.json")).unwrap();
        assert!(loaded.config.accounts.is_empty() && loaded.set_aside.is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_an_empty_config() {
        let dir = scratch("unreadable");
        let path = dir.join("accounts.json");
        std::fs::create_dir_all(&path).unwrap();
        assert!(load(&path).is_err());
        assert!(path.is_dir(), "left where it is");
        std::fs::remove_dir_all(&dir).ok();
    }
}
