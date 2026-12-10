use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    changing::take_back,
    host::{KeyGroup, KeyInfo, KeyProblem, KeysChange, KeysNotDone, SetNote},
    letters,
    reading::{Env, Out, text},
    settings::NOTHING_CHANGED,
};

const COMMAND_MOST: usize = 100;
const KEYS_MOST: usize = 4;
const KEY_MOST: usize = 40;
const HOW: &str = "Keys are named as Depesha saves them: Mod is Ctrl, ⌘ on macOS. Give change_keys keys like Ctrl+K, \
Shift+R or g; a Russian letter counts as the key it sits on.";
// The areas of the «Keys» page in its order, with the notes the page gives them.
const GROUPS: [(KeyGroup, &str); 4] = [
    (
        KeyGroup::Everywhere,
        "Everywhere (in the main window; the palette and printing in the letter window too)",
    ),
    (
        KeyGroup::List,
        "List and letter (in the main window, when no text field has the focus)",
    ),
    (
        KeyGroup::Compose,
        "Letter window (in the letter window only; single letters type into the text there)",
    ),
    (
        KeyGroup::Other,
        "Other commands (from the command palette, in the main window)",
    ),
];

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ChangeKeysArgs {
    /// The id of a command from read_keys, as core.reply.
    pub command: String,
    /// Every key the command gets, up to 4, as Ctrl+K, Shift+R or g; they replace its keys. An empty list takes all its keys off.
    pub keys: Vec<String>,
}

fn keys_or(keys: &[String], none: &str) -> String {
    if keys.is_empty() {
        none.to_owned()
    } else {
        letters::field(&keys.join(", "))
    }
}

// Ids, titles and keys go through `letters::field`: plugins name their commands.
fn line(info: &KeyInfo) -> String {
    let mut out = format!(
        "{} — {}: {} (default: {})",
        letters::field(&info.id),
        letters::field(&info.title),
        keys_or(&info.keys, "no key"),
        keys_or(&info.defaults, "none")
    );
    if info.changed {
        out.push_str(", changed");
    }
    if info.locked {
        out.push_str(", cannot be changed");
    }
    out
}

fn listed(commands: &[KeyInfo]) -> String {
    let mut out = format!("Keys of the commands of Depesha (change them with change_keys).\n{HOW}\n");
    if commands.is_empty() {
        out.push_str("\nThe main window listed no commands.\n");
    }
    for (group, heading) in GROUPS {
        let lines: Vec<String> = commands.iter().filter(|c| c.group == group).map(line).collect();
        if !lines.is_empty() {
            out.push_str(&format!("\n{heading}:\n{}\n", lines.join("\n")));
        }
    }
    out
}

fn refusal(why: KeysNotDone, command: &str, title: &str) -> String {
    let why = match why {
        KeysNotDone::Unknown => format!("No command {}. Call read_keys.", letters::field(command)),
        KeysNotDone::Locked => format!("{title} keeps its key."),
        KeysNotDone::Bad { key } => format!(
            "{} is not a key. Write keys like Ctrl+K, Shift+R or g.",
            letters::field(&key)
        ),
        KeysNotDone::Problem { key, kind } => {
            let key = letters::field(&key);
            match kind {
                KeyProblem::System => format!("{key} stays with copy, paste and cut."),
                KeyProblem::Palette => format!("{key} opens the command palette."),
                KeyProblem::Letter => {
                    format!("{title} works in the letter window, where {key} types text: use Ctrl or Alt with it.")
                }
            }
        }
        KeysNotDone::Conflict {
            key,
            other,
            other_title,
        } => format!(
            "{} is the key of {} ({}). Take it off that command first, or choose another key.",
            letters::field(&key),
            letters::field(&other_title),
            letters::field(&other)
        ),
        KeysNotDone::Refused(why) => return why,
    };
    format!("{why} {NOTHING_CHANGED}")
}

