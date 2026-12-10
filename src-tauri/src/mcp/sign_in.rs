// An agent with the right to mailboxes adds a mailbox that signs in with a password, or changes how one of its
// mailboxes signs in: the work of `Host::add_mailbox` and `Host::change_sign_in`. A server locks a mailbox after a
// few refused logins, so the tries are counted here, per address and across clients.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex};

use chrono::TimeZone;
use depesha_core::account::{self, Account, AuthMethod, Credentials, EwsConfig, OAuthProvider, Security, ServerConfig};
use depesha_core::autodetect::{self, Detection, Note};
use depesha_core::ews::{self, EwsDetection};
use depesha_core::{Error, ErrorKind, mail, visible};
use depesha_mcp::{Grant, MailboxAdded, NewMailbox, NewServers, Right, SetNote, SignInChange, UNENCRYPTED};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;
use tauri::AppHandle;

use super::changes::{INTERRUPTED, REVOKED, Told, app_state, still_member};
use super::mailboxes::NO_MAILBOX;
use super::settings::event;
use crate::config::Config;
use crate::error::{CmdError, CmdResult};
use crate::state::{AppState, lock};

const TRIES_AN_HOUR: usize = 3;
// Seconds.
const HOUR: i64 = 3600;
// A server's words can run long; the agent gets their start.
const SAID_MOST: usize = 300;

// SHA-256 of the run's salt, the address and the password.
type Digest = [u8; 32];

#[derive(Clone, Copy)]
enum Work {
    Add,
    Change,
}

impl Work {
    fn nothing(self) -> &'static str {
        match self {
            Self::Add => "Nothing was added.",
            Self::Change => "Nothing was changed.",
        }
    }

    fn untrusted(self) -> String {
        let act = match self {
            Self::Add => "add the mailbox",
            Self::Change => "open the mailbox",
        };
        format!(
            "The server's certificate is not trusted. {} The person can {act} in Depesha and decide whether to trust \
             it.",
            self.nothing()
        )
    }
}

// What the work needs from the app, the servers and the keyring; the tests answer for them.
pub(super) trait Desk: Sync {
    fn accounts(&self) -> Vec<Account>;
    fn member(&self, client: &Grant) -> bool;
    fn detect(&self, email: &str) -> impl Future<Output = Detection> + Send;
    fn discover(
        &self,
        email: &str,
        creds: &Credentials,
        server: Option<&str>,
    ) -> impl Future<Output = EwsDetection> + Send;
    // Logs in without changing anything, as `account_check` does.
    fn check(
        &self,
        account: &Account,
        creds: &Credentials,
    ) -> impl Future<Output = Result<(), (&'static str, Error)>> + Send;
    fn saved_password(&self, account_id: &str) -> impl Future<Output = CmdResult<Option<String>>> + Send;
    // As `account_save` saves: an empty id makes a new mailbox, and the mailbox's worker starts anew.
    fn save(&self, account: Account, password: Option<String>) -> impl Future<Output = CmdResult<Account>> + Send;
    fn join(&self, client: &Grant, account_id: &str) -> CmdResult<()>;
    // `accounts-changed` to every window, and `mcp-set` with this payload.
    fn tell(&self, set: Value);
}

struct Live(Arc<AppState>);

impl Desk for Live {
    fn accounts(&self) -> Vec<Account> {
        self.0.accounts()
    }

    fn member(&self, client: &Grant) -> bool {
        still_member(&self.0, client)
    }

    fn detect(&self, email: &str) -> impl Future<Output = Detection> + Send {
        autodetect::detect(email)
    }

    fn discover(
        &self,
        email: &str,
        creds: &Credentials,
        server: Option<&str>,
    ) -> impl Future<Output = EwsDetection> + Send {
        ews::discover(email, creds, server)
    }

    fn check(
        &self,
        account: &Account,
        creds: &Credentials,
    ) -> impl Future<Output = Result<(), (&'static str, Error)>> + Send {
        mail::check(account, creds)
    }

    fn saved_password(&self, account_id: &str) -> impl Future<Output = CmdResult<Option<String>>> + Send {
        crate::secrets::get(account_id)
    }

    fn save(&self, account: Account, password: Option<String>) -> impl Future<Output = CmdResult<Account>> + Send {
        crate::commands::save_login(&self.0, account, password, None)
    }

    fn join(&self, client: &Grant, account_id: &str) -> CmdResult<()> {
        super::edit(&self.0, |config| join(config, &client.client_id, account_id))
    }

