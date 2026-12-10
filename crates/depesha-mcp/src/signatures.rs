use depesha_core::visible;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    changing::take_back,
    host::{MailboxSignatures, SetNote, SignatureChange, SignatureDone, SignatureWrite},
    letters,
    reading::{Env, Out, text},
    settings::NOTHING_CHANGED,
};

const NAME_MOST: usize = 100;
const TEXT_MOST: usize = 5_000;
const HTML_MOST: usize = 50_000;
const PREVIEW: usize = 200;

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct WriteSignatureArgs {
    /// The id, address or name of a mailbox from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
    /// The id of a signature to replace, as read_settings gives it. Left out, a new signature is added.
    pub signature: Option<String>,
    /// The name the user sees in the list of signatures, up to 100 characters.
    pub name: String,
    /// The signature as plain text, up to 5000 characters: letters in plain text and Markdown get it.
    pub text: String,
    /// The signature as HTML for HTML letters, up to 50000 characters. Scripts and remote pictures are removed. Left out, it is made from text.
    pub html: Option<String>,
    /// true: new letters of the mailbox get this signature. false: they no longer get it. Left out: no change.
    pub for_new: Option<bool>,
    /// true: replies and forwards get this signature. false: they no longer get it. Left out: no change.
    pub for_replies: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct DeleteSignatureArgs {
    /// The id, address or name of a mailbox from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
    /// The id of the signature, as read_settings gives it.
    pub signature: String,
}

fn refused(why: &str) -> String {
    format!("{why} {NOTHING_CHANGED}")
}

/// Kept as one line without invisible characters.
fn clean_name(wanted: &str) -> Result<String, String> {
    let name = visible::line(wanted);
    let count = name.chars().count();
    if count == 0 || count > NAME_MOST {
        return Err(refused(&format!("name must be from 1 to {NAME_MOST} characters.")));
    }
    Ok(name)
}

fn clean_text(wanted: &str) -> Result<String, String> {
    let unified = wanted.replace("\r\n", "\n");
    let kept: String = unified
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let kept = kept.trim();
    let count = kept.chars().count();
    if count == 0 || count > TEXT_MOST {
        return Err(refused(&format!("text must be from 1 to {TEXT_MOST} characters.")));
    }
    Ok(kept.to_owned())
}

/// A blank one counts as left out.
fn given_html(wanted: Option<String>) -> Result<Option<String>, String> {
    let Some(html) = wanted.filter(|h| !h.trim().is_empty()) else {
        return Ok(None);
    };
    if html.chars().count() > HTML_MOST {
        return Err(refused(&format!("html must be at most {HTML_MOST} characters.")));
    }
    Ok(Some(html))
}

/// The text of a signature on one line, as the settings list it, cut to `PREVIEW` characters.
fn preview(text: &str) -> String {
    let joined: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let line = visible::line(&joined.join(" · "));
    if line.chars().count() <= PREVIEW {
        return line;
    }
    let mut cut: String = line.chars().take(PREVIEW - 1).collect();
    cut.push('…');
    cut
}

/// The signatures of the mailboxes the agent sees, for read_settings.
pub(crate) fn listed(mailboxes: &[MailboxSignatures], seen: &[String]) -> String {
    let mut out = String::from("Signatures (change them with write_signature and delete_signature):\n");
    for mailbox in mailboxes.iter().filter(|m| seen.contains(&m.account_id)) {
        out.push_str(&format!("{}:\n", letters::field(&mailbox.address)));
        if mailbox.list.is_empty() {
            out.push_str("  none\n");
        }
        for one in &mailbox.list {
            let mut roles = String::new();
            if one.for_new {
                roles.push_str(", for new letters");
            }
            if one.for_replies {
                roles.push_str(", for replies");
            }
            out.push_str(&format!(
                "  {} \"{}\"{roles}: {}\n",
                letters::field(&one.id),
                letters::field(&one.name),
                preview(&one.text)
            ));
        }
    }
    out
}

fn answer(done: &SignatureDone, change: SignatureChange, email: &str) -> String {
    let name = letters::field(&done.name);
    let mut out = match change {
        SignatureChange::Added => format!(
            "Added the signature \"{name}\" to {email}. Its id is {}.",
            letters::field(&done.id)
        ),
        SignatureChange::Changed => format!("Changed the signature \"{name}\" of {email}."),
        SignatureChange::Deleted => format!("Deleted the signature \"{name}\" of {email}."),
    };
    if let Some(action) = done.action {
        out.push_str(&take_back(action));
    }
    out
}

impl Env {
    /// Refuses an id the mailbox does not have, before anything is asked of the host to change.
    async fn known_signature(&self, account_id: &str, id: &str) -> Result<(), String> {
        let view = self.host.settings(&self.grant).await?;
        let found = view
            .signatures
            .iter()
            .filter(|m| m.account_id == account_id)
            .any(|m| m.list.iter().any(|s| s.id == id));
        if found {
            return Ok(());
        }
        Err(format!(
            "No signature {} in {}. read_settings lists them.",
            letters::field(id),
            letters::field(&self.email_of(account_id))
        ))
    }

    fn settled(&self, account_id: &str, done: &SignatureDone) -> Out {
        let Some(change) = done.change else {
            return text("Nothing changed: the signature already is so.".to_owned());
        };
        let email = self.email_of(account_id);
        self.note.action(done.action);
        self.note.set(SetNote::Signature {
            mailbox: email.clone(),
            name: visible::line(&done.name),
            change,
        });
        text(answer(done, change, &letters::field(&email)))
    }

    pub async fn write_signature(&self, args: WriteSignatureArgs) -> Out {
        let name = clean_name(&args.name)?;
        let text_of = clean_text(&args.text)?;
        let html = given_html(args.html)?;
        let account_id = self.mailbox_of_new(args.mailbox.as_deref())?;
        let id = args.signature.map(|id| id.trim().to_owned());
        if let Some(id) = &id {
            self.known_signature(&account_id, id).await?;
        }
        self.note.mailbox(&account_id);
        let write = SignatureWrite {
            account_id: account_id.clone(),
            id,
            name,
            text: text_of,
            html,
            for_new: args.for_new,
            for_replies: args.for_replies,
        };
        let done = self.host.write_signature(&self.grant, write).await?;
        self.settled(&account_id, &done)
    }

    pub async fn delete_signature(&self, args: DeleteSignatureArgs) -> Out {
        let account_id = self.mailbox_of_new(args.mailbox.as_deref())?;
        let id = args.signature.trim().to_owned();
        self.known_signature(&account_id, &id).await?;
        self.note.mailbox(&account_id);
        let done = self.host.delete_signature(&self.grant, account_id.clone(), id).await?;
        self.settled(&account_id, &done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::SignatureView;

    #[test]
    fn a_name_and_a_text_are_kept_within_their_limits() {
        assert_eq!(clean_name("  Work\u{202E} \n sig ").unwrap(), "Work sig");
        assert!(clean_name(" \u{200B} ").is_err());
        assert!(clean_name(&"x".repeat(100)).is_ok());
        assert!(clean_name(&"x".repeat(101)).is_err());
        assert_eq!(clean_text(" Ivan\r\nAcme\u{7}\n").unwrap(), "Ivan\nAcme");
        assert!(clean_text(" \n ").is_err());
        assert!(clean_text(&"я".repeat(5000)).is_ok());
        assert!(clean_text(&"я".repeat(5001)).is_err());
        assert_eq!(given_html(Some("  ".into())), Ok(None));
        assert!(given_html(Some("x".repeat(50_001))).is_err());
    }

    #[test]
    fn a_preview_is_one_line_of_at_most_200_characters() {
        assert_eq!(preview("Ivan Petrov\n\n  Acme \n"), "Ivan Petrov · Acme");
        let long = preview(&"word ".repeat(100));
        assert_eq!(long.chars().count(), PREVIEW);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn the_list_names_the_roles_and_only_the_mailboxes_seen() {
        let one = |id: &str, new, replies| SignatureView {
            id: id.into(),
            name: "N".into(),
            text: "T".into(),
            for_new: new,
            for_replies: replies,
        };
        let mailboxes = [
            MailboxSignatures {
                account_id: "a".into(),
                address: "a@x.org".into(),
                list: vec![one("s1", true, true), one("s2", false, false)],
            },
            MailboxSignatures {
                account_id: "c".into(),
                address: "c@x.org".into(),
                list: vec![],
            },
            MailboxSignatures {
                account_id: "b".into(),
                address: "b@x.org".into(),
                list: vec![one("s1", false, true)],
            },
        ];
        assert_eq!(
            listed(&mailboxes, &["a".into(), "c".into()]),
            "Signatures (change them with write_signature and delete_signature):\na@x.org:\n  \
             s1 \"N\", for new letters, for replies: T\n  s2 \"N\": T\nc@x.org:\n  none\n"
        );
    }
}
