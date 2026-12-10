use depesha_core::{
    account::{Security, ServerConfig},
    visible,
};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    changing::UNANSWERED,
    host::{NewMailbox, NewServers, NotDone, Outcome, Password, SetNote, SignInChange},
    letters,
    mailboxes::{LABEL_MOST, NAME_MOST, bounded},
    reading::{Env, Out, text},
    settings::NOTHING_CHANGED,
};

/// The refusal of a connection without encryption, which only the person allows in the window.
pub const UNENCRYPTED: &str = "Depesha connects without encryption only when the person allows it in the window.";
const NOTHING_ADDED: &str = "Nothing was added.";
// RFC 5321: a path holds 256 characters with its angle brackets. DNS: a name holds 253.
const ADDRESS_MOST: usize = 254;
const HOST_MOST: usize = 253;
const LOGIN_MOST: usize = 254;
const SERVER_MOST: usize = 2048;
const NO_SIGN_IN_FIELD: &str = "Give at least one of password, username, imap, smtp and exchange_server.";
const NO_EXCHANGE_SERVER: &str = "Give exchange with server, like mail.example.org: Depesha does not search for the \
                                  Exchange server with a password on an agent's behalf.";

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ServerArgs {
    /// The host name of the server, like imap.example.org.
    pub host: String,
    /// Usually 993 or 143 for IMAP, 465 or 587 for SMTP.
    pub port: u16,
    /// tls: encrypted from the first byte; starttls: encrypted after the greeting.
    pub security: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ExchangeArgs {
    /// The host name or the https URL of the Exchange server, like mail.example.org.
    pub server: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct AddMailboxArgs {
    /// The email address of the mailbox to add.
    pub email: String,
    /// The password of the mailbox, or an app password. It is only typed in and never shown.
    pub password: Password,
    /// The sender name recipients see, up to 100 characters. Left out: the address.
    pub display_name: Option<String>,
    /// The name of the mailbox in Depesha, up to 60 characters. Left out: the address.
    pub label: Option<String>,
    /// The login, when it is not what Depesha finds or the address.
    pub username: Option<String>,
    /// The incoming server; give it with smtp.
    pub imap: Option<ServerArgs>,
    /// The outgoing server; give it with imap.
    pub smtp: Option<ServerArgs>,
    /// An Exchange mailbox at the server given, instead of imap and smtp.
    pub exchange: Option<ExchangeArgs>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct SignInArgs {
    /// The id, address or name of a mailbox from list_mailboxes. May be left out when you have one mailbox.
    pub mailbox: Option<String>,
    /// A new password, or an app password. It is only typed in and never shown. Left out: the saved one is tried,
    /// only while the servers and the login stay as they are.
    pub password: Option<Password>,
    /// The new login, when the server wants one other than the address.
    pub username: Option<String>,
    /// The new incoming server, with its port and encryption.
    pub imap: Option<ServerArgs>,
    /// The new outgoing server, with its port and encryption.
    pub smtp: Option<ServerArgs>,
    /// For an Exchange mailbox: the host name or the https URL of its server, like mail.example.org.
    pub exchange_server: Option<String>,
}

fn not_added(why: &str) -> String {
    format!("{why} {NOTHING_ADDED}")
}

fn not_changed(why: &str) -> String {
    format!("{why} {NOTHING_CHANGED}")
}

// As the window takes one: name@domain.tld, without spaces.
fn address(wanted: &str) -> Result<String, String> {
    let email = wanted.trim();
    let shaped = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && !domain.contains('@')
            && domain
                .char_indices()
                .any(|(at, c)| c == '.' && at > 0 && at + 1 < domain.len())
    });
    let clean = visible::line(email) == email && !email.contains(char::is_whitespace);
    if !shaped || !clean || email.chars().count() > ADDRESS_MOST {
        return Err(not_added("email must be an address, like name@example.org."));
    }
    Ok(email.to_owned())
}

fn server(args: &ServerArgs, name: &str, nothing: &str) -> Result<ServerConfig, String> {
    let host = args.host.trim();
    let unfit = |c: char| c.is_whitespace() || matches!(c, '/' | '@');
    if host.is_empty() || host.chars().count() > HOST_MOST || visible::line(host) != host || host.contains(unfit) {
        return Err(format!(
            "{name}.host must be a host name, like {name}.example.org. {nothing}"
        ));
    }
    if args.port == 0 {
        return Err(format!("{name}.port must be from 1 to 65535. {nothing}"));
    }
    let security = match args.security.trim().to_lowercase().as_str() {
        "tls" => Security::Tls,
        "starttls" => Security::StartTls,
        "plain" | "none" => return Err(UNENCRYPTED.to_owned()),
        _ => return Err(format!("{name}.security must be tls or starttls. {nothing}")),
    };
    Ok(ServerConfig::new(host, args.port, security))
}

// `None` for an empty one. A URL is `https`, its scheme in lowercase as the app reads it.
fn exchange_server(wanted: &str, name: &str, nothing: &str) -> Result<Option<String>, String> {
    let server = wanted.trim();
    if server.is_empty() {
        return Ok(None);
    }
    let bad = || format!("{name} must be a host name or a URL, like mail.example.org. {nothing}");
    if server.chars().count() > SERVER_MOST || visible::line(server) != server || server.contains(char::is_whitespace) {
        return Err(bad());
    }
    match server.split_once("://") {
        None => Ok(Some(server.to_owned())),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => Ok(Some(format!("https://{rest}"))),
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("http") => Err(UNENCRYPTED.to_owned()),
        Some(_) => Err(bad()),
    }
}

// `None` for an empty one.
fn login(wanted: &str, nothing: &str) -> Result<Option<String>, String> {
    let login = bounded(wanted, "username", LOGIN_MOST).map_err(|why| format!("{why} {nothing}"))?;
    Ok(Some(login).filter(|l| !l.is_empty()))
}

fn new_mailbox(args: AddMailboxArgs) -> Result<NewMailbox, String> {
    let email = address(&args.email)?;
    if args.password.reveal().is_empty() {
        return Err(not_added("password must not be empty."));
    }
    let servers = match (&args.imap, &args.smtp, &args.exchange) {
        (None, None, None) => NewServers::Found,
        (Some(imap), Some(smtp), None) => NewServers::Given {
            imap: server(imap, "imap", NOTHING_ADDED)?,
            smtp: server(smtp, "smtp", NOTHING_ADDED)?,
        },
        (None, None, Some(exchange)) => {
            let wanted = exchange.server.as_deref().unwrap_or_default();
            let server = exchange_server(wanted, "exchange.server", NOTHING_ADDED)?;
            NewServers::Exchange {
                server: server.ok_or_else(|| not_added(NO_EXCHANGE_SERVER))?,
            }
        }
        (_, _, Some(_)) => return Err(not_added("Give exchange or imap and smtp, not both.")),
        _ => return Err(not_added("Give both imap and smtp, or neither of them.")),
    };
    let line = |wanted: Option<&str>, name: &str, most: usize| {
        bounded(wanted.unwrap_or_default(), name, most).map_err(|why| not_added(&why))
    };
    Ok(NewMailbox {
        display_name: line(args.display_name.as_deref(), "display_name", NAME_MOST)?,
        label: line(args.label.as_deref(), "label", LABEL_MOST)?,
        username: match args.username.as_deref() {
            Some(wanted) => login(wanted, NOTHING_ADDED)?,
            None => None,
        },
        email,
        password: args.password,
        servers,
    })
}

// Everything but the mailbox, which the caller resolves.
fn sign_in_change(args: SignInArgs) -> Result<SignInChange, String> {
    if args.password.as_ref().is_some_and(|p| p.reveal().is_empty()) {
        return Err(not_changed("password must not be empty."));
    }
    if args.exchange_server.is_some() && (args.imap.is_some() || args.smtp.is_some()) {
        return Err(not_changed(
            "Give exchange_server for an Exchange mailbox, or imap and smtp for another; not both.",
        ));
    }
    let username = match args.username.as_deref() {
        Some(wanted) => {
            Some(login(wanted, NOTHING_CHANGED)?.ok_or_else(|| not_changed("username must not be empty."))?)
        }
        None => None,
    };
    let exchange = match args.exchange_server.as_deref() {
        Some(wanted) => Some(
            exchange_server(wanted, "exchange_server", NOTHING_CHANGED)?
                .ok_or_else(|| not_changed("exchange_server must not be empty."))?,
        ),
        None => None,
    };
    let change = SignInChange {
        account_id: String::new(),
        password: args.password,
        username,
        imap: args
            .imap
            .as_ref()
            .map(|imap| server(imap, "imap", NOTHING_CHANGED))
            .transpose()?,
        smtp: args
            .smtp
            .as_ref()
            .map(|smtp| server(smtp, "smtp", NOTHING_CHANGED))
            .transpose()?,
        exchange_server: exchange,
    };
    if change.fields().is_empty() {
        return Err(not_changed(NO_SIGN_IN_FIELD));
    }
    Ok(change)
}

fn added(address: &str, exchange: bool) -> String {
    let kind = if exchange { "Exchange" } else { "IMAP and SMTP" };
    format!(
        "Added {address} ({kind}). Depesha is fetching its mail; read_mailbox shows its state. It cannot be undone \
         with undo; remove_mailbox asks the person."
    )
}

fn not_given(address: &str) -> String {
    format!("Added {address}, but it could not be given to you. Ask the person to give it to you in Depesha.")
}

fn signed_in(address: &str, fields: &[String]) -> String {
    format!(
        "Changed the sign-in of {address}: {}. Depesha connects with it now. It cannot be undone with undo.",
        fields.join(", ")
    )
}

impl Env {
    pub async fn add_mailbox(&self, args: AddMailboxArgs) -> Out {
        let new = new_mailbox(args)?;
        let done = self.host.add_mailbox(&self.grant, new).await?;
        self.note.mailbox(&done.account_id);
        let address = visible::line(&done.address);
        self.note.set(SetNote::MailboxAdded {
            mailbox: address.clone(),
        });
        if !done.given {
            return text(not_given(&letters::field(&address)));
        }
        text(added(&letters::field(&address), done.exchange))
    }

    pub async fn change_mailbox_sign_in(&self, mut args: SignInArgs) -> Out {
        let wanted = args.mailbox.take();
        let mut change = sign_in_change(args)?;
        let account_id = self.mailbox_of_new(wanted.as_deref())?;
        self.note.mailbox(&account_id);
        change.account_id.clone_from(&account_id);
        let fields = change.fields();
        let email = self.email_of(&account_id);
        let answer = self
            .host
            .change_sign_in(&self.grant, change, self.cancelled.clone())
            .await;
        let (outcome, why) = match answer {
            Ok(asked) => {
                if asked {
                    self.note.outcome(Outcome::Allowed);
                }
                self.note.set(SetNote::MailboxSignIn {
                    mailbox: email.clone(),
                    fields: fields.clone(),
                });
                return text(signed_in(&letters::field(&email), &fields));
            }
            Err(NotDone::Refused(why)) => return Err(why),
            Err(NotDone::Declined) => (
                Outcome::Declined,
                format!(
                    "The user did not allow changing the sign-in of {}.",
                    letters::field(&email)
                ),
            ),
            Err(NotDone::Unanswered) => (Outcome::Unanswered, UNANSWERED.to_owned()),
        };
        self.note.outcome(outcome);
        Err(not_changed(&why))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(value: serde_json::Value) -> Result<NewMailbox, String> {
        new_mailbox(serde_json::from_value(value).unwrap())
    }

    fn sign_in(value: serde_json::Value) -> Result<SignInChange, String> {
        sign_in_change(serde_json::from_value(value).unwrap())
    }

    #[test]
    fn an_address_is_name_at_a_domain_with_a_dot() {
        assert_eq!(address(" a.b@example.org ").unwrap(), "a.b@example.org");
        for bad in [
            "",
            "a",
            "a@b",
            "@example.org",
            "a@.org",
            "a@example.",
            "a@b@example.org",
            "a b@example.org",
            "a@exa\u{200B}mple.org",
        ] {
            assert_eq!(
                address(bad),
                Err("email must be an address, like name@example.org. Nothing was added.".into()),
                "{bad}"
            );
        }
    }

    #[test]
    fn servers_need_a_host_a_port_and_encryption() {
        let given = |host: &str, port: u16, security: &str| ServerArgs {
            host: host.into(),
            port,
            security: security.into(),
        };
        assert_eq!(
            server(&given(" imap.x.org ", 993, "TLS"), "imap", NOTHING_ADDED),
            Ok(ServerConfig::new("imap.x.org", 993, Security::Tls))
        );
        assert_eq!(
            server(&given("smtp.x.org", 587, "starttls"), "smtp", NOTHING_ADDED),
            Ok(ServerConfig::new("smtp.x.org", 587, Security::StartTls))
        );
        for plain in ["plain", "None"] {
            assert_eq!(
                server(&given("imap.x.org", 143, plain), "imap", NOTHING_ADDED),
                Err(UNENCRYPTED.to_owned())
            );
        }
        assert_eq!(
            server(&given("imap.x.org", 993, "ssl"), "imap", NOTHING_ADDED),
            Err("imap.security must be tls or starttls. Nothing was added.".into())
        );
        assert_eq!(
            server(&given("smtp.x.org", 0, "tls"), "smtp", NOTHING_CHANGED),
            Err("smtp.port must be from 1 to 65535. Nothing was changed.".into())
        );
        for bad in ["", " ", "imap x.org", "https://imap.x.org", "a@imap.x.org"] {
            assert_eq!(
                server(&given(bad, 993, "tls"), "imap", NOTHING_ADDED),
                Err("imap.host must be a host name, like imap.example.org. Nothing was added.".into()),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_new_mailbox_finds_its_servers_or_takes_both_or_exchange() {
        let new = add(serde_json::json!({ "email": "a@x.org", "password": "p", "username": " " })).unwrap();
        assert_eq!(new.servers, NewServers::Found);
        assert_eq!(
            (new.username, new.label.as_str(), new.display_name.as_str()),
            (None, "", "")
        );
        let new = add(serde_json::json!({
            "email": "a@x.org", "password": "p", "label": " Work ", "display_name": "Ivan\u{202E}", "username": "ivan",
            "imap": { "host": "imap.x.org", "port": 993, "security": "tls" },
            "smtp": { "host": "smtp.x.org", "port": 587, "security": "starttls" }
        }))
        .unwrap();
        assert_eq!(
            (new.label.as_str(), new.display_name.as_str(), new.username.as_deref()),
            ("Work", "Ivan", Some("ivan"))
        );
        assert!(matches!(new.servers, NewServers::Given { .. }));
        let new =
            add(serde_json::json!({ "email": "a@x.org", "password": "p", "exchange": { "server": "mail.x.org" } }));
        assert_eq!(
            new.unwrap().servers,
            NewServers::Exchange {
                server: "mail.x.org".into()
            }
        );
        let imap = serde_json::json!({ "host": "imap.x.org", "port": 993, "security": "tls" });
        for (value, refusal) in [
            (
                serde_json::json!({ "email": "a@x.org", "password": "" }),
                "password must not be empty. Nothing was added.",
            ),
            (
                serde_json::json!({ "email": "a@x.org", "password": "p", "imap": imap }),
                "Give both imap and smtp, or neither of them. Nothing was added.",
            ),
            (
                serde_json::json!({ "email": "a@x.org", "password": "p", "smtp": imap }),
                "Give both imap and smtp, or neither of them. Nothing was added.",
            ),
            (
                serde_json::json!({ "email": "a@x.org", "password": "p", "imap": imap, "exchange": {} }),
                "Give exchange or imap and smtp, not both. Nothing was added.",
            ),
            (
                serde_json::json!({ "email": "a@x.org", "password": "p", "exchange": { "server": "http://mail.x.org" } }),
                UNENCRYPTED,
            ),
            (
                serde_json::json!({ "email": "a@x.org", "password": "p", "label": "x".repeat(61) }),
                "label must be at most 60 characters. Nothing was added.",
            ),
        ] {
            assert_eq!(add(value.clone()), Err(refusal.to_owned()), "{value}");
        }
    }

    #[test]
    fn an_exchange_mailbox_needs_its_server() {
        let refusal = "Give exchange with server, like mail.example.org: Depesha does not search for the Exchange \
                       server with a password on an agent's behalf. Nothing was added.";
        for exchange in [
            serde_json::json!({}),
            serde_json::json!({ "server": null }),
            serde_json::json!({ "server": " " }),
        ] {
            let new = add(serde_json::json!({ "email": "a@x.org", "password": "p", "exchange": exchange }));
            assert_eq!(new, Err(refusal.to_owned()), "{exchange}");
        }
    }

    #[test]
    fn an_exchange_server_is_a_host_or_an_encrypted_url() {
        for (wanted, kept) in [
            (" mail.x.org ", "mail.x.org"),
            (
                "https://mail.x.org/EWS/Exchange.asmx",
                "https://mail.x.org/EWS/Exchange.asmx",
            ),
            ("HTTPS://mail.x.org", "https://mail.x.org"),
        ] {
            assert_eq!(
                exchange_server(wanted, "exchange_server", NOTHING_CHANGED),
                Ok(Some(kept.to_owned())),
                "{wanted}"
            );
        }
        for plain in [
            "http://mail.x.org",
            "http://localhost:8080/EWS/Exchange.asmx",
            "HTTP://127.0.0.1",
        ] {
            assert_eq!(
                exchange_server(plain, "exchange.server", NOTHING_ADDED),
                Err(UNENCRYPTED.to_owned()),
                "{plain}"
            );
        }
        assert_eq!(
            exchange_server("ftp://mail.x.org", "exchange_server", NOTHING_CHANGED),
            Err("exchange_server must be a host name or a URL, like mail.example.org. Nothing was changed.".to_owned())
        );
    }

    #[test]
    fn a_password_that_is_not_text_is_refused_without_its_value() {
        let error =
            serde_json::from_value::<AddMailboxArgs>(serde_json::json!({ "email": "a@x.org", "password": 739_182 }))
                .err()
                .unwrap()
                .to_string();
        assert!(!error.contains("739182"), "{error}");
        assert!(error.contains("password must be text"), "{error}");
        assert_eq!(format!("{:?}", Password::new("hunter2")), "Password(hidden)");
    }

    #[test]
    fn a_sign_in_change_needs_a_field_and_names_the_ones_given() {
        assert_eq!(sign_in(serde_json::json!({})), Err(not_changed(NO_SIGN_IN_FIELD)));
        assert_eq!(
            sign_in(serde_json::json!({ "mailbox": "a" })),
            Err(not_changed(NO_SIGN_IN_FIELD))
        );
        let change = sign_in(serde_json::json!({
            "password": "p", "smtp": { "host": "smtp.x.org", "port": 465, "security": "tls" }, "username": " ivan "
        }))
        .unwrap();
        assert_eq!(change.fields(), ["password", "username", "smtp"]);
        assert_eq!(change.username.as_deref(), Some("ivan"));
        for (value, refusal) in [
            (
                serde_json::json!({ "password": "" }),
                "password must not be empty. Nothing was changed.",
            ),
            (
                serde_json::json!({ "username": " " }),
                "username must not be empty. Nothing was changed.",
            ),
            (
                serde_json::json!({ "exchange_server": "" }),
                "exchange_server must not be empty. Nothing was changed.",
            ),
            (
                serde_json::json!({
                    "exchange_server": "mail.x.org", "imap": { "host": "i.x.org", "port": 993, "security": "tls" }
                }),
                "Give exchange_server for an Exchange mailbox, or imap and smtp for another; not both. Nothing was \
                 changed.",
            ),
            (
                serde_json::json!({ "imap": { "host": "i.x.org", "port": 143, "security": "plain" } }),
                UNENCRYPTED,
            ),
        ] {
            assert_eq!(sign_in(value.clone()), Err(refusal.to_owned()), "{value}");
        }
    }

    #[test]
    fn the_answers_say_there_is_no_undo() {
        assert_eq!(
            added("a@x.org", false),
            "Added a@x.org (IMAP and SMTP). Depesha is fetching its mail; read_mailbox shows its state. It cannot be \
             undone with undo; remove_mailbox asks the person."
        );
        assert!(added("a@x.org", true).starts_with("Added a@x.org (Exchange). "));
        assert_eq!(
            not_given("a@x.org"),
            "Added a@x.org, but it could not be given to you. Ask the person to give it to you in Depesha."
        );
        assert_eq!(
            signed_in("a@x.org", &["password".into(), "imap".into()]),
            "Changed the sign-in of a@x.org: password, imap. Depesha connects with it now. It cannot be undone with \
             undo."
        );
    }
}