    fn tell(&self, set: Value) {
        Told {
            changed: "accounts-changed",
            set,
        }
        .tell(&self.0);
    }
}

fn join(config: &mut Config, client_id: &str, account_id: &str) -> CmdResult<()> {
    let client = config
        .mcp
        .clients
        .iter_mut()
        .find(|c| c.id == client_id)
        .ok_or_else(|| CmdError::new(ErrorKind::NotFound, "the connection is gone"))?;
    if !client.accounts.iter().any(|a| a == account_id) {
        client.accounts.push(account_id.to_owned());
    }
    Ok(())
}

#[derive(Default)]
struct Tried {
    refused: HashSet<Digest>,
    // Unix seconds of the refused logins of the last hour.
    times: Vec<i64>,
    busy: bool,
}

// Only digests are kept: no password stays in memory after its try.
pub(super) struct Tries {
    salt: [u8; 16],
    by_address: HashMap<String, Tried>,
}

impl Default for Tries {
    fn default() -> Self {
        Self {
            salt: salt(),
            by_address: HashMap::new(),
        }
    }
}

fn salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    if SystemRandom::new().fill(&mut salt).is_err() {
        // The keys of `RandomState` come from the system too.
        let keys = RandomState::new();
        for (part, n) in salt.chunks_mut(8).zip(0u8..) {
            part.copy_from_slice(&keys.hash_one(n).to_le_bytes());
        }
    }
    salt
}

// HH:MM in the person's time zone.
fn clock(at: i64) -> String {
    chrono::Local
        .timestamp_opt(at, 0)
        .earliest()
        .map_or_else(|| "an hour".to_owned(), |t| t.format("%H:%M").to_string())
}

impl Tries {
    fn digest(&self, address: &str, password: &str) -> Digest {
        let mut context = digest::Context::new(&digest::SHA256);
        context.update(&self.salt);
        context.update(address.as_bytes());
        context.update(&[0]);
        context.update(password.as_bytes());
        let mut out = [0u8; 32];
        out.copy_from_slice(context.finish().as_ref());
        out
    }

    // `address` in lowercase.
    fn begin(&mut self, address: &str, password: &str, now: i64) -> Result<Digest, String> {
        let digest = self.digest(address, password);
        let tried = self.by_address.entry(address.to_owned()).or_default();
        tried.times.retain(|at| now - at < HOUR);
        if tried.refused.contains(&digest) {
            return Err(format!(
                "This password was already refused for {address}. Ask the person."
            ));
        }
        if tried.times.len() >= TRIES_AN_HOUR {
            let again = tried.times.iter().min().map_or(now, |at| at + HOUR);
            return Err(format!(
                "Too many refused logins for {address}. Try again after {} or ask the person.",
                clock(again)
            ));
        }
        if tried.busy {
            return Err(format!(
                "Depesha is already trying a login for {address}. Try again in a minute."
            ));
        }
        tried.busy = true;
        Ok(digest)
    }
}

// A try at the server under way; the next one for the address begins when it is dropped.
struct Ticket<'a> {
    tries: &'a Mutex<Tries>,
    address: String,
    digest: Digest,
}

fn begin<'a>(tries: &'a Mutex<Tries>, address: &str, password: &str, now: i64) -> Result<Ticket<'a>, String> {
    let address = address.trim().to_lowercase();
    let digest = lock(tries).begin(&address, password, now)?;
    Ok(Ticket { tries, address, digest })
}

impl Ticket<'_> {
    // What a failed check tells the agent; only a password the server judged counts.
    fn failed(&self, work: Work, proto: &str, error: &Error, now: i64) -> String {
        let nothing = work.nothing();
        match error.kind() {
            ErrorKind::Certificate => work.untrusted(),
            // These two say the server offers no login method Depesha speaks: no password was judged.
            ErrorKind::Auth if !matches!(error, Error::AuthMechanism(_) | Error::HttpAuth(_)) => {
                if let Some(tried) = lock(self.tries).by_address.get_mut(&self.address) {
                    tried.refused.insert(self.digest);
                    tried.times.push(now);
                }
                format!(
                    "The server did not accept the login. {nothing} Do not try the same password again: ask the person."
                )
            }
            _ => {
                let said: String = visible::line(&error.to_string()).chars().take(SAID_MOST).collect();
                format!("{proto}: {}. {nothing}", said.trim_end_matches('.'))
            }
        }
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Some(tried) = lock(self.tries).by_address.get_mut(&self.address) {
            tried.busy = false;
        }
    }
}

fn encrypted<'a>(servers: impl IntoIterator<Item = &'a ServerConfig>) -> Result<(), String> {
    if servers.into_iter().any(|s| s.security == Security::Plain) {
        return Err(UNENCRYPTED.to_owned());
    }
    Ok(())
}

// Microsoft lets its IMAP in only after a sign-in through the browser, for personal mailboxes and Microsoft 365 alike.
fn microsoft(imap: &ServerConfig) -> bool {
    imap.host
        .eq_ignore_ascii_case(&OAuthProvider::Microsoft.servers().0.host)
}

