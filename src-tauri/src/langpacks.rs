//! Language packs (#3): a JSON file of interface strings that the user installs, with no code.
//! The backend checks the shape of a pack; which keys exist is the interface's to know.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::error::{CmdError, CmdResult};
use crate::tr;

const FORMAT: u32 = 1;
/// Far above a full pack: the English strings are about 150 KB.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_STRING: usize = 4000;
const PLURAL_FORMS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];
/// The languages built into the interface, and the setting's own value.
const RESERVED: [&str; 3] = ["en", "ru", "auto"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(untagged)]
pub enum PackString {
    Plain(String),
    /// Plural forms by the category of `Intl.PluralRules`; `other` is required.
    Plural(BTreeMap<String, String>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LanguagePack {
    pub format: u32,
    /// The value of the `language` setting: `de`, `pt-br`.
    pub id: String,
    /// The name in the language itself, as the list shows it.
    pub name: String,
    /// The tag for dates, numbers and plural rules: `de-DE`.
    pub locale: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub author: Option<String>,
    pub strings: BTreeMap<String, PackString>,
}

/// A pack without its strings, for the list in Settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LanguagePackInfo {
    pub id: String,
    pub name: String,
    pub locale: String,
    pub version: String,
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Why the installed file is not used: it fails the checks. The list shows it so it can be removed.
    #[cfg_attr(test, ts(optional))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl LanguagePack {
    fn info(&self) -> LanguagePackInfo {
        LanguagePackInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            locale: self.locale.clone(),
            version: self.version.clone(),
            author: self.author.clone(),
            problem: None,
        }
    }
}

fn bad(msg: String) -> CmdError {
    CmdError::new(depesha_core::ErrorKind::Input, msg)
}

/// `de`, `pt-br`, `zh-hant`: a lowercase language subtag and optional subtags. It is a file name too.
fn valid_id(id: &str) -> bool {
    let mut parts = id.split('-');
    let lang_ok = parts
        .next()
        .is_some_and(|p| (2..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_lowercase()));
    lang_ok
        && id.len() <= 35
        && parts.all(|p| (1..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
        && !RESERVED.contains(&id)
}

/// `de`, `de-DE`, `zh-Hant-TW`, `es-419`: what `Intl` takes. A tag it refuses (`de-1`) would
/// throw in every date and plural of the interface.
fn valid_locale(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let alpha = |p: &str, n: std::ops::RangeInclusive<usize>| {
        n.contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphabetic())
    };
    let digits = |p: &str| p.len() == 3 && p.chars().all(|c| c.is_ascii_digit());
    let variant = |p: &str| (5..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric());
    tag.len() <= 35
        && parts.next().is_some_and(|p| alpha(p, 2..=3))
        && parts.all(|p| alpha(p, 4..=4) || alpha(p, 2..=2) || digits(p) || variant(p))
}

fn text_field(name: &str, value: &str, max: usize) -> CmdResult<()> {
    if value.trim().is_empty() || value.chars().count() > max {
        return Err(bad(tr!(
            "“{name}” must be 1 to {max} characters",
            "«{name}» должно быть от 1 до {max} символов"
        )));
    }
    Ok(())
}

/// A pack as read from its file, checked; the error names what is wrong.
pub fn parse(text: &str) -> CmdResult<LanguagePack> {
    let pack: LanguagePack = serde_json::from_str(text)
        .map_err(|e| bad(tr!("This is not a language pack: {e}", "Это не языковой пакет: {e}")))?;
    if pack.format != FORMAT {
        let format = pack.format;
        return Err(bad(tr!(
            "Pack format {format} is not supported; this version reads format {FORMAT}",
            "Формат пакета {format} не поддерживается; эта версия читает формат {FORMAT}"
        )));
    }
    if !valid_id(&pack.id) {
        let id = &pack.id;
        return Err(bad(tr!(
            "“{id}” is not a language id such as “de” or “pt-br”, or it is built in",
            "«{id}» — не код языка вроде «de» или «pt-br», или это встроенный язык"
        )));
    }
    if !valid_locale(&pack.locale) {
        let locale = &pack.locale;
        return Err(bad(tr!(
            "“{locale}” is not a locale such as “de-DE”",
            "«{locale}» — не локаль вроде «de-DE»"
        )));
    }
    text_field("name", &pack.name, 64)?;
    text_field("version", &pack.version, 32)?;
    if let Some(author) = &pack.author {
        text_field("author", author, 200)?;
    }
    for (key, value) in &pack.strings {
        check_string(key, value)?;
    }
    Ok(pack)
}

fn check_string(key: &str, value: &PackString) -> CmdResult<()> {
    let long = |s: &String| s.chars().count() > MAX_STRING;
    let wrong = match value {
        PackString::Plain(s) => long(s),
        PackString::Plural(forms) => {
            !forms.contains_key("other")
                || forms.keys().any(|k| !PLURAL_FORMS.contains(&k.as_str()))
                || forms.values().any(long)
        }
    };
    if key.is_empty() || key.len() > 128 || wrong {
        return Err(bad(tr!(
            "The string “{key}” is not valid: text up to {MAX_STRING} characters, or plural forms with “other”",
            "Строка «{key}» неверна: нужен текст до {MAX_STRING} символов или формы множественного числа с «other»"
        )));
    }
    Ok(())
}

fn read_text(path: &Path) -> CmdResult<String> {
    if std::fs::metadata(path)?.len() > MAX_BYTES {
        return Err(bad(tr!("The file is larger than 2 MB", "Файл больше 2 МБ")));
    }
    Ok(std::fs::read_to_string(path)?)
}

fn read_checked(path: &Path) -> CmdResult<LanguagePack> {
    parse(&read_text(path)?)
}

fn root(app: &tauri::AppHandle) -> CmdResult<PathBuf> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| CmdError::new(depesha_core::ErrorKind::Io, e.to_string()))?
        .join("languages");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn file_of(dir: &Path, id: &str) -> CmdResult<PathBuf> {
    if !valid_id(id) {
        return Err(bad(format!("bad language id: {id}")));
    }
    Ok(dir.join(format!("{id}.json")))
}

