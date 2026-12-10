use depesha_core::{
    account::{Security, ServerConfig},
    visible,
};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    changing::{UNANSWERED, take_back},
    host::{
        MailboxChange, MailboxDone, MailboxLink, MailboxOwn, MailboxState, MailboxView, NotDone, Outcome, SetNote,
        WaitingChange,
    },
    letters,
    reading::{Env, Out, text},
    settings::{NOTHING_CHANGED, either},
};

pub(crate) const LABEL_MOST: usize = 60;
pub(crate) const NAME_MOST: usize = 100;
// As `large_mb` of the settings allows: 10 TiB.
const LIMIT_MOST: u64 = 10_485_760;
const FORMATS: [&str; 3] = ["plain", "html", "markdown"];
const VIEWS: [&str; 3] = ["html", "markdown", "text"];
// The word for "" in a format or a view: the settings decide.
const APP: &str = "app";
const NO_FIELD: &str = "Give at least one of label, color, display_name, save_sent_copy, compose_format, \
letter_view, waiting, trust_by_address, quota_warn and quota_limit_mb.";
const NO_WAITING_PART: &str = "waiting needs park, folder or stop_to_archive.";
const NO_WAITING_FOLDER: &str = "waiting.folder must be a folder of this mailbox without a role, by its name from \
list_mailboxes, or empty for the default one.";
const NOTHING_REMOVED: &str = "Nothing was removed.";

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ReadMailboxArgs {
    /// The id, address or name of a mailbox from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct RemoveMailboxArgs {
    /// The id, address or name of a mailbox from list_mailboxes.
    pub mailbox: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct WaitingArgs {
    /// true: an answer to a letter of the inbox takes it, with its conversation, to a folder until a reply comes.
    pub park: Option<bool>,
    /// The folder those letters wait in: a folder of this mailbox without a role, by its name from list_mailboxes. Empty: the default one, made at the first answer.
    pub folder: Option<String>,
    /// true: stopping the wait takes the letters to the archive. false: back to the inbox.
    pub stop_to_archive: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ChangeMailboxArgs {
    /// The id, address or name of a mailbox from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
    /// The name of the mailbox in Depesha, up to 60 characters. Empty shows the address.
    pub label: Option<String>,
    /// The colour that marks the mailbox, as #rrggbb, or none for one from the palette.
    pub color: Option<String>,
    /// The sender name recipients see, up to 100 characters. Empty uses the address.
    pub display_name: Option<String>,
    /// true: a copy of each sent letter goes into Sent. Some servers, like Gmail, do it themselves.
    pub save_sent_copy: Option<bool>,
    /// How new letters of the mailbox are written: plain, html, markdown, or app to follow the settings.
    pub compose_format: Option<String>,
    /// Which form of the mailbox's letters the reader shows: html, markdown, text, or app to follow the settings.
    pub letter_view: Option<String>,
    /// What an answer does with a letter of the inbox. Give only the parts to change.
    pub waiting: Option<WaitingArgs>,
    /// true: trust a sender by address where nothing could be checked. Such a letter can be forged.
    pub trust_by_address: Option<bool>,
    /// true: warn when the mailbox fills up, at the levels of the settings.
    pub quota_warn: Option<bool>,
    /// Megabytes the warnings count from: 0 for the server's quota, or up to 10485760.
    pub quota_limit_mb: Option<u64>,
}

fn refused(why: &str) -> String {
    format!("{why} {NOTHING_CHANGED}")
}

// One line without invisible characters, of up to `most` characters; the error is the bare reason.
pub(crate) fn bounded(wanted: &str, name: &str, most: usize) -> Result<String, String> {
    let line = visible::line(wanted);
    if line.chars().count() > most {
        return Err(format!("{name} must be at most {most} characters."));
    }
    Ok(line)
}

fn one_line(wanted: &str, name: &str, most: usize) -> Result<String, String> {
    bounded(wanted, name, most).map_err(|why| refused(&why))
}

// `#rrggbb` in lowercase, or "" for `none`.
fn color(wanted: &str) -> Result<String, String> {
    let wanted = wanted.trim();
    if wanted.eq_ignore_ascii_case("none") {
        return Ok(String::new());
    }
    wanted
        .strip_prefix('#')
        .filter(|hex| hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|hex| format!("#{}", hex.to_ascii_lowercase()))
        .ok_or_else(|| refused("color must be #rrggbb, like #3f7cc4, or none."))
}

// A format or a view as the mailbox keeps it, `app` being "".
fn word(wanted: &str, name: &str, allowed: &[&str]) -> Result<String, String> {
    let wanted = wanted.trim().to_lowercase();
    if wanted == APP {
        return Ok(String::new());
    }
    if allowed.contains(&wanted.as_str()) {
        return Ok(wanted);
    }
    let words = [allowed, &[APP]].concat();
    Err(refused(&format!("{name} must be {}.", either(&words))))
}

fn limit(wanted: u64) -> Result<u64, String> {
    if wanted > LIMIT_MOST {
        return Err(refused(&format!(
            "quota_limit_mb must be 0 for the server's quota, or a whole number up to {LIMIT_MOST}."
        )));
    }
    Ok(wanted)
}

// Everything but the waiting folder, which needs the mailbox.
fn checked(args: &ChangeMailboxArgs) -> Result<MailboxChange, String> {
    if let Some(waiting) = &args.waiting
        && waiting.park.is_none()
        && waiting.folder.is_none()
        && waiting.stop_to_archive.is_none()
    {
        return Err(refused(NO_WAITING_PART));
    }
    let change = MailboxChange {
        account_id: String::new(),
        label: args
            .label
            .as_deref()
            .map(|l| one_line(l, "label", LABEL_MOST))
            .transpose()?,
        color: args.color.as_deref().map(color).transpose()?,
        display_name: args
            .display_name
            .as_deref()
            .map(|n| one_line(n, "display_name", NAME_MOST))
            .transpose()?,
        save_sent_copy: args.save_sent_copy,
        compose_format: args
            .compose_format
            .as_deref()
            .map(|f| word(f, "compose_format", &FORMATS))
            .transpose()?,
        letter_view: args
            .letter_view
            .as_deref()
            .map(|v| word(v, "letter_view", &VIEWS))
            .transpose()?,
        waiting: args.waiting.as_ref().map(|w| WaitingChange {
            park: w.park,
            folder: None,
            stop_to_archive: w.stop_to_archive,
        }),
        trust_by_address: args.trust_by_address,
        quota_warn: args.quota_warn,
        quota_limit_mb: args.quota_limit_mb.map(limit).transpose()?,
    };
    if change == MailboxChange::default() {
        return Err(refused(NO_FIELD));
    }
    Ok(change)
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", letters::field(value))
}

fn or_app(value: &str) -> String {
    if value.is_empty() {
        APP.to_owned()
    } else {
        letters::field(value)
    }
}

fn own_lines(own: &MailboxOwn) -> String {
    let color = if own.color.is_empty() {
        "none".to_owned()
    } else {
        letters::field(&own.color)
    };
    let flag = "true or false";
    let lines = [
        (
            "label",
            quoted(&own.label),
            "the name of the mailbox in Depesha".to_owned(),
            format!("one line of up to {LABEL_MOST} characters, empty to show the address"),
        ),
        (
            "color",
            color,
            "marks the mailbox in the lists".to_owned(),
            "#rrggbb, or none for one from the palette".to_owned(),
        ),
        (
            "display_name",
            quoted(&own.display_name),
            "the sender name recipients see".to_owned(),
            format!("one line of up to {NAME_MOST} characters, empty for the address"),
        ),
        (
            "save_sent_copy",
            own.save_sent_copy.to_string(),
            "a copy of each sent letter goes into Sent".to_owned(),
            flag.to_owned(),
        ),
        (
            "compose_format",
            or_app(&own.compose_format),
            "how new letters are written; app follows the settings".to_owned(),
            either(&[&FORMATS[..], &[APP]].concat()),
        ),
        (
            "letter_view",
            or_app(&own.letter_view),
            "which form of a letter the reader shows; app follows the settings".to_owned(),
            either(&[&VIEWS[..], &[APP]].concat()),
        ),
        (
            "waiting.park",
            own.waiting.park.to_string(),
            "an answer to a letter of the inbox takes it to a folder until a reply comes".to_owned(),
            flag.to_owned(),
        ),
        (
            "waiting.folder",
            quoted(&own.waiting.folder),
            "the folder those letters wait in".to_owned(),
            "a folder of this mailbox without a role, by its name from list_mailboxes, or empty for the default \
             one, made at the first answer"
                .to_owned(),
        ),
        (
            "waiting.stop_to_archive",
            own.waiting.stop_to_archive.to_string(),
            "stopping the wait takes the letters to the archive, not back to the inbox".to_owned(),
            flag.to_owned(),
        ),
        (
            "trust_by_address",
            own.trust_by_address.to_string(),
            "trust a sender by address where nothing could be checked".to_owned(),
            flag.to_owned(),
        ),
        (
            "quota_warn",
            own.quota_warn.to_string(),
            "warn when the mailbox fills up, at the levels of the settings".to_owned(),
            flag.to_owned(),
        ),
        (
            "quota_limit_mb",
            own.quota_limit_mb.to_string(),
            "megabytes the warnings count from; 0 takes the server's quota".to_owned(),
            format!("a whole number from 0 to {LIMIT_MOST}"),
        ),
    ];
    let mut out = String::from("Fields you may change with change_mailbox:\n");
    for (name, value, what, allowed) in lines {
        out.push_str(&format!("{name}: {value} — {what}; allowed: {allowed}\n"));
    }
    out
}

fn security(security: Security) -> &'static str {
    match security {
        Security::Tls => "tls",
        Security::StartTls => "starttls",
        Security::Plain => "plain",
    }
}

fn server(name: &str, config: &ServerConfig) -> String {
    format!(
        "{name}: {}:{} {}\n",
        letters::field(&config.host),
        config.port,
        security(config.security)
    )
}

fn link_lines(view: &MailboxView) -> String {
    let saved = match view.secret_saved {
        Some(true) => "saved",
        Some(false) => "not saved",
        None => "unknown, the keyring could not be read",
    };
    let changed_by = match view.link {
        MailboxLink::Browser { .. } => "changed only in Depesha",
        MailboxLink::Password { .. } | MailboxLink::Exchange { .. } => "change_mailbox_sign_in changes it",
    };
    let mut out = format!("Connection ({changed_by}):\n");
    let (kind, servers, secret) = match &view.link {
        MailboxLink::Password { imap, smtp } => (
            "IMAP and SMTP with a password".to_owned(),
            server("IMAP", imap) + &server("SMTP", smtp),
            "password",
        ),
        MailboxLink::Browser { provider, imap, smtp } => (
            format!("sign-in through the browser with {}", provider.title()),
            server("IMAP", imap) + &server("SMTP", smtp),
            "sign-in",
        ),
        MailboxLink::Exchange { url } => (
            "Exchange with a password".to_owned(),
            format!("Exchange: {}\n", letters::field(url)),
            "password",
        ),
    };
    out.push_str(&format!(
        "kind: {kind}\naddress: {}\nlogin: {}\n",
        letters::field(&view.address),
        letters::field(&view.login)
    ));
    out.push_str(&servers);
    out.push_str(&format!("{secret}: {saved}\n"));
    out
}

fn state_line(view: &MailboxView) -> String {
    let state = match view.state {
        MailboxState::Connecting => "connecting",
        MailboxState::Online => "online",
        MailboxState::Error => "error",
        MailboxState::Paused => "paused, the user has to fix it in Depesha",
    };
    match view.error.as_deref().map(letters::field).filter(|e| !e.is_empty()) {
        Some(error) => format!("State: {state}: {error}"),
        None => format!("State: {state}"),
    }
}

// What came from the user or a server goes through `letters::field`.
fn shown(view: &MailboxView) -> String {
    format!(
        "Mailbox {}.\n\n{}\n{}\n{}",
        letters::field(&view.address),
        own_lines(&view.own),
        link_lines(view),
        state_line(view)
    )
}

fn removed(address: &str) -> String {
    format!(
        "Removed {address} from Depesha. The mail on its server stays. It cannot be undone with undo; add_mailbox can \
         add it again."
    )
}

fn changed(email: &str, done: &MailboxDone) -> String {
    let mut out = format!("Changed {email}: {}.", done.fields.join(", "));
    if let Some(action) = done.action {
        out.push_str(&take_back(action));
    }
    out
}

impl Env {
    // A folder letters may wait in, as the cache names it: one that list_mailboxes shows, without a role.
    async fn waiting_folder(&self, account_id: &str, wanted: &str) -> Result<String, String> {
        let wanted = wanted.trim();
        if wanted.is_empty() {
            return Ok(String::new());
        }
        let reader = self.reader()?;
        let folders = self.folders_of(&reader, vec![account_id.to_owned()]).await?;
        let open: Vec<_> = folders
            .iter()
            .map(|f| &f.folder)
            .filter(|f| f.selectable && !f.hidden && f.role.is_none())
            .collect();
        if let Some(f) = open.iter().find(|f| f.name == wanted) {
            return Ok(f.name.clone());
        }
        let titled: Vec<_> = open
            .iter()
            .filter(|f| f.display_name.to_lowercase() == wanted.to_lowercase())
            .collect();
        match titled.as_slice() {
            [one] => Ok(one.name.clone()),
            _ => Err(refused(NO_WAITING_FOLDER)),
        }
    }

    pub async fn read_mailbox(&self, args: ReadMailboxArgs) -> Out {
        let account_id = self.mailbox_of_new(args.mailbox.as_deref())?;
        self.note.mailbox(&account_id);
        let view = self.host.read_mailbox(&self.grant, account_id).await?;
        text(shown(&view))
    }

    pub async fn change_mailbox(&self, args: ChangeMailboxArgs) -> Out {
        let mut change = checked(&args)?;
        let account_id = self.mailbox_of_new(args.mailbox.as_deref())?;
        self.note.mailbox(&account_id);
        let folder = args.waiting.and_then(|w| w.folder);
        if let (Some(waiting), Some(folder)) = (change.waiting.as_mut(), folder) {
            waiting.folder = Some(self.waiting_folder(&account_id, &folder).await?);
        }
        change.account_id.clone_from(&account_id);
        let done = self.host.change_mailbox(&self.grant, change).await?;
        if done.fields.is_empty() {
            return text("Nothing changed: the mailbox already is so.".to_owned());
        }
        let email = self.email_of(&account_id);
        self.note.action(done.action);
        self.note.set(SetNote::Mailbox {
            mailbox: email.clone(),
            fields: done.fields.clone(),
        });
        text(changed(&letters::field(&email), &done))
    }

    pub async fn remove_mailbox(&self, args: RemoveMailboxArgs) -> Out {
        let account_id = self.resolve(&args.mailbox)?;
        self.note.mailbox(&account_id);
        let email = letters::field(&self.email_of(&account_id));
        let answer = self
            .host
            .remove_mailbox(&self.grant, account_id, self.cancelled.clone())
            .await;
        let (outcome, why) = match answer {
            Ok(address) => {
                let address = visible::line(&address);
                self.note.outcome(Outcome::Allowed);
                self.note.set(SetNote::MailboxRemoved {
                    mailbox: address.clone(),
                });
                return text(removed(&letters::field(&address)));
            }
            Err(NotDone::Refused(why)) => return Err(why),
            Err(NotDone::Declined) => (Outcome::Declined, format!("The user did not allow removing {email}.")),
            Err(NotDone::Unanswered) => (Outcome::Unanswered, UNANSWERED.to_owned()),
        };
        self.note.outcome(outcome);
        Err(format!("{why} {NOTHING_REMOVED}"))
    }
}

#[cfg(test)]
mod tests {
    use depesha_core::account::{OAuthProvider, Waiting};

    use super::*;

    fn args(value: serde_json::Value) -> ChangeMailboxArgs {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_label_and_a_name_are_one_line_within_their_limits() {
        assert_eq!(one_line("  Work\u{202E} \n box ", "label", 60).unwrap(), "Work box");
        assert_eq!(one_line(" \u{200B} ", "label", 60).unwrap(), "");
        assert!(one_line(&"я".repeat(60), "label", 60).is_ok());
        assert_eq!(
            one_line(&"я".repeat(61), "label", 60),
            Err("label must be at most 60 characters. Nothing was changed.".into())
        );
    }

    #[test]
    fn a_colour_is_six_hex_digits_or_none() {
        assert_eq!(color(" #3F7CC4 ").unwrap(), "#3f7cc4");
        assert_eq!(color("None").unwrap(), "");
        for bad in ["3f7cc4", "#3f7cc", "#3f7cc44", "#gggggg", "red", "", "#ффф"] {
            assert_eq!(
                color(bad),
                Err("color must be #rrggbb, like #3f7cc4, or none. Nothing was changed.".into()),
                "{bad}"
            );
        }
    }

    #[test]
    fn app_means_empty_and_other_words_are_refused() {
        assert_eq!(word(" App ", "compose_format", &FORMATS).unwrap(), "");
        assert_eq!(word("HTML", "letter_view", &VIEWS).unwrap(), "html");
        assert_eq!(
            word("plain", "letter_view", &VIEWS),
            Err("letter_view must be html, markdown, text or app. Nothing was changed.".into())
        );
        assert_eq!(limit(0), Ok(0));
        assert_eq!(limit(LIMIT_MOST), Ok(LIMIT_MOST));
        assert!(limit(LIMIT_MOST + 1).is_err());
    }

    #[test]
    fn a_change_needs_a_field_and_a_wait_needs_a_part() {
        assert_eq!(checked(&args(serde_json::json!({}))), Err(refused(NO_FIELD)));
        assert_eq!(
            checked(&args(serde_json::json!({ "mailbox": "a" }))),
            Err(refused(NO_FIELD))
        );
        assert_eq!(
            checked(&args(serde_json::json!({ "label": "x", "waiting": {} }))),
            Err(refused(NO_WAITING_PART))
        );
        let change = checked(&args(serde_json::json!({ "waiting": { "folder": "Work" } }))).unwrap();
        assert_eq!(change.waiting, Some(WaitingChange::default()));
    }

    fn view() -> MailboxView {
        MailboxView {
            address: "a@example.org".into(),
            own: MailboxOwn {
                label: "Work".into(),
                display_name: "Ivan Petrov".into(),
                save_sent_copy: true,
                letter_view: "html".into(),
                waiting: Waiting {
                    park: true,
                    folder: "Wait".into(),
                    stop_to_archive: false,
                },
                quota_warn: true,
                ..MailboxOwn::default()
            },
            link: MailboxLink::Password {
                imap: ServerConfig::new("imap.example.org", 993, Security::Tls),
                smtp: ServerConfig::new("smtp.example.org", 587, Security::StartTls),
            },
            login: "a".into(),
            secret_saved: Some(true),
            state: MailboxState::Online,
            error: None,
        }
    }

    #[test]
    fn the_mailbox_is_told_with_its_fields_its_connection_and_its_state() {
        assert_eq!(
            shown(&view()),
            "Mailbox a@example.org.\n\n\
             Fields you may change with change_mailbox:\n\
             label: \"Work\" — the name of the mailbox in Depesha; allowed: one line of up to 60 characters, empty \
             to show the address\n\
             color: none — marks the mailbox in the lists; allowed: #rrggbb, or none for one from the palette\n\
             display_name: \"Ivan Petrov\" — the sender name recipients see; allowed: one line of up to 100 \
             characters, empty for the address\n\
             save_sent_copy: true — a copy of each sent letter goes into Sent; allowed: true or false\n\
             compose_format: app — how new letters are written; app follows the settings; allowed: plain, html, \
             markdown or app\n\
             letter_view: html — which form of a letter the reader shows; app follows the settings; allowed: html, \
             markdown, text or app\n\
             waiting.park: true — an answer to a letter of the inbox takes it to a folder until a reply comes; \
             allowed: true or false\n\
             waiting.folder: \"Wait\" — the folder those letters wait in; allowed: a folder of this mailbox without \
             a role, by its name from list_mailboxes, or empty for the default one, made at the first answer\n\
             waiting.stop_to_archive: false — stopping the wait takes the letters to the archive, not back to the \
             inbox; allowed: true or false\n\
             trust_by_address: false — trust a sender by address where nothing could be checked; allowed: true or \
             false\n\
             quota_warn: true — warn when the mailbox fills up, at the levels of the settings; allowed: true or \
             false\n\
             quota_limit_mb: 0 — megabytes the warnings count from; 0 takes the server's quota; allowed: a whole \
             number from 0 to 10485760\n\n\
             Connection (change_mailbox_sign_in changes it):\n\
             kind: IMAP and SMTP with a password\naddress: a@example.org\nlogin: a\n\
             IMAP: imap.example.org:993 tls\nSMTP: smtp.example.org:587 starttls\npassword: saved\n\n\
             State: online"
        );
    }

    #[test]
    fn a_browser_sign_in_and_exchange_are_named_and_a_state_carries_its_error() {
        let mut browser = view();
        browser.link = MailboxLink::Browser {
            provider: OAuthProvider::Google,
            imap: ServerConfig::new("imap.gmail.com", 993, Security::Tls),
            smtp: ServerConfig::new("smtp.gmail.com", 465, Security::Tls),
        };
        browser.secret_saved = Some(false);
        browser.state = MailboxState::Paused;
        browser.error = Some("The sign-in\u{202E} has expired".into());
        let text = shown(&browser);
        assert!(
            text.contains("\nConnection (changed only in Depesha):\nkind: sign-in through the browser with Google\n"),
            "{text}"
        );
        assert!(text.contains("\nsign-in: not saved\n"), "{text}");
        assert!(
            text.ends_with("State: paused, the user has to fix it in Depesha: The sign-in has expired"),
            "{text}"
        );

        let mut exchange = view();
        exchange.link = MailboxLink::Exchange {
            url: "https://mail.example.org/EWS/Exchange.asmx".into(),
        };
        exchange.secret_saved = None;
        exchange.state = MailboxState::Error;
        exchange.error = Some(String::new());
        let text = shown(&exchange);
        assert!(
            text.contains(
                "Connection (change_mailbox_sign_in changes it):\nkind: Exchange with a password\naddress: \
                 a@example.org\nlogin: a\n\
                 Exchange: https://mail.example.org/EWS/Exchange.asmx\npassword: unknown, the keyring could not be \
                 read\n"
            ),
            "{text}"
        );
        assert!(text.ends_with("State: error"), "{text}");
    }

    #[test]
    fn a_removed_mailbox_is_named_with_what_stays_and_how_to_add_it_again() {
        assert_eq!(
            removed("a@example.org"),
            "Removed a@example.org from Depesha. The mail on its server stays. It cannot be undone with undo; \
             add_mailbox can add it again."
        );
    }

    #[test]
    fn the_answer_names_what_changed_and_the_undo() {
        let done = MailboxDone {
            action: Some(8),
            fields: vec!["label".into(), "color".into()],
        };
        assert_eq!(
            changed("a@example.org", &done),
            "Changed a@example.org: label, color. To take it back, call undo with action 8."
        );
    }
}