fn browser(domain: &str) -> String {
    format!("{domain} signs in through the browser. Ask the person to add the mailbox in Depesha.")
}

fn unfound(address: &str, found: &EwsDetection, give: &str, nothing: &str) -> String {
    let notes: Vec<String> = found.notes.iter().map(ToString::to_string).collect();
    let notes: String = visible::line(&notes.join("; ")).chars().take(SAID_MOST).collect();
    let notes = notes.trim_end_matches('.');
    let why = if notes.is_empty() {
        String::new()
    } else {
        format!(": {notes}")
    };
    format!("Could not find the Exchange server of {address}{why}. {give} {nothing}")
}

// A new mailbox with the own fields the window gives one.
fn made(new: &NewMailbox, username: String, imap: ServerConfig, smtp: ServerConfig, ews: Option<EwsConfig>) -> Account {
    Account {
        id: String::new(),
        label: new.label.clone(),
        color: String::new(),
        display_name: new.display_name.clone(),
        email: new.email.trim().to_owned(),
        username,
        imap,
        smtp,
        save_sent_copy: true,
        signature: String::new(),
        signatures: Vec::new(),
        default_signature: None,
        reply_signature: None,
        compose_format: None,
        letter_view: None,
        attachments_dir: String::new(),
        auth: AuthMethod::Password,
        ews,
        addresses: Vec::new(),
        quota_warn: true,
        quota_limit_mb: 0,
        waiting: account::Waiting::default(),
        trust_by_address: false,
    }
}

fn taken(desk: &impl Desk, email: &str) -> bool {
    let email = email.trim().to_lowercase();
    desk.accounts().iter().any(|a| a.email.trim().to_lowercase() == email)
}

// The new mailbox with its servers: as the agent gave them, or found as the window finds them.
async fn located(desk: &impl Desk, new: &NewMailbox, domain: &str) -> Result<Account, String> {
    let email = new.email.trim();
    let login = new.username.clone().unwrap_or_else(|| email.to_owned());
    match &new.servers {
        NewServers::Found => {
            let found = desk.detect(email).await;
            let only_browser = found.notes.iter().any(|n| matches!(n, Note::Microsoft365BrowserOnly));
            if only_browser || found.imap.as_ref().is_some_and(microsoft) {
                return Err(browser(domain));
            }
            let (Some(imap), Some(smtp)) = (found.imap, found.smtp) else {
                return Err(format!(
                    "Could not find the servers for {domain}. Give imap and smtp, or exchange."
                ));
            };
            encrypted([&imap, &smtp])?;
            let login = match &new.username {
                Some(given) => given.clone(),
                None if !found.username.trim().is_empty() => found.username,
                None => login,
            };
            Ok(made(new, login, imap, smtp, None))
        }
        NewServers::Given { imap, smtp } => Ok(made(new, login, imap.clone(), smtp.clone(), None)),
        NewServers::Exchange { server } => {
            let creds = Credentials::new(login.clone(), new.password.reveal());
            let found = desk.discover(email, &creds, server.as_deref()).await;
            let Some(url) = found.url.clone() else {
                return Err(unfound(
                    email,
                    &found,
                    "Give exchange with server.",
                    Work::Add.nothing(),
                ));
            };
            // As the window leaves them for Exchange: unused.
            let imap = ServerConfig::new("", 993, Security::Tls);
            let smtp = ServerConfig::new("", 587, Security::StartTls);
            let ews = EwsConfig {
                url,
                trusted_cert: None,
            };
            Ok(made(new, login, imap, smtp, Some(ews)))
        }
    }
}

// The checks without a server come first; the password reaches a server only through `begin`.
pub(super) async fn add(
    desk: &impl Desk,
    tries: &Mutex<Tries>,
    client: &Grant,
    new: NewMailbox,
    now: i64,
) -> Result<MailboxAdded, String> {
    let work = Work::Add;
    let nothing = work.nothing();
    if !client.may(Right::Mailboxes) {
        return Err(format!("The mailboxes need their own right. {nothing}"));
    }
    if !desk.member(client) {
        return Err(REVOKED.to_owned());
    }
    let email = new.email.trim();
    let Some(domain) = account::domain_of(email).map(str::to_ascii_lowercase) else {
        return Err(format!("email must be an address, like name@example.org. {nothing}"));
    };
    if taken(desk, email) {
        return Err(format!("{email} is already in Depesha."));
    }
    if let NewServers::Given { imap, smtp } = &new.servers {
        encrypted([imap, smtp])?;
        if microsoft(imap) {
            return Err(browser(&domain));
        }
    }
    let password = new.password.reveal();
    let ticket = begin(tries, email, password, now)?;
    let account = located(desk, &new, &domain).await?;
    let creds = Credentials::new(account.username.clone(), password);
    if let Err((proto, error)) = desk.check(&account, &creds).await {
        return Err(ticket.failed(work, proto, &error, now));
    }
    if !desk.member(client) {
        return Err(REVOKED.to_owned());
    }
    if taken(desk, email) {
        return Err(format!("{email} is already in Depesha."));
    }
    let saved = desk.save(account, Some(password.to_owned())).await.map_err(|e| {
        tracing::debug!(kind = e.kind.as_str(), "mcp: the new mailbox was not saved");
        format!("The mailbox could not be saved. {nothing}")
    })?;
    drop(ticket);
    let address = visible::line(&saved.email);
    let joined = desk.join(client, &saved.id);
    let note = SetNote::MailboxAdded {
        mailbox: address.clone(),
    };
    desk.tell(event(&note, &client.client_name, None));
    if let Err(e) = joined {
        tracing::debug!(
            kind = e.kind.as_str(),
            "mcp: the new mailbox was not given to the agent"
        );
        return Err(format!(
            "Added {address}, but it could not be given to you. Ask the person to give it to you in Depesha."
        ));
    }
    Ok(MailboxAdded {
        account_id: saved.id,
        exchange: saved.ews.is_some(),
        address: saved.email,
    })
}