// A refusal of the list read on the way to a change; the host's refusal of the right already says nothing changed.
fn unchanged(why: String) -> String {
    if why.ends_with(NOTHING_CHANGED) {
        why
    } else {
        format!("{why} {NOTHING_CHANGED}")
    }
}

fn limited(args: &ChangeKeysArgs) -> Result<(), String> {
    let count = args.command.chars().count();
    if count == 0 || count > COMMAND_MOST {
        return Err(format!(
            "command must be the id of a command from read_keys, at most {COMMAND_MOST} characters. {NOTHING_CHANGED}"
        ));
    }
    if args.keys.len() > KEYS_MOST {
        return Err(format!("Give at most {KEYS_MOST} keys. {NOTHING_CHANGED}"));
    }
    if args.keys.iter().any(|key| key.chars().count() > KEY_MOST) {
        return Err(format!(
            "Each key must be at most {KEY_MOST} characters. {NOTHING_CHANGED}"
        ));
    }
    Ok(())
}

impl Env {
    pub async fn read_keys(&self) -> Out {
        let commands = self.host.keys(&self.grant).await?;
        text(listed(&commands))
    }

    pub async fn change_keys(&self, args: ChangeKeysArgs) -> Out {
        limited(&args)?;
        let commands = self.host.keys(&self.grant).await.map_err(unchanged)?;
        let Some(found) = commands.iter().find(|c| c.id == args.command) else {
            return Err(refusal(KeysNotDone::Unknown, &args.command, ""));
        };
        let (command, title) = (args.command, letters::field(&found.title));
        let change = KeysChange {
            command: command.clone(),
            title: title.clone(),
            keys: args.keys,
        };
        let done = self
            .host
            .change_keys(&self.grant, change)
            .await
            .map_err(|why| refusal(why, &command, &title))?;
        let Some(action) = done.action else {
            return text(format!("Nothing changed: {title} already has these keys."));
        };
        self.note.action(Some(action));
        let now = keys_or(&done.keys, "no key");
        self.note.set(SetNote::Keys {
            command: command.clone(),
            title: title.clone(),
            keys: done.keys,
        });
        text(format!("{title} ({command}) now has {now}.{}", take_back(action)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str, group: KeyGroup, keys: &[&str], defaults: &[&str]) -> KeyInfo {
        let owned = |list: &[&str]| list.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
        KeyInfo {
            id: id.into(),
            title: format!("Title of {id}"),
            keys: owned(keys),
            defaults: owned(defaults),
            group,
            locked: false,
            changed: keys != defaults,
        }
    }

    #[test]
    fn a_command_is_one_line_with_its_marks() {
        let mut palette = info("core.palette", KeyGroup::Everywhere, &["Mod+k"], &["Mod+k"]);
        palette.locked = true;
        assert_eq!(
            line(&palette),
            "core.palette — Title of core.palette: Mod+k (default: Mod+k), cannot be changed"
        );
        let reply = info("core.reply", KeyGroup::List, &[], &["r", "Shift+r"]);
        assert_eq!(
            line(&reply),
            "core.reply — Title of core.reply: no key (default: r, Shift+r), changed"
        );
        let quiet = info("x.quiet", KeyGroup::Other, &[], &[]);
        assert_eq!(line(&quiet), "x.quiet — Title of x.quiet: no key (default: none)");
    }

    #[test]
    fn the_groups_follow_the_page_and_an_empty_one_is_left_out() {
        let text = listed(&[
            info("o", KeyGroup::Other, &[], &[]),
            info("e", KeyGroup::Everywhere, &["Mod+p"], &["Mod+p"]),
            info("c", KeyGroup::Compose, &["Mod+Enter"], &["Mod+Enter"]),
        ]);
        let at = |what: &str| text.find(what).unwrap();
        assert!(at("Everywhere (") < at("Letter window (") && at("Letter window (") < at("Other commands ("));
        assert!(!text.contains("List and letter"), "{text}");
        assert!(text.contains("\ne — Title of e: Mod+p (default: Mod+p)\n"), "{text}");
        assert!(listed(&[]).ends_with("The main window listed no commands.\n"));
    }
}