/// Whether `id` names an installed pack that passes the checks; the built-in languages and `auto` never do.
pub fn installed(app: &tauri::AppHandle, id: &str) -> bool {
    valid_id(id) && root(app).is_ok_and(|dir| usable_in(&dir, id))
}

fn usable_in(dir: &Path, id: &str) -> bool {
    matches!(get_in(dir, id), Ok(Some(_)))
}

pub fn list(app: &tauri::AppHandle) -> CmdResult<Vec<LanguagePackInfo>> {
    list_in(&root(app)?)
}

/// The packs in the folder by name. A file that fails the checks is listed with its problem.
fn list_in(dir: &Path) -> CmdResult<Vec<LanguagePackInfo>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(id) = path.file_stem().and_then(|s| s.to_str()).filter(|id| valid_id(id)) else {
            continue;
        };
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        match read_checked(&path) {
            Ok(p) if p.id == id => out.push(p.info()),
            // A file renamed by hand is not the pack its name says.
            Ok(p) => out.push(broken(id, format!("the file holds the pack “{}”", p.id))),
            Err(e) => out.push(broken(id, e.message)),
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    Ok(out)
}

fn broken(id: &str, problem: String) -> LanguagePackInfo {
    LanguagePackInfo {
        id: id.into(),
        name: id.into(),
        locale: String::new(),
        version: String::new(),
        author: None,
        problem: Some(problem),
    }
}

pub fn get(app: &tauri::AppHandle, id: &str) -> CmdResult<Option<LanguagePack>> {
    get_in(&root(app)?, id)
}

fn get_in(dir: &Path, id: &str) -> CmdResult<Option<LanguagePack>> {
    let path = file_of(dir, id)?;
    if !path.exists() {
        return Ok(None);
    }
    let pack = read_checked(&path)?;
    Ok((pack.id == id).then_some(pack))
}

pub fn install(app: &tauri::AppHandle, from: &Path) -> CmdResult<LanguagePackInfo> {
    install_into(&root(app)?, from)
}

/// Copies a checked pack under its id, replacing an older one; a half-written file never shows.
fn install_into(dir: &Path, from: &Path) -> CmdResult<LanguagePackInfo> {
    let text = read_text(from)?;
    let pack = parse(&text)?;
    let to = file_of(dir, &pack.id)?;
    let part = dir.join(format!(".{}.part", pack.id));
    let written = std::fs::write(&part, &text).and_then(|()| std::fs::rename(&part, &to));
    if let Err(e) = written {
        depesha_core::removed("remove the unfinished language pack", std::fs::remove_file(&part));
        return Err(e.into());
    }
    Ok(pack.info())
}

pub fn remove(app: &tauri::AppHandle, id: &str) -> CmdResult<()> {
    remove_in(&root(app)?, id)
}