// A certificate the person trusted stays with its host and port.
fn kept_trust(wanted: &ServerConfig, was: &ServerConfig) -> ServerConfig {
    let mut server = wanted.clone();
    if server.host.eq_ignore_ascii_case(&was.host) && server.port == was.port {
        server.trusted_cert.clone_from(&was.trusted_cert);
    }
    server
}

fn same_sign_in(a: &Account, b: &Account) -> bool {
    a.email == b.email
        && a.username == b.username
        && a.imap == b.imap
        && a.smtp == b.smtp
        && a.auth == b.auth
        && a.ews == b.ews
}

// Saves only the sign-in onto the mailbox as it is then, so that the person's other changes meanwhile stay.
pub(super) async fn sign_in(
    desk: &impl Desk,
    tries: &Mutex<Tries>,
    client: &Grant,
    change: SignInChange,
    now: i64,
) -> Result<(), String> {
    let work = Work::Change;
    let nothing = work.nothing();
    if !client.may(Right::Mailboxes) {
        return Err(format!("The mailboxes need their own right. {nothing}"));
    }
    if !client.accounts.contains(&change.account_id) {
        return Err(NO_MAILBOX.to_owned());
    }
    if !desk.member(client) {
        return Err(REVOKED.to_owned());
    }
    let find = || desk.accounts().into_iter().find(|a| a.id == change.account_id);
    let stored = find().ok_or_else(|| NO_MAILBOX.to_owned())?;
    let address = visible::line(&stored.email);
    if stored.auth != AuthMethod::Password {
        return Err(format!(
            "{address} signs in through the browser. The person signs it in in Depesha."
        ));
    }
    if stored.ews.is_some() && (change.imap.is_some() || change.smtp.is_some()) {
        return Err(format!(
            "{address} is an Exchange mailbox: give exchange_server, not imap or smtp. {nothing}"
        ));
    }
    if stored.ews.is_none() && change.exchange_server.is_some() {
        return Err(format!(
            "{address} is not an Exchange mailbox: give imap or smtp, not exchange_server. {nothing}"
        ));
    }
    encrypted(change.imap.iter().chain(&change.smtp))?;
    let mut next = stored.clone();
    if let Some(username) = &change.username {
        next.username.clone_from(username);
    }
    if let Some(imap) = &change.imap {
        next.imap = kept_trust(imap, &stored.imap);
    }
    if let Some(smtp) = &change.smtp {
        next.smtp = kept_trust(smtp, &stored.smtp);
    }
    let password = match &change.password {
        Some(given) => given.reveal().to_owned(),
        None => match desk.saved_password(&stored.id).await {
            Ok(Some(saved)) => saved,
            Ok(None) => return Err(format!("{address} has no saved password: give password. {nothing}")),
            Err(e) => {
                tracing::debug!(kind = e.kind.as_str(), "mcp: the keyring was not read");
                return Err(format!("The keyring could not be read. {nothing}"));
            }
        },
    };
    let ticket = begin(tries, &stored.email, &password, now)?;
    let creds = Credentials::new(next.username.clone(), password.as_str());
    if let (Some(server), Some(ews)) = (&change.exchange_server, &mut next.ews) {
        let found = desk.discover(&stored.email, &creds, Some(server)).await;
        let Some(url) = found.url.clone() else {
            return Err(unfound(&address, &found, "Give another exchange_server.", nothing));
        };
        if url != ews.url {
            *ews = EwsConfig {
                url,
                trusted_cert: None,
            };
        }
    }
    if let Err((proto, error)) = desk.check(&next, &creds).await {
        return Err(ticket.failed(work, proto, &error, now));
    }
    if !desk.member(client) {
        return Err(REVOKED.to_owned());
    }
    let mut saving = find()
        .filter(|now| same_sign_in(now, &stored))
        .ok_or_else(|| format!("The sign-in of {address} changed meanwhile. {nothing}"))?;
    saving.username = next.username;
    saving.imap = next.imap;
    saving.smtp = next.smtp;
    saving.ews = next.ews;
    let typed = change.password.as_ref().map(|p| p.reveal().to_owned());
    desk.save(saving, typed).await.map_err(|e| {
        tracing::debug!(kind = e.kind.as_str(), "mcp: the sign-in was not saved");
        format!("The mailbox could not be saved. {nothing}")
    })?;
    drop(ticket);
    let note = SetNote::MailboxSignIn {
        mailbox: address,
        fields: change.fields(),
    };
    desk.tell(event(&note, &client.client_name, None));
    Ok(())
}

