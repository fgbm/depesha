use std::sync::Arc;

use depesha_core::{
    domain::{Addr, FolderRole},
    store::{FolderInfo, LetterId, MessageRow, Reader},
};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    access::Right,
    host::{NewLetter, OldDraft},
    reading::{Env, NO_MAILBOX, Out, text},
};

const TEXT_MOST: usize = 50_000;
const SUBJECT_MOST: usize = 300;
const ADDRS_MOST: usize = 50;
const EMAIL_MOST: usize = 254;
const NAME_MOST: usize = 100;
const GONE: &str = "That draft is gone: the user changed, sent or deleted it. Write a new one without replaces.";

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct DraftArgs {
    /// The id of the letter to answer, as the answers of search_letters or read_thread gave it. The recipients and the subject come from it.
    pub reply_to: Option<String>,
    /// With reply_to: answer everyone, not only the sender.
    pub reply_all: Option<bool>,
    /// The id of a letter to forward, as search_letters or read_thread gave it. The subject, the letter and its files come from it; say who gets it with to and cc.
    pub forward: Option<String>,
    /// Of a new letter only: the id, address or name from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
    /// Of a new letter or a forward: up to 50 addresses with cc, as a@b.org or Name <a@b.org>.
    pub to: Option<Vec<String>>,
    /// Of a new letter or a forward.
    pub cc: Option<Vec<String>>,
    /// Of a new letter only, up to 300 characters.
    pub subject: Option<String>,
    /// What to write: plain text, up to 50000 characters, without signature, quote or the forwarded letter. Of a forward it may be empty.
    pub text: String,
    /// The id of a draft this one takes the place of: one you wrote, or with the right to others' drafts any draft.
    pub replaces: Option<String>,
}