fn remove_in(dir: &Path, id: &str) -> CmdResult<()> {
    let path = file_of(dir, id)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("depesha-langpacks-{name}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn german() -> serde_json::Value {
        serde_json::json!({
            "format": 1, "id": "de", "name": "Deutsch", "locale": "de-DE", "version": "1.0",
            "strings": {
                "toast.sent": "Gesendet",
                "count.messages": { "one": "{n} Nachricht", "other": "{n} Nachrichten" }
            }
        })
    }

    fn with(change: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut v = german();
        change(&mut v);
        v.to_string()
    }

    #[test]
    fn a_pack_is_read_with_plain_and_plural_strings() {
        crate::lang::pin(crate::lang::Lang::En);
        let p = parse(&german().to_string()).unwrap();
        assert_eq!(p.id, "de");
        assert_eq!(p.strings["toast.sent"], PackString::Plain("Gesendet".into()));
        assert!(matches!(&p.strings["count.messages"], PackString::Plural(f) if f["other"] == "{n} Nachrichten"));
        assert!(p.author.is_none());
    }

    #[test]
    fn a_pack_with_a_wrong_shape_is_refused() {
        crate::lang::pin(crate::lang::Lang::En);
        let wrong = [
            with(|v| v["format"] = 2.into()),
            with(|v| v["id"] = "en".into()),
            with(|v| v["id"] = "ru".into()),
            with(|v| v["id"] = "auto".into()),
            with(|v| v["id"] = "../x".into()),
            with(|v| v["id"] = "DE".into()),
            with(|v| v["locale"] = "de_DE".into()),
            with(|v| v["name"] = " ".into()),
            with(|v| v["version"] = "".into()),
            with(|v| v["strings"]["x"] = 5.into()),
            with(|v| v["strings"]["x"] = serde_json::json!({ "one": "a" })),
            with(|v| v["strings"]["x"] = serde_json::json!({ "other": "a", "several": "b" })),
            with(|v| v["strings"]["x"] = "a".repeat(MAX_STRING + 1).into()),
            "not json".to_string(),
        ];
        for text in wrong {
            assert!(parse(&text).is_err(), "accepted: {text}");
        }
    }

    #[test]
    fn locales_are_what_intl_takes() {
        for ok in ["de", "de-DE", "zh-Hant-TW", "es-419", "sl-rozaj", "fil"] {
            assert!(valid_locale(ok), "{ok}");
        }
        for wrong in ["", "x", "1", "123", "de-1", "de-x", "en-US-u", "de_DE", "deutsch-de"] {
            assert!(!valid_locale(wrong), "{wrong}");
        }
    }

    #[test]
    fn region_ids_are_accepted() {
        assert!(valid_id("pt-br"));
        assert!(valid_id("zh-hant"));
        assert!(valid_id("fil"));
        assert!(!valid_id("de-"));
        assert!(!valid_id("deutsch"));
    }

    #[test]
    fn install_list_get_and_remove() {
        crate::lang::pin(crate::lang::Lang::En);
        let src = folder("src");
        let dir = folder("dir");
        let file = src.join("my-german.json");
        std::fs::write(&file, german().to_string()).unwrap();

        let info = install_into(&dir, &file).unwrap();
        assert_eq!(info.id, "de");
        assert!(dir.join("de.json").exists());
        assert_eq!(list_in(&dir).unwrap(), vec![info]);
        assert_eq!(get_in(&dir, "de").unwrap().unwrap().name, "Deutsch");

        std::fs::write(&file, with(|v| v["version"] = "1.1".into())).unwrap();
        install_into(&dir, &file).unwrap();
        assert_eq!(list_in(&dir).unwrap()[0].version, "1.1");

        remove_in(&dir, "de").unwrap();
        assert!(list_in(&dir).unwrap().is_empty());
        assert!(get_in(&dir, "de").unwrap().is_none());
        assert!(remove_in(&dir, "../de").is_err());
    }

    #[test]
    fn the_list_shows_broken_and_renamed_files_to_remove() {
        crate::lang::pin(crate::lang::Lang::En);
        let dir = folder("list");
        std::fs::write(dir.join("de.json"), german().to_string()).unwrap();
        std::fs::write(dir.join("fr.json"), german().to_string()).unwrap();
        std::fs::write(dir.join("it.json"), "{").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let list = list_in(&dir).unwrap();
        let shown: Vec<_> = list.iter().map(|p| (p.id.as_str(), p.problem.is_some())).collect();
        assert_eq!(shown, vec![("de", false), ("fr", true), ("it", true)]);
        assert!(get_in(&dir, "fr").unwrap().is_none());
        assert!(usable_in(&dir, "de"));
        assert!(!usable_in(&dir, "fr"));
        assert!(!usable_in(&dir, "it"));
        assert!(!usable_in(&dir, "es"));
    }

    #[test]
    fn a_broken_pack_is_not_installed() {
        crate::lang::pin(crate::lang::Lang::En);
        let src = folder("broken-src");
        let dir = folder("broken-dir");
        let file = src.join("x.json");
        std::fs::write(&file, with(|v| v["id"] = "en".into())).unwrap();
        assert!(install_into(&dir, &file).is_err());
        assert!(list_in(&dir).unwrap().is_empty());
    }

    #[test]
    fn the_packs_in_the_repo_pass_the_install_checks() {
        crate::lang::pin(crate::lang::Lang::En);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../languages");
        let mut seen = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json") {
                let pack = read_checked(&path).unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
                assert_eq!(path.file_stem().unwrap().to_str(), Some(pack.id.as_str()));
                seen += 1;
            }
        }
        assert!(seen > 0);
    }
}
