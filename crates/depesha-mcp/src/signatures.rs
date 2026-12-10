use depesha_core::visible;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    changing::take_back,
    drafting::invisible,
    host::{MailboxSignatures, SetNote, SignatureChange, SignatureDone, SignatureWrite},
    letters,
    reading::{Env, Out, text},
    settings::NOTHING_CHANGED,
};

const NAME_MOST: usize = 100;
const TEXT_MOST: usize = 5_000;
const HTML_MOST: usize = 50_000;
const PREVIEW: usize = 200;
const PICTURES_DROPPED: &str = "Pictures that are not inline PNG, GIF, JPEG or WebP were removed.";
const PLAIN_NOW: &str = "Its formatting is now plain text.";

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct WriteSignatureArgs {
    /// The id, address or name of a mailbox from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
    /// The id of a signature to change, as read_settings gives it. Left out, a new signature is added.
    pub signature: Option<String>,
    /// The name the user sees in the list of signatures, up to 100 characters. Needed for a new signature; left out, a changed one keeps its name.
    pub name: Option<String>,
    /// The signature as plain text, up to 5000 characters: letters in plain text and Markdown get it. Needed for a new signature; left out, a changed one keeps its text and its HTML. read_settings shows only the start of a text: do not give that back as text.
    pub text: Option<String>,
    /// The signature as HTML for HTML letters, up to 50000 characters: formatting, paragraphs, lists, links and inline PNG, GIF, JPEG or WebP pictures; the rest is removed. Only with text. Left out when text is given, it is made from text and the formatting becomes plain text.
    pub html: Option<String>,
    /// true: new letters of the mailbox get this signature. false: they no longer get it. Left out: no change, but a new signature becomes the one of new letters when the mailbox has none.
    pub for_new: Option<bool>,
    /// true: replies and forwards get this signature. false: they no longer get it. Left out: no change. Replies with no signature of their own get the one of new letters.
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

/// The refusal of a signature id the mailbox does not have, as the agent reads it.
pub fn no_signature(id: &str, mailbox: &str) -> String {
    format!(
        "No signature {} in {}. read_settings lists them.",
        letters::field(id),
        letters::field(mailbox)
    )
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
        .filter(|c| (!c.is_control() || matches!(c, '\n' | '\t')) && !invisible(*c))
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

// Which signatures new letters and replies get after the call, so a role that moved with it is told.
fn roles(done: &SignatureDone) -> String {
    let got = |name: &Option<String>| {
        name.as_deref()
            .map_or_else(|| "no signature".to_owned(), |n| format!("\"{}\"", letters::field(n)))
    };
    format!(
        "Now new letters get {} and replies get {}.",
        got(&done.new_letters),
        got(&done.replies)
    )
}

// `plain`: the HTML of a changed signature was made from its text.
fn answer(done: &SignatureDone, email: &str, plain: bool) -> String {
    let name = letters::field(&done.name);
    let mut out = match done.change {
        None => "Nothing changed: the signature already is so.".to_owned(),
        Some(SignatureChange::Added) => format!(
            "Added the signature \"{name}\" to {email}. Its id is {}.",
            letters::field(&done.id)
        ),
        Some(SignatureChange::Changed) => format!("Changed the signature \"{name}\" of {email}."),
        Some(SignatureChange::Deleted) => format!("Deleted the signature \"{name}\" of {email}."),
    };
    if plain && done.change == Some(SignatureChange::Changed) {
        out.push(' ');
        out.push_str(PLAIN_NOW);
    }
    if done.pictures_dropped {
        out.push(' ');
        out.push_str(PICTURES_DROPPED);
    }
    if let Some(action) = done.action {
        out.push_str(&take_back(action));
    }
    out.push(' ');
    out.push_str(&roles(done));
    out
}

impl Env {
    fn settled(&self, account_id: &str, done: &SignatureDone, plain: bool) -> Out {
        let email = self.email_of(account_id);
        if let Some(change) = done.change {
            self.note.action(done.action);
            self.note.set(SetNote::Signature {
                mailbox: email.clone(),
                name: visible::line(&done.name),
                change,
            });
        }
        text(answer(done, &letters::field(&email), plain))
    }

    pub async fn write_signature(&self, args: WriteSignatureArgs) -> Out {
        let id = args.signature.map(|id| id.trim().to_owned());
        let name = args.name.as_deref().map(clean_name).transpose()?;
        let text_of = args.text.as_deref().map(clean_text).transpose()?;
        let html = given_html(args.html)?;
        if id.is_none() && (name.is_none() || text_of.is_none()) {
            return Err(refused("name and text are needed for a new signature."));
        }
        if html.is_some() && text_of.is_none() {
            return Err(refused(
                "Give text with html: the plain version goes into plain-text letters.",
            ));
        }
        if name.is_none() && text_of.is_none() && args.for_new.is_none() && args.for_replies.is_none() {
            return Err(refused("Give what to change."));
        }
        let plain = id.is_some() && text_of.is_some() && html.is_none();
        let account_id = self.mailbox_of_new(args.mailbox.as_deref())?;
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
        self.settled(&account_id, &done, plain)
    }

    pub async fn delete_signature(&self, args: DeleteSignatureArgs) -> Out {
        let account_id = self.mailbox_of_new(args.mailbox.as_deref())?;
        let id = args.signature.trim().to_owned();
        self.note.mailbox(&account_id);
        let done = self.host.delete_signature(&self.grant, account_id.clone(), id).await?;
        self.settled(&account_id, &done, false)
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
        assert_eq!(clean_name("Wo\u{200B}rk\u{2066}").unwrap(), "Work");
        assert_eq!(
            clean_text("Ivan\u{202E}\u{200B} Pe\u{FEFF}trov\u{2067}\nAcme\u{2028}").unwrap(),
            "Ivan Petrov\nAcme"
        );
        assert!(clean_text("\u{200B}\u{202E}\n\u{2060}").is_err());
        assert!(clean_text(" \n ").is_err());
        assert!(clean_text(&"я".repeat(5000)).is_ok());
        assert!(clean_text(&"я".repeat(5001)).is_err());
        assert_eq!(given_html(Some("  ".into())), Ok(None));
        assert!(given_html(Some("x".repeat(50_001))).is_err());
    }

    #[test]
    fn the_answer_tells_the_pictures_removed_the_undo_and_then_the_roles() {
        let added = SignatureDone {
            action: Some(5),
            change: Some(SignatureChange::Added),
            id: "s3".into(),
            name: "Team".into(),
            pictures_dropped: true,
            new_letters: Some("Team".into()),
            replies: Some("Short".into()),
        };
        assert_eq!(
            answer(&added, "a@x.org", false),
            "Added the signature \"Team\" to a@x.org. Its id is s3. Pictures that are not inline PNG, GIF, JPEG or \
             WebP were removed. To take it back, call undo with action 5. Now new letters get \"Team\" and replies \
             get \"Short\"."
        );
        let deleted = SignatureDone {
            action: Some(6),
            change: Some(SignatureChange::Deleted),
            id: "s1".into(),
            name: "Work".into(),
            ..SignatureDone::default()
        };
        assert_eq!(
            answer(&deleted, "a@x.org", true),
            "Deleted the signature \"Work\" of a@x.org. To take it back, call undo with action 6. Now new letters \
             get no signature and replies get no signature."
        );
        let same = SignatureDone {
            id: "s1".into(),
            name: "Work".into(),
            new_letters: Some("Work".into()),
            replies: Some("Work".into()),
            ..SignatureDone::default()
        };
        assert_eq!(
            answer(&same, "a@x.org", true),
            "Nothing changed: the signature already is so. Now new letters get \"Work\" and replies get \"Work\"."
        );
        let changed = SignatureDone {
            action: Some(7),
            change: Some(SignatureChange::Changed),
            ..same
        };
        assert_eq!(
            answer(&changed, "a@x.org", true),
            "Changed the signature \"Work\" of a@x.org. Its formatting is now plain text. To take it back, call undo \
             with action 7. Now new letters get \"Work\" and replies get \"Work\"."
        );
    }

    #[test]
    fn an_unknown_signature_is_named_with_its_mailbox() {
        assert_eq!(
            no_signature("s9\u{202E}", "a@x.org"),
            "No signature s9 in a@x.org. read_settings lists them."
        );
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