// Both run to their end even when the call that asked is dropped: a login the server let in is saved, a refused one
// is counted.
pub(super) async fn add_mailbox(app: AppHandle, client: Grant, new: NewMailbox) -> Result<MailboxAdded, String> {
    tauri::async_runtime::spawn(async move {
        let live = Live(app_state(&app)?);
        add(&live, &live.0.mcp.tries, &client, new, chrono::Utc::now().timestamp()).await
    })
    .await
    .map_err(|_| INTERRUPTED.to_owned())?
}

pub(super) async fn change_sign_in(app: AppHandle, client: Grant, change: SignInChange) -> Result<(), String> {
    tauri::async_runtime::spawn(async move {
        let live = Live(app_state(&app)?);
        sign_in(
            &live,
            &live.0.mcp.tries,
            &client,
            change,
            chrono::Utc::now().timestamp(),
        )
        .await
    })
    .await
    .map_err(|_| INTERRUPTED.to_owned())?
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use depesha_core::tls::CertProblem;
    use depesha_mcp::Password;
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_797_066_000;
    const SECRET: &str = "Tr0ub4dor-&3-sample";
    const WRONG_LOGIN: &str =
        "The server did not accept the login. Nothing was added. Do not try the same password again: ask the person.";

    #[derive(Default)]
    struct Fake {
        accounts: Mutex<Vec<Account>>,
        revoked: bool,
        found: Detection,
        ews_url: Option<String>,
        // The answers of the checks in turn; none left lets the login in.
        answers: Mutex<VecDeque<Result<(), (&'static str, Error)>>>,
        // Each check with the password it carried.
        checks: Mutex<Vec<(Account, String)>>,
        saved_password: Option<String>,
        saves: Mutex<Vec<(Account, Option<String>)>>,
        joins: Mutex<Vec<(String, String)>>,
        told: Mutex<Vec<Value>>,
    }

    impl Desk for Fake {
        fn accounts(&self) -> Vec<Account> {
            self.accounts.lock().unwrap().clone()
        }

        fn member(&self, _: &Grant) -> bool {
            !self.revoked
        }

        async fn detect(&self, _: &str) -> Detection {
            self.found.clone()
        }

        async fn discover(&self, _: &str, _: &Credentials, _: Option<&str>) -> EwsDetection {
            EwsDetection {
                url: self.ews_url.clone(),
                notes: vec![Note::NoDomain],
                ..EwsDetection::default()
            }
        }

        async fn check(&self, account: &Account, creds: &Credentials) -> Result<(), (&'static str, Error)> {
            self.checks
                .lock()
                .unwrap()
                .push((account.clone(), creds.password().to_owned()));
            self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
        }

        async fn saved_password(&self, _: &str) -> CmdResult<Option<String>> {
            Ok(self.saved_password.clone())
        }

        async fn save(&self, mut account: Account, password: Option<String>) -> CmdResult<Account> {
            if account.id.is_empty() {
                account.id = "new-1".into();
            }
            self.saves.lock().unwrap().push((account.clone(), password));
            let mut accounts = self.accounts.lock().unwrap();
            accounts.retain(|a| a.id != account.id);
            accounts.push(account.clone());
            Ok(account)
        }

        fn join(&self, client: &Grant, account_id: &str) -> CmdResult<()> {
            self.joins
                .lock()
                .unwrap()
                .push((client.client_id.clone(), account_id.to_owned()));
            Ok(())
        }

        fn tell(&self, set: Value) {
            self.told.lock().unwrap().push(set);
        }
    }

    impl Fake {
        fn checked(&self) -> usize {
            self.checks.lock().unwrap().len()
        }

        fn refuse(&self, error: Error) {
            self.answers.lock().unwrap().push_back(Err(("IMAP", error)));
        }
    }

    fn mailbox(id: &str, email: &str) -> Account {
        serde_json::from_value(json!({
            "id": id, "display_name": "Ivan", "email": email, "username": email,
            "imap": { "host": "imap.x.test", "port": 993, "security": "tls", "trusted_cert": "ab12" },
            "smtp": { "host": "smtp.x.test", "port": 465, "security": "tls" }
        }))
        .unwrap()
    }

    fn agent() -> Grant {
        Grant {
            client_id: "c1".into(),
            client_name: "Agent".into(),
            rights: vec![Right::Read, Right::Mailboxes],
            accounts: vec!["a".into()],
        }
    }

    fn given(email: &str, password: &str) -> NewMailbox {
        NewMailbox {
            email: email.into(),
            password: Password::new(password),
            display_name: String::new(),
            label: String::new(),
            username: None,
            servers: NewServers::Given {
                imap: ServerConfig::new("imap.x.test", 993, Security::Tls),
                smtp: ServerConfig::new("smtp.x.test", 465, Security::Tls),
            },
        }
    }

    fn found(email: &str, password: &str) -> NewMailbox {
        NewMailbox {
            servers: NewServers::Found,
            ..given(email, password)
        }
    }

    fn signing(password: Option<&str>) -> SignInChange {
        SignInChange {
            account_id: "a".into(),
            password: password.map(Password::new),
            ..SignInChange::default()
        }
    }

    fn untrusted() -> Error {
        Error::Certificate(Box::new(CertProblem {
            host: "imap.x.test".into(),
            reason: "self-signed".into(),
            why: Default::default(),
            sha256: "cd34".into(),
            subject: String::new(),
            issuer: String::new(),
            not_after: None,
        }))
    }

    #[tokio::test]
    async fn a_mailbox_already_in_depesha_or_without_encryption_is_refused_before_any_server() {
        let fake = Fake::default();
        fake.accounts.lock().unwrap().push(mailbox("a", "a@x.test"));
        let tries = Mutex::new(Tries::default());
        let said = add(&fake, &tries, &agent(), given("A@X.test", SECRET), NOW).await;
        assert_eq!(said, Err("A@X.test is already in Depesha.".to_owned()));

        let mut plain = given("new@x.test", SECRET);
        if let NewServers::Given { smtp, .. } = &mut plain.servers {
            smtp.security = Security::Plain;
        }
        assert_eq!(
            add(&fake, &tries, &agent(), plain, NOW).await,
            Err(UNENCRYPTED.to_owned())
        );

        let revoked = Fake {
            revoked: true,
            ..Fake::default()
        };
        let said = add(&revoked, &tries, &agent(), given("new@x.test", SECRET), NOW).await;
        assert_eq!(said, Err(REVOKED.to_owned()));
        let mut reader = agent();
        reader.rights = vec![Right::Read];
        let said = add(&fake, &tries, &reader, given("new@x.test", SECRET), NOW).await;
        assert_eq!(
            said,
            Err("The mailboxes need their own right. Nothing was added.".to_owned())
        );
        assert_eq!(fake.checked() + revoked.checked(), 0);
        assert!(fake.saves.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refused_password_is_remembered_and_not_tried_again() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        fake.refuse(Error::Auth("535 authentication failed".into()));
        let said = add(&fake, &tries, &agent(), given("new@x.test", SECRET), NOW).await;
        assert_eq!(said, Err(WRONG_LOGIN.to_owned()));
        assert_eq!(fake.checked(), 1);
        for email in ["new@x.test", " NEW@x.test"] {
            let said = add(&fake, &tries, &agent(), given(email, SECRET), NOW + 10).await;
            assert_eq!(
                said,
                Err("This password was already refused for new@x.test. Ask the person.".to_owned())
            );
        }
        assert_eq!(fake.checked(), 1);

        fake.refuse(Error::Timeout("connect"));
        fake.refuse(untrusted());
        let said = add(&fake, &tries, &agent(), given("new@x.test", "other"), NOW + 20).await;
        assert_eq!(
            said,
            Err("IMAP: the server did not answer in time (connect). Nothing was added.".to_owned())
        );
        let said = add(&fake, &tries, &agent(), given("new@x.test", "other"), NOW + 30).await;
        assert_eq!(
            said,
            Err(
                "The server's certificate is not trusted. Nothing was added. The person can add the mailbox in \
                 Depesha and decide whether to trust it."
                    .to_owned()
            )
        );
        let said = add(&fake, &tries, &agent(), given("new@x.test", "other"), NOW + 40).await;
        assert_eq!(said.map(|a| a.account_id), Ok("new-1".to_owned()));
        assert_eq!(fake.checked(), 4);
    }

    #[tokio::test]
    async fn the_fourth_refused_login_within_an_hour_is_refused_without_a_server() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        for (n, password) in ["p1", "p2", "p3"].into_iter().enumerate() {
            fake.refuse(Error::Auth("535 no".into()));
            let at = NOW + 60 * i64::try_from(n).unwrap();
            let said = add(&fake, &tries, &agent(), given("new@x.test", password), at).await;
            assert_eq!(said, Err(WRONG_LOGIN.to_owned()));
        }
        let too_many = format!(
            "Too many refused logins for new@x.test. Try again after {} or ask the person.",
            clock(NOW + HOUR)
        );
        let said = add(&fake, &tries, &agent(), given("new@x.test", "p4"), NOW + 180).await;
        assert_eq!(said, Err(too_many.clone()));
        fake.accounts.lock().unwrap().push(mailbox("a", "new@x.test"));
        let mut other = agent();
        other.client_id = "c2".into();
        let said = sign_in(&fake, &tries, &other, signing(Some("p5")), NOW + 200).await;
        assert_eq!(said, Err(too_many));
        assert_eq!(fake.checked(), 3);

        let said = sign_in(&fake, &tries, &agent(), signing(Some("p4")), NOW + HOUR).await;
        assert_eq!(said, Ok(()));
        assert_eq!(fake.checked(), 4);
    }

    #[tokio::test]
    async fn an_added_mailbox_is_given_to_the_client_and_told_without_its_password() {
        let fake = Fake {
            found: Detection {
                imap: Some(ServerConfig::new("imap.x.test", 993, Security::Tls)),
                smtp: Some(ServerConfig::new("smtp.x.test", 587, Security::StartTls)),
                username: "new".into(),
                ..Detection::default()
            },
            ..Fake::default()
        };
        let tries = Mutex::new(Tries::default());
        let mut new = found("new@x.test", SECRET);
        new.label = "Work".into();
        let added = add(&fake, &tries, &agent(), new, NOW).await.unwrap();
        assert_eq!(
            added,
            MailboxAdded {
                account_id: "new-1".into(),
                address: "new@x.test".into(),
                exchange: false,
            }
        );
        let (account, password) = fake.saves.lock().unwrap().pop().unwrap();
        assert_eq!(password.as_deref(), Some(SECRET));
        assert_eq!(
            (account.username.as_str(), account.label.as_str(), account.auth.clone()),
            ("new", "Work", AuthMethod::Password)
        );
        assert_eq!(account.smtp, ServerConfig::new("smtp.x.test", 587, Security::StartTls));
        assert_eq!(*fake.joins.lock().unwrap(), [("c1".to_owned(), "new-1".to_owned())]);
        let told = fake.told.lock().unwrap().clone();
        assert_eq!(
            told,
            [json!({ "what": "mailbox_added", "mailbox": "new@x.test", "action": null, "client": "Agent" })]
        );
        assert!(!Value::from(told).to_string().contains(SECRET));

        let mut new = found("ex@x.test", SECRET);
        new.servers = NewServers::Exchange { server: None };
        let said = add(&fake, &tries, &agent(), new.clone(), NOW).await;
        assert_eq!(
            said,
            Err(
                "Could not find the Exchange server of ex@x.test: the address has no domain. Give exchange with \
                 server. Nothing was added."
                    .to_owned()
            )
        );
        let fake = Fake {
            ews_url: Some("https://mail.x.test/EWS/Exchange.asmx".into()),
            ..Fake::default()
        };
        let added = add(&fake, &tries, &agent(), new, NOW).await.unwrap();
        assert!(added.exchange);
        let (account, _) = fake.saves.lock().unwrap().pop().unwrap();
        assert_eq!(
            account.ews.map(|e| e.url).as_deref(),
            Some("https://mail.x.test/EWS/Exchange.asmx")
        );
        assert_eq!(account.username, "ex@x.test");
    }

    #[tokio::test]
    async fn servers_not_found_unencrypted_or_only_for_the_browser_are_refused_before_a_login() {
        let tries = Mutex::new(Tries::default());
        let none = Fake::default();
        let said = add(&none, &tries, &agent(), found("new@x.test", SECRET), NOW).await;
        assert_eq!(
            said,
            Err("Could not find the servers for x.test. Give imap and smtp, or exchange.".to_owned())
        );
        let plain = Fake {
            found: Detection {
                imap: Some(ServerConfig::new("mail.x.test", 143, Security::Plain)),
                smtp: Some(ServerConfig::new("mail.x.test", 587, Security::StartTls)),
                ..Detection::default()
            },
            ..Fake::default()
        };
        let said = add(&plain, &tries, &agent(), found("new@x.test", SECRET), NOW).await;
        assert_eq!(said, Err(UNENCRYPTED.to_owned()));
        let (imap, smtp) = OAuthProvider::Microsoft.servers();
        let office = Fake {
            found: Detection {
                imap: Some(imap.clone()),
                smtp: Some(smtp),
                notes: vec![Note::Microsoft365BrowserOnly],
                ..Detection::default()
            },
            ..Fake::default()
        };
        let browser = "contoso.test signs in through the browser. Ask the person to add the mailbox in Depesha.";
        let said = add(&office, &tries, &agent(), found("me@contoso.test", SECRET), NOW).await;
        assert_eq!(said, Err(browser.to_owned()));
        let mut new = given("me@contoso.test", SECRET);
        if let NewServers::Given { imap: wanted, .. } = &mut new.servers {
            *wanted = imap;
        }
        let said = add(&office, &tries, &agent(), new, NOW).await;
        assert_eq!(said, Err(browser.to_owned()));
        assert_eq!(none.checked() + plain.checked() + office.checked(), 0);
    }

    #[tokio::test]
    async fn a_sign_in_change_keeps_the_old_account_when_the_check_fails() {
        let fake = Fake::default();
        fake.accounts.lock().unwrap().push(mailbox("a", "a@x.test"));
        let tries = Mutex::new(Tries::default());
        let mut change = signing(Some(SECRET));
        change.imap = Some(ServerConfig::new("imap.x.test", 993, Security::Tls));
        change.smtp = Some(ServerConfig::new("smtp2.x.test", 587, Security::StartTls));
        fake.refuse(Error::Auth("NO [AUTHENTICATIONFAILED]".into()));
        let said = sign_in(&fake, &tries, &agent(), change.clone(), NOW).await;
        assert_eq!(
            said,
            Err(
                "The server did not accept the login. Nothing was changed. Do not try the same password again: ask \
                 the person."
                    .to_owned()
            )
        );
        assert_eq!(*fake.accounts.lock().unwrap(), [mailbox("a", "a@x.test")]);
        assert!(fake.saves.lock().unwrap().is_empty() && fake.told.lock().unwrap().is_empty());

        change.password = Some(Password::new("right"));
        assert_eq!(sign_in(&fake, &tries, &agent(), change, NOW).await, Ok(()));
        let (account, password) = fake.saves.lock().unwrap().pop().unwrap();
        assert_eq!(password.as_deref(), Some("right"));
        assert_eq!(account.imap.trusted_cert.as_deref(), Some("ab12"));
        assert_eq!(account.smtp, ServerConfig::new("smtp2.x.test", 587, Security::StartTls));
        assert_eq!(
            fake.told.lock().unwrap().pop(),
            Some(json!({
                "what": "mailbox_sign_in", "mailbox": "a@x.test", "fields": ["password", "imap", "smtp"],
                "action": null, "client": "Agent"
            }))
        );

        let saved = Fake {
            saved_password: Some("kept".into()),
            ..Fake::default()
        };
        saved.accounts.lock().unwrap().push(mailbox("a", "a@x.test"));
        let mut change = signing(None);
        change.username = Some("ivan".into());
        assert_eq!(sign_in(&saved, &tries, &agent(), change, NOW).await, Ok(()));
        assert_eq!(saved.checks.lock().unwrap()[0].1, "kept");
        let (account, password) = saved.saves.lock().unwrap().pop().unwrap();
        assert_eq!((account.username.as_str(), password), ("ivan", None));
    }

    #[tokio::test]
    async fn a_mailbox_that_signs_in_through_the_browser_is_left_to_the_person() {
        let fake = Fake::default();
        let mut account = mailbox("a", "a@x.test");
        account.auth = AuthMethod::OAuth {
            provider: OAuthProvider::Google,
        };
        fake.accounts.lock().unwrap().push(account);
        let tries = Mutex::new(Tries::default());
        let said = sign_in(&fake, &tries, &agent(), signing(Some(SECRET)), NOW).await;
        assert_eq!(
            said,
            Err("a@x.test signs in through the browser. The person signs it in in Depesha.".to_owned())
        );
        let mut exchange = signing(None);
        exchange.exchange_server = Some("mail.x.test".into());
        fake.accounts.lock().unwrap()[0].auth = AuthMethod::Password;
        let said = sign_in(&fake, &tries, &agent(), exchange, NOW).await;
        assert_eq!(
            said,
            Err(
                "a@x.test is not an Exchange mailbox: give imap or smtp, not exchange_server. Nothing was changed."
                    .to_owned()
            )
        );
        assert_eq!(fake.checked(), 0);
    }

    #[test]
    fn a_new_mailbox_joins_only_its_clients_access_once() {
        let mut config = Config::default();
        let client: depesha_mcp::Client = serde_json::from_value(json!({
            "id": "c1", "name": "Agent", "rights": ["read", "mailboxes"], "accounts": ["a"],
            "token_hash": "h", "created_at": 0
        }))
        .unwrap();
        config.mcp.clients.push(client);
        join(&mut config, "c1", "new-1").unwrap();
        join(&mut config, "c1", "new-1").unwrap();
        assert_eq!(config.mcp.clients[0].accounts, ["a", "new-1"]);
        assert!(join(&mut config, "c2", "new-1").is_err());
    }
}