// Bidi controls and line separators reorder or break how a name or an address looks.
// Joiners stay allowed in a name: Persian and Indic names and emoji sequences use them.
fn reorders(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

// An address with an invisible character looks like another address.
fn invisible(c: char) -> bool {
    reorders(c) || matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

/// One address as `a@b.org` or `Name <a@b.org>`.
fn parse_addr(wanted: &str) -> Option<Addr> {
    let wanted = wanted.trim();
    let (name, email) = match (wanted.strip_suffix('>'), wanted.rfind('<')) {
        (Some(inside), Some(open)) if open < inside.len() => (&wanted[..open], &inside[open + 1..]),
        _ => ("", wanted),
    };
    let name = name.trim();
    let name = name
        .strip_prefix('"')
        .and_then(|n| n.strip_suffix('"'))
        .unwrap_or(name)
        .trim();
    if name.chars().any(|c| c.is_control() || reorders(c)) || name.chars().count() > NAME_MOST {
        return None;
    }
    let email = email.trim();
    let (local, domain) = email.split_once('@')?;
    let bad = |c: char| c.is_control() || c.is_whitespace() || invisible(c) || "<>,;\"@".contains(c);
    if local.is_empty()
        || domain.is_empty()
        || local.chars().any(bad)
        || domain.chars().any(bad)
        || email.chars().count() > EMAIL_MOST
    {
        return None;
    }
    Some(Addr {
        name: (!name.is_empty()).then(|| name.to_owned()),
        email: email.to_owned(),
    })
}

fn parse_addrs(list: Option<Vec<String>>, field: &str) -> Result<Vec<Addr>, String> {
    list.unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(n, one)| {
            parse_addr(one).ok_or_else(|| {
                format!(
                    "Address number {} of {field} is not valid. Write it as a@b.org or Name <a@b.org>.",
                    n + 1
                )
            })
        })
        .collect()
}

fn clean_text(wanted: &str) -> Result<String, String> {
    let unified = wanted.replace("\r\n", "\n");
    let kept: String = unified
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let kept = kept.trim();
    if kept.chars().count() > TEXT_MOST {
        return Err(format!("text is longer than {TEXT_MOST} characters. Shorten it."));
    }
    Ok(kept.to_owned())
}

fn clean_subject(wanted: &str) -> String {
    let spaced: String = wanted.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    spaced.trim().chars().take(SUBJECT_MOST).collect()
}

pub(crate) fn in_drafts(folders: &[FolderInfo], row: &MessageRow) -> bool {
    folders.iter().any(|f| {
        f.account_id == row.account_id && f.folder.name == row.folder && f.folder.role == Some(FolderRole::Drafts)
    })
}

impl Env {
    fn mailbox_of_new(&self, wanted: Option<&str>) -> Result<String, String> {
        if let Some(wanted) = wanted {
            return self.resolve(wanted);
        }
        let mut mine = self.mailboxes();
        match (mine.pop(), mine.is_empty()) {
            (Some(only), true) => Ok(only.id),
            (Some(_), false) => {
                Err("You have more than one mailbox: say which with mailbox. Call list_mailboxes.".to_owned())
            }
            (None, _) => Err(NO_MAILBOX.to_owned()),
        }
    }

    /// The letter a draft answers or forwards: never a draft itself.
    async fn based_on(&self, reader: &Arc<Reader>, id: &str, is_draft: &str) -> Result<MessageRow, String> {
        let row = self.find(reader, id).await?;
        let folders = self.folders_of(reader, vec![row.account_id.clone()]).await?;
        if in_drafts(&folders, &row) {
            return Err(is_draft.to_owned());
        }
        Ok(row)
    }

    /// The draft a new one takes the place of, in the new one's mailbox.
    async fn replaced(&self, reader: &Arc<Reader>, id: &str, account_id: &str) -> Result<MessageRow, String> {
        let row = self.find(reader, id).await.map_err(|_| GONE.to_owned())?;
        if row.account_id != account_id {
            return Err("The draft to replace is in another mailbox. Write a new one without replaces.".to_owned());
        }
        // The app moves a replaced draft of another to the Trash, so this must be a draft.
        let folders = self.folders_of(reader, vec![row.account_id.clone()]).await?;
        if !in_drafts(&folders, &row) {
            return Err(
                "That letter is not a draft: only a draft can be replaced. Write a new one without replaces."
                    .to_owned(),
            );
        }
        Ok(row)
    }

    pub async fn write_draft(&self, args: DraftArgs) -> Out {
        let answering = args.reply_to.is_some();
        let forwarding = args.forward.is_some();
        if forwarding && answering {
            return Err(
                "A draft either answers a letter or forwards one: give reply_to or forward, not both.".to_owned(),
            );
        }
        if answering && (args.mailbox.is_some() || args.to.is_some() || args.cc.is_some() || args.subject.is_some()) {
            return Err(
                "An answer takes its recipients and subject from the letter: leave out mailbox, to, cc and subject."
                    .to_owned(),
            );
        }
        if !answering && args.reply_all.is_some() {
            return Err("reply_all goes with reply_to.".to_owned());
        }
        if forwarding && (args.mailbox.is_some() || args.subject.is_some()) {
            return Err(
                "A forward takes its mailbox and subject from the letter: leave out mailbox and subject.".to_owned(),
            );
        }
        if forwarding && args.to.as_ref().is_none_or(Vec::is_empty) {
            return Err("Say who gets the forward: give to.".to_owned());
        }
        let text_of_letter = clean_text(&args.text)?;
        if text_of_letter.is_empty() && !forwarding {
            return Err("text is empty. Write what the letter says.".to_owned());
        }
        let subject = clean_subject(args.subject.as_deref().unwrap_or_default());
        let to = parse_addrs(args.to, "to")?;
        let cc = parse_addrs(args.cc, "cc")?;
        if to.len() + cc.len() > ADDRS_MOST {
            return Err(format!("Give at most {ADDRS_MOST} addresses in to and cc together."));
        }
        let reader = self.reader()?;
        let reply_to = match &args.reply_to {
            Some(id) => Some(
                self.based_on(&reader, id, "That letter is a draft: a draft cannot be answered.")
                    .await?,
            ),
            None => None,
        };
        let forward = match &args.forward {
            Some(id) => Some(
                self.based_on(&reader, id, "That letter is a draft: a draft cannot be forwarded.")
                    .await?,
            ),
            None => None,
        };
        let account_id = match reply_to.as_ref().or(forward.as_ref()) {
            Some(row) => row.account_id.clone(),
            None => self.mailbox_of_new(args.mailbox.as_deref())?,
        };
        let replaces = match &args.replaces {
            Some(id) => Some(self.replaced(&reader, id, &account_id).await?),
            None => None,
        };
        self.note.mailbox(&account_id);
        let letter = NewLetter {
            account_id: account_id.clone(),
            reply_to,
            reply_all: args.reply_all.unwrap_or(false),
            forward,
            to,
            cc,
            subject,
            text: text_of_letter,
            replaces,
        };
        let saved = self.host.draft(&self.grant, letter).await?;
        self.note.letters(1);
        if let Some(OldDraft::Trashed(action)) = saved.old {
            self.note.action(action);
        }
        let old = old_draft(saved.old, self.grant.may(Right::Order));
        let email = self.email_of(&account_id);
        text(match saved.row {
            Some(row) => {
                let id = LetterId::of(&row);
                // The link goes last, alone on its line: a dot after it gets copied into its `sig`.
                let link = self.host.link(&row).map_or_else(String::new, |link| {
                    format!("\nThis link opens the draft in Depesha; give it to the user:\n{link}")
                });
                format!(
                    "The draft is in Drafts of {email}, id {id}. The user reads it and sends it. To change it, call write_draft with replaces {id}.{old}{link}"
                )
            }
            None => format!("The draft is in Drafts of {email}. The user reads it and sends it.{old}"),
        })
    }
}

/// `undo` is named only to an agent that may call it.
fn old_draft(old: Option<OldDraft>, undo: bool) -> String {
    match old {
        None => String::new(),
        Some(OldDraft::Trashed(action)) => {
            let back = action.filter(|_| undo).map_or_else(String::new, |action| {
                format!(" To take it back, call undo with action {action}.")
            });
            format!(" The old version went to the Trash.{back}")
        }
        Some(OldDraft::Kept) => " The old version could not be moved to the Trash and stayed in Drafts.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(name: Option<&str>, email: &str) -> Option<Addr> {
        Some(Addr {
            name: name.map(str::to_owned),
            email: email.to_owned(),
        })
    }

    #[test]
    fn an_address_is_plain_or_named() {
        assert_eq!(parse_addr(" a@b.org "), some(None, "a@b.org"));
        assert_eq!(parse_addr("Ann Lee <a@b.org>"), some(Some("Ann Lee"), "a@b.org"));
        assert_eq!(parse_addr("\"Lee, Ann\" <a@b.org>"), some(Some("Lee, Ann"), "a@b.org"));
        assert_eq!(parse_addr("Иван <i@пример.рф>"), some(Some("Иван"), "i@пример.рф"));
        assert_eq!(parse_addr(" <a@b.org>"), some(None, "a@b.org"));
        assert_eq!(parse_addr("\"\" <a@b.org>"), some(None, "a@b.org"));
        let joined = "\u{0645}\u{06CC}\u{200C}\u{062E}";
        assert_eq!(
            parse_addr(&format!("{joined} <a@b.org>")),
            some(Some(joined), "a@b.org")
        );
    }

    #[test]
    fn a_bad_address_is_refused() {
        for bad in [
            "",
            "a",
            "a@",
            "@b.org",
            "a@b@c.org",
            "a@b.org, c@d.org",
            "a@b.org; c@d.org",
            "a\n@b.org",
            "a@b.\norg",
            "a b@c.org",
            "An\nn <a@b.org>",
            "Ann <a@b.org",
            "Ann <>",
            "<a@b.org> Ann",
            "a@b.org>",
            "Ann <<a@b.org>>",
            "\"a@b.org",
            "a\u{202E}gro.b@c.org",
            "a@b\u{200B}.org",
            "a\u{200D}@b.org",
            "\u{FEFF}a@b.org",
            "Ann <a@b.org\u{2060}>",
            "Ann\u{202E} <a@b.org>",
            "\u{2066}Ann <a@b.org>",
            "An\u{2028}n <a@b.org>",
            "Ann\u{061C} <a@b.org>",
            "a\u{061C}@b.org",
            "Ann\u{200F} <a@b.org>",
        ] {
            assert_eq!(parse_addr(bad), None, "{bad:?}");
        }
        assert_eq!(parse_addr(&format!("{}@b.org", "a".repeat(250))), None);
        assert_eq!(parse_addr(&format!("{} <a@b.org>", "n".repeat(101))), None);
        assert!(parse_addr(&format!("{} <a@b.org>", "n".repeat(100))).is_some());
    }

    #[test]
    fn the_text_is_cleaned() {
        assert_eq!(clean_text("  a\r\nb\tc\u{7}d\r\n").as_deref(), Ok("a\nb\tcd"));
        assert_eq!(clean_text(" \n\u{7} ").as_deref(), Ok(""));
        assert!(clean_text(&"x".repeat(TEXT_MOST)).is_ok());
        assert!(clean_text(&"x".repeat(TEXT_MOST + 1)).is_err());
    }

    #[test]
    fn the_answer_tells_where_the_old_version_went() {
        assert_eq!(old_draft(None, true), "");
        assert_eq!(
            old_draft(Some(OldDraft::Trashed(Some(4))), true),
            " The old version went to the Trash. To take it back, call undo with action 4."
        );
        assert_eq!(
            old_draft(Some(OldDraft::Trashed(Some(4))), false),
            " The old version went to the Trash."
        );
        assert_eq!(
            old_draft(Some(OldDraft::Trashed(None)), true),
            " The old version went to the Trash."
        );
        assert_eq!(
            old_draft(Some(OldDraft::Kept), true),
            " The old version could not be moved to the Trash and stayed in Drafts."
        );
    }

    #[test]
    fn the_subject_is_one_short_line() {
        assert_eq!(clean_subject("a\r\nb\u{7}c"), "a  b c");
        assert_eq!(clean_subject(&"я".repeat(400)).chars().count(), SUBJECT_MOST);
    }
}
