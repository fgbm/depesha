// An agent with the right to mailboxes adds a mailbox that signs in with a password, or changes how one of its
// mailboxes signs in: the work of `Host::add_mailbox` and `Host::change_sign_in`. A server locks a login after a few
// refused tries and may lock out a computer that tries many logins, so the tries are counted here per server and
// login, and per server, across mailboxes and clients. A password the person saved goes only to the servers and the
// login it was saved for, and a new server waits for the person's yes.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex};

use chrono::TimeZone;
use depesha_core::account::{self, Account, AuthMethod, Credentials, EwsConfig, OAuthProvider, Security, ServerConfig};
use depesha_core::autodetect::{self, Detection, Note};
use depesha_core::{Error, ErrorKind, ews, mail, visible};
use depesha_mcp::{
    CancellationToken, Grant, MailboxAdded, NewMailbox, NewServers, NotDone, Right, SetNote, SignInChange, UNENCRYPTED,
};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use tauri::AppHandle;

use super::changes::{INTERRUPTED, REVOKED, Told, app_state};
use super::mailboxes::NO_MAILBOX;
use super::questions::{self, Answer, ChangeShown, Question, QuestionKind, SignInPart};
use super::settings::event;
use crate::config::Config;
use crate::error::{CmdError, CmdResult};
use crate::state::{AppState, lock};
use crate::tr;

const TRIES_AN_HOUR: usize = 3;
// Refused logins on one host, whatever the login.
const HOST_TRIES_AN_HOUR: usize = 5;
// Seconds.
const HOUR: i64 = 3600;
// A server's words can run long; the agent gets their start.
const SAID_MOST: usize = 300;

// SHA-256 of the run's salt, the server, the whole login and the password: `john@company.com` and `john@gmail.com`
// on one server are two accounts, each with its own password.
type Digest = [u8; 32];

// A server's host and a login on it as `door` writes them, for the counts: a server locks a login, whatever mailbox
// carries it.
type Door = (String, String);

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

    fn no_right(self) -> String {
        format!("The mailboxes need their own right. {}", self.nothing())
    }
}

// What the work needs from the app, the servers and the keyring; the tests answer for them.
pub(super) trait Desk: Sync {
    fn accounts(&self) -> Vec<Account>;
    // The client as the config has it now; `None` once it is revoked.
    fn grant(&self, client_id: &str) -> Option<Grant>;
    fn detect(&self, email: &str) -> impl Future<Output = Detection> + Send;
    // Logs in without changing anything, as `account_check` does.
    fn check(
        &self,
        account: &Account,
        creds: &Credentials,
    ) -> impl Future<Output = Result<(), (&'static str, Error)>> + Send;
    fn saved_password(&self, account_id: &str) -> impl Future<Output = CmdResult<Option<String>>> + Send;
    // As `account_save` saves a new mailbox, and its worker starts.
    fn save_new(&self, account: Account, password: String) -> impl Future<Output = CmdResult<Account>> + Send;
    fn join(&self, client: &Grant, account_id: &str) -> CmdResult<()>;
    fn ask(
        &self,
        client: &Grant,
        what: Question,
        cancelled: &CancellationToken,
    ) -> impl Future<Output = Result<Answer, &'static str>> + Send;
    // Changes the mailbox as the config has it now and writes the config, as `AppState::patch_account` does.
    fn patch(&self, account_id: &str, change: impl FnOnce(&mut Account)) -> CmdResult<Account>;
    fn set_password(&self, account_id: &str, password: String) -> impl Future<Output = CmdResult<()>> + Send;
    fn forget_password(&self, account_id: &str) -> impl Future<Output = CmdResult<()>> + Send;
    // Starts the mailbox's worker anew, as a saved sign-in does.
    fn restart(&self, account: Account);
    // `accounts-changed` to every window, and `mcp-set` with this payload.
    fn tell(&self, set: Value);
    // `mcp-unmade` to the main window: the person's yes came to nothing.
    fn unmade(&self, client: &Grant, email: &str);
    // `app-error`: the windows' error toast.
    fn error(&self, message: String);
}

struct Live(Arc<AppState>);

impl Desk for Live {
    fn accounts(&self) -> Vec<Account> {
        self.0.accounts()
    }

    fn grant(&self, client_id: &str) -> Option<Grant> {
        lock(&self.0.config)
            .mcp
            .clients
            .iter()
            .find(|c| c.id == client_id)
            .map(Grant::of)
    }

    fn detect(&self, email: &str) -> impl Future<Output = Detection> + Send {
        autodetect::detect(email)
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

    fn save_new(&self, account: Account, password: String) -> impl Future<Output = CmdResult<Account>> + Send {
        crate::commands::save_login(&self.0, account, Some(password), None)
    }

    fn join(&self, client: &Grant, account_id: &str) -> CmdResult<()> {
        super::edit(&self.0, |config| join(config, &client.client_id, account_id))
    }

    fn ask(
        &self,
        client: &Grant,
        what: Question,
        cancelled: &CancellationToken,
    ) -> impl Future<Output = Result<Answer, &'static str>> + Send {
        questions::ask(&self.0, client, what, cancelled)
    }

    fn patch(&self, account_id: &str, change: impl FnOnce(&mut Account)) -> CmdResult<Account> {
        self.0.patch_account(account_id, change)
    }

    fn set_password(&self, account_id: &str, password: String) -> impl Future<Output = CmdResult<()>> + Send {
        crate::secrets::set(account_id, password)
    }

    fn forget_password(&self, account_id: &str) -> impl Future<Output = CmdResult<()>> + Send {
        crate::secrets::delete(account_id)
    }

    fn restart(&self, account: Account) {
        self.0.restart_mailbox(&account);
    }

    fn tell(&self, set: Value) {
        Told {
            changed: "accounts-changed",
            set,
        }
        .tell(&self.0);
    }

    fn unmade(&self, client: &Grant, email: &str) {
        let word = questions::unmade_mailbox(client, QuestionKind::ChangeSignIn, email);
        self.0.emit_main("mcp-unmade", word);
    }

    fn error(&self, message: String) {
        self.0.emit("app-error", json!({ "message": message }));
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

fn member(desk: &impl Desk, client: &Grant) -> bool {
    desk.grant(&client.client_id).is_some()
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
    by_door: HashMap<Door, Tried>,
    // Unix seconds of the refused logins of the last hour on each host, whatever the login.
    by_host: HashMap<String, Vec<i64>>,
    // The lowercased addresses of the mailboxes being added: one is added once.
    adding: HashSet<String>,
}

impl Default for Tries {
    fn default() -> Self {
        Self {
            salt: salt(),
            by_door: HashMap::new(),
            by_host: HashMap::new(),
            adding: HashSet::new(),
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

// The host of an EWS address as `ews::url_from_server` makes it.
fn ews_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.rsplit_once(':').map_or(authority, |(host, _)| host),
    };
    host.to_lowercase()
}

// One account however it is written: `imap.corp.` is `imap.corp`, and `CORP\boss` and `boss@corp.example` are `boss`.
fn door(host: &str, login: &str) -> Door {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    let login = login.trim().to_lowercase();
    let user = login.rsplit_once('\\').map_or(login.as_str(), |(_, user)| user);
    let user = user.rsplit_once('@').map_or(user, |(user, _)| user);
    (host, user.to_owned())
}

// The servers `mail::check` logs in to, each by the name it gives a refusal.
fn doors(account: &Account) -> Vec<(&'static str, Door)> {
    let login = &account.username;
    match &account.ews {
        Some(ews) => vec![("EWS", door(&ews_host(&ews.url), login))],
        None => vec![
            ("IMAP", door(&account.imap.host, login)),
            ("SMTP", door(&account.smtp.host, login)),
        ],
    }
}

struct Knock {
    proto: &'static str,
    door: Door,
    digest: Digest,
}

impl Tries {
    fn digest(&self, host: &str, login: &str, password: &str) -> Digest {
        let mut context = digest::Context::new(&digest::SHA256);
        context.update(&self.salt);
        for part in [host, login] {
            context.update(part.as_bytes());
            context.update(&[0]);
        }
        context.update(password.as_bytes());
        let mut out = [0u8; 32];
        out.copy_from_slice(context.finish().as_ref());
        out
    }

    // Every door is checked before any is taken. `login` whole and as the agent reads it; `adding` in lowercase.
    fn begin(
        &mut self,
        doors: Vec<(&'static str, Door)>,
        login: &str,
        adding: Option<&str>,
        password: &str,
        now: i64,
    ) -> Result<Vec<Knock>, String> {
        if let Some(address) = adding
            && self.adding.contains(address)
        {
            return Err(format!("Depesha is already adding {address}. Try again in a minute."));
        }
        let mut knocks = Vec::with_capacity(doors.len());
        for (proto, door) in doors {
            let digest = self.digest(&door.0, login, password);
            let tried = self.by_door.entry(door.clone()).or_default();
            tried.times.retain(|at| now - at < HOUR);
            let whom = format!("{} on {}", visible::line(login), visible::line(&door.0));
            if tried.refused.contains(&digest) {
                return Err(format!("This password was already refused for {whom}. Ask the person."));
            }
            if tried.times.len() >= TRIES_AN_HOUR {
                let again = tried.times.iter().min().map_or(now, |at| at + HOUR);
                return Err(format!(
                    "Too many refused logins for {whom}. Try again after {} or ask the person.",
                    clock(again)
                ));
            }
            let on_host = self.by_host.entry(door.0.clone()).or_default();
            on_host.retain(|at| now - at < HOUR);
            if on_host.len() >= HOST_TRIES_AN_HOUR {
                let again = on_host.iter().min().map_or(now, |at| at + HOUR);
                return Err(format!(
                    "Too many refused logins on {}. Try again after {} or ask the person.",
                    visible::line(&door.0),
                    clock(again)
                ));
            }
            if tried.busy {
                return Err(format!(
                    "Depesha is already trying a login for {whom}. Try again in a minute."
                ));
            }
            knocks.push(Knock { proto, door, digest });
        }
        for knock in &knocks {
            if let Some(tried) = self.by_door.get_mut(&knock.door) {
                tried.busy = true;
            }
        }
        if let Some(address) = adding {
            self.adding.insert(address.to_owned());
        }
        Ok(knocks)
    }
}

// A try at the servers under way; the next one at its doors begins when it is dropped.
struct Ticket<'a> {
    tries: &'a Mutex<Tries>,
    knocks: Vec<Knock>,
    adding: Option<String>,
}

// `adding`: the try is for a new mailbox, which takes its address too.
fn begin<'a>(
    tries: &'a Mutex<Tries>,
    account: &Account,
    adding: bool,
    password: &str,
    now: i64,
) -> Result<Ticket<'a>, String> {
    let adding = adding.then(|| account.email.trim().to_lowercase());
    let login = account.username.trim().to_lowercase();
    let knocks = lock(tries).begin(doors(account), &login, adding.as_deref(), password, now)?;
    Ok(Ticket { tries, knocks, adding })
}

impl Ticket<'_> {
    // What a failed check tells the agent; only a password the server judged counts, at the server that judged it.
    fn failed(&self, work: Work, proto: &str, error: &Error, now: i64) -> String {
        let nothing = work.nothing();
        match error.kind() {
            ErrorKind::Certificate => work.untrusted(),
            // These two say the server offers no login method Depesha speaks: no password was judged.
            ErrorKind::Auth if !matches!(error, Error::AuthMechanism(_) | Error::HttpAuth(_)) => {
                let named = self.knocks.iter().any(|k| k.proto == proto);
                let mut tries = lock(self.tries);
                // IMAP and SMTP on one host: one refusal there.
                let mut hosts = HashSet::new();
                for knock in self.knocks.iter().filter(|k| !named || k.proto == proto) {
                    if let Some(tried) = tries.by_door.get_mut(&knock.door) {
                        tried.refused.insert(knock.digest);
                        tried.times.push(now);
                    }
                    if hosts.insert(&knock.door.0) {
                        tries.by_host.entry(knock.door.0.clone()).or_default().push(now);
                    }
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
        let mut tries = lock(self.tries);
        for knock in &self.knocks {
            if let Some(tried) = tries.by_door.get_mut(&knock.door) {
                tried.busy = false;
            }
        }
        if let Some(address) = &self.adding {
            tries.adding.remove(address);
        }
    }
}

fn encrypted<'a>(servers: impl IntoIterator<Item = &'a ServerConfig>) -> Result<(), String> {
    if servers.into_iter().any(|s| s.security == Security::Plain) {
        return Err(UNENCRYPTED.to_owned());
    }
    Ok(())
}

// Made without a network call: Depesha does not search for an Exchange server with a password on an agent's behalf,
// since the search sends it to several places and hides their refusals.
fn exchange_url(server: &str, name: &str, work: Work) -> Result<String, String> {
    let url = ews::url_from_server(server).ok_or_else(|| {
        format!(
            "{name} must be a host name or a URL, like mail.example.org. {}",
            work.nothing()
        )
    })?;
    if !url.starts_with("https://") {
        return Err(UNENCRYPTED.to_owned());
    }
    Ok(url)
}

// Microsoft lets its IMAP in only after a sign-in through the browser, for personal mailboxes and Microsoft 365 alike.
fn microsoft(imap: &ServerConfig) -> bool {
    imap.host
        .eq_ignore_ascii_case(&OAuthProvider::Microsoft.servers().0.host)
}

fn browser(domain: &str) -> String {
    format!("{domain} signs in through the browser. Ask the person to add the mailbox in Depesha.")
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

// The new mailbox with its servers: as the agent gave them, or found by the address as the window finds them. No
// password reaches a server here.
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
                    "Could not find the servers for {domain}. Give imap and smtp, or exchange with server."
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
            let url = exchange_url(server, "exchange.server", Work::Add)?;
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
        return Err(work.no_right());
    }
    if !member(desk, client) {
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
    let account = located(desk, &new, &domain).await?;
    let password = new.password.reveal();
    let ticket = begin(tries, &account, true, password, now)?;
    let creds = Credentials::new(account.username.clone(), password);
    if let Err((proto, error)) = desk.check(&account, &creds).await {
        return Err(ticket.failed(work, proto, &error, now));
    }
    if !member(desk, client) {
        return Err(REVOKED.to_owned());
    }
    if taken(desk, email) {
        return Err(format!("{email} is already in Depesha."));
    }
    let saved = desk.save_new(account, password.to_owned()).await.map_err(|e| {
        tracing::debug!(kind = e.kind.as_str(), "mcp: the new mailbox was not saved");
        format!("The mailbox could not be saved. {nothing}")
    })?;
    drop(ticket);
    let joined = desk.join(client, &saved.id);
    if let Err(e) = &joined {
        tracing::debug!(
            kind = e.kind.as_str(),
            "mcp: the new mailbox was not given to the agent"
        );
    }
    let note = SetNote::MailboxAdded {
        mailbox: visible::line(&saved.email),
    };
    desk.tell(event(&note, &client.client_name, None));
    Ok(MailboxAdded {
        account_id: saved.id,
        exchange: saved.ews.is_some(),
        address: saved.email,
        given: joined.is_ok(),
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

fn same_server(a: &ServerConfig, b: &ServerConfig) -> bool {
    a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port && a.security == b.security
}

// The saved password goes only to the servers it was saved for.
fn same_servers(a: &Account, b: &Account) -> bool {
    same_server(&a.imap, &b.imap)
        && same_server(&a.smtp, &b.smtp)
        && a.ews.as_ref().map(|e| &e.url) == b.ews.as_ref().map(|e| &e.url)
}

fn server_line(server: &ServerConfig) -> String {
    let security = match server.security {
        Security::Tls => "tls",
        Security::StartTls => "starttls",
        Security::Plain => "plain",
    };
    visible::line(&format!("{}:{} {security}", server.host, server.port))
}

// What the question shows of a new sign-in.
fn changes(was: &Account, next: &Account, password: bool) -> Vec<ChangeShown> {
    let url = |a: &Account| a.ews.as_ref().map(|e| visible::line(&e.url)).unwrap_or_default();
    let mut changes = Vec::new();
    let mut put = |what, before, after| changes.push(ChangeShown { what, before, after });
    if !same_server(&was.imap, &next.imap) {
        put(SignInPart::Imap, server_line(&was.imap), server_line(&next.imap));
    }
    if !same_server(&was.smtp, &next.smtp) {
        put(SignInPart::Smtp, server_line(&was.smtp), server_line(&next.smtp));
    }
    if url(was) != url(next) {
        put(SignInPart::Exchange, url(was), url(next));
    }
    if was.username != next.username {
        put(
            SignInPart::Username,
            visible::line(&was.username),
            visible::line(&next.username),
        );
    }
    if password {
        put(SignInPart::Password, String::new(), String::new());
    }
    changes
}

fn changed_meanwhile(address: &str) -> String {
    format!("The sign-in of {address} changed meanwhile. {}", Work::Change.nothing())
}

// The mailbox with the sign-in the agent asked for; nothing reaches a server here.
fn wanted(stored: &Account, change: &SignInChange) -> Result<Account, String> {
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
    if let (Some(server), Some(ews)) = (&change.exchange_server, &mut next.ews) {
        let url = exchange_url(server, "exchange_server", Work::Change)?;
        if url != ews.url {
            *ews = EwsConfig {
                url,
                trusted_cert: None,
            };
        }
    }
    Ok(next)
}

// The mailbox as it was and as the agent wants it, once its server let the new sign-in in.
async fn checked(
    desk: &impl Desk,
    tries: &Mutex<Tries>,
    client: &Grant,
    change: &SignInChange,
    now: i64,
) -> Result<(Account, Account), String> {
    let work = Work::Change;
    let nothing = work.nothing();
    if !client.may(Right::Mailboxes) {
        return Err(work.no_right());
    }
    if !client.accounts.contains(&change.account_id) {
        return Err(NO_MAILBOX.to_owned());
    }
    if !member(desk, client) {
        return Err(REVOKED.to_owned());
    }
    let stored = desk
        .accounts()
        .into_iter()
        .find(|a| a.id == change.account_id)
        .ok_or_else(|| NO_MAILBOX.to_owned())?;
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
    let next = wanted(&stored, change)?;
    let password = match &change.password {
        Some(given) => given.reveal().to_owned(),
        None if !same_servers(&stored, &next) => {
            return Err(format!(
                "Give password: a new server gets the password from you, not the saved one. {nothing}"
            ));
        }
        // The server would judge the person's password for a login the agent chose.
        None if next.username != stored.username => {
            return Err(format!(
                "Give password: a new login gets the password from you, not the saved one. {nothing}"
            ));
        }
        None => match desk.saved_password(&stored.id).await {
            Ok(Some(saved)) => saved,
            Ok(None) => return Err(format!("{address} has no saved password: give password. {nothing}")),
            Err(e) => {
                tracing::debug!(kind = e.kind.as_str(), "mcp: the keyring was not read");
                return Err(format!("The keyring could not be read. {nothing}"));
            }
        },
    };
    let ticket = begin(tries, &next, false, &password, now)?;
    let creds = Credentials::new(next.username.clone(), password.as_str());
    if let Err((proto, error)) = desk.check(&next, &creds).await {
        return Err(ticket.failed(work, proto, &error, now));
    }
    Ok((stored, next))
}

// The client as the config has it now still holds the right and the mailbox.
fn held(desk: &impl Desk, client: &Grant, account_id: &str) -> Result<(), String> {
    let now = desk.grant(&client.client_id).ok_or_else(|| REVOKED.to_owned())?;
    if !now.may(Right::Mailboxes) {
        return Err(Work::Change.no_right());
    }
    if !now.accounts.iter().any(|a| a == account_id) {
        return Err(NO_MAILBOX.to_owned());
    }
    Ok(())
}

// The login of `next` with the addresses as `save_login` keeps them: Exchange names them for one login.
fn login_onto(account: &mut Account, next: &Account) {
    let same_login = account.username == next.username && account.ews == next.ews;
    if next.ews.is_none() || !same_login {
        account.addresses.clear();
    }
    account.username.clone_from(&next.username);
    account.imap = next.imap.clone();
    account.smtp = next.smtp.clone();
    account.ews = next.ews.clone();
}

// Onto the mailbox as the config has it now, only while its sign-in is still `was`: the person's own changes
// meanwhile stay, and a mailbox removed meanwhile is not brought back.
fn put_login(desk: &impl Desk, was: &Account, next: &Account, address: &str) -> Result<Account, String> {
    let mut fits = false;
    let saved = desk.patch(&was.id, |now| {
        fits = same_sign_in(now, was);
        if fits {
            login_onto(now, next);
        }
    });
    match saved {
        Ok(account) if fits => Ok(account),
        Ok(_) => Err(changed_meanwhile(address)),
        Err(e) if e.kind == ErrorKind::NotFound => Err(NO_MAILBOX.to_owned()),
        Err(e) => {
            tracing::debug!(kind = e.kind.as_str(), "mcp: the sign-in was not saved");
            Err(format!("The mailbox could not be saved. {}", Work::Change.nothing()))
        }
    }
}

// The mailbox as the config has it now still signs in as `was`.
fn fits(desk: &impl Desk, was: &Account, address: &str) -> Result<(), String> {
    match desk.accounts().into_iter().find(|a| a.id == was.id) {
        None => Err(NO_MAILBOX.to_owned()),
        Some(now) if !same_sign_in(&now, was) => Err(changed_meanwhile(address)),
        Some(_) => Ok(()),
    }
}

// The password first, then the login: the person's saved password never stands beside servers the agent named, not
// even while the keyring waits to be unlocked.
async fn store(
    desk: &impl Desk,
    was: &Account,
    next: &Account,
    password: Option<&str>,
    address: &str,
) -> Result<(), String> {
    let nothing = Work::Change.nothing();
    match password {
        None => {
            put_login(desk, was, next, address)?;
        }
        Some(password) => {
            fits(desk, was, address)?;
            let old = desk.saved_password(&was.id).await.map_err(|e| {
                tracing::debug!(kind = e.kind.as_str(), "mcp: the keyring was not read");
                format!("The keyring could not be read. {nothing}")
            })?;
            desk.set_password(&was.id, password.to_owned()).await.map_err(|e| {
                tracing::debug!(kind = e.kind.as_str(), "mcp: the keyring did not take the password");
                format!("The password could not be saved. {nothing}")
            })?;
            // A removal that ran while the keyring waited deleted the password before this one landed.
            if let Err(why) = put_login(desk, was, next, address) {
                put_back(desk, &was.id, password, old).await;
                return Err(why);
            }
        }
    }
    if let Some(now) = desk.accounts().into_iter().find(|a| a.id == was.id) {
        desk.restart(now);
    }
    Ok(())
}

// The keyring as it was before `given`, or empty for a mailbox gone. Only while it still holds `given`: a password the
// person saved after it stays.
async fn put_back(desk: &impl Desk, account_id: &str, given: &str, old: Option<String>) {
    match desk.saved_password(account_id).await {
        Ok(Some(now)) if now == given => {}
        Ok(_) => return,
        Err(e) => tracing::debug!(kind = e.kind.as_str(), "mcp: the keyring was not read again"),
    }
    let gone = !desk.accounts().iter().any(|a| a.id == account_id);
    let back = match old {
        Some(old) if !gone => desk.set_password(account_id, old).await,
        _ => desk.forget_password(account_id).await,
    };
    if let Err(e) = back {
        tracing::debug!(kind = e.kind.as_str(), "mcp: the old password was not put back");
    }
}

// Saves only the sign-in onto the mailbox as it is then, and answers whether the person was asked.
pub(super) async fn sign_in(
    desk: &impl Desk,
    tries: &Mutex<Tries>,
    client: &Grant,
    change: SignInChange,
    now: i64,
    cancelled: &CancellationToken,
) -> Result<bool, NotDone> {
    let (stored, next) = checked(desk, tries, client, &change, now).await?;
    let address = visible::line(&stored.email);
    let typed = change.password.as_ref().map(|p| p.reveal());
    let asks = !same_servers(&stored, &next);
    if asks {
        let what = Question::ChangeSignIn {
            account_id: stored.id.clone(),
            email: address.clone(),
            changes: changes(&stored, &next, typed.is_some()),
        };
        match desk.ask(client, what, cancelled).await {
            Ok(Answer::Allowed) => {}
            Ok(Answer::Declined) => return Err(NotDone::Declined),
            Ok(Answer::Unanswered) => return Err(NotDone::Unanswered),
            Err(why) => return Err(NotDone::Refused(why.to_owned())),
        }
    }
    // The person may have revoked the client or taken the mailbox from it while the check or the question ran.
    let saved = async {
        held(desk, client, &stored.id)?;
        store(desk, &stored, &next, typed, &address).await
    }
    .await;
    if let Err(why) = saved {
        // A yes that came to nothing is shown, as for letters; a revoke is the person's own doing.
        if asks && fits(desk, &stored, &address).is_err() {
            desk.unmade(client, &address);
        } else if asks && held(desk, client, &stored.id).is_ok() {
            // The mailbox and the grant are as the person left them: Depesha failed at what they allowed.
            desk.error(tr!(
                "Could not change how {address} signs in",
                "Не удалось изменить вход в ящик {address}"
            ));
        }
        return Err(why.into());
    }
    let note = SetNote::MailboxSignIn {
        mailbox: address,
        fields: change.fields(),
    };
    desk.tell(event(&note, &client.client_name, None));
    Ok(asks)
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

// `cancelled` withdraws only the question.
pub(super) async fn change_sign_in(
    app: AppHandle,
    client: Grant,
    change: SignInChange,
    cancelled: CancellationToken,
) -> Result<bool, NotDone> {
    tauri::async_runtime::spawn(async move {
        let live = Live(app_state(&app)?);
        let now = chrono::Utc::now().timestamp();
        sign_in(&live, &live.0.mcp.tries, &client, change, now, &cancelled).await
    })
    .await
    .map_err(|_| NotDone::Refused(INTERRUPTED.to_owned()))?
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use depesha_core::tls::CertProblem;
    use depesha_mcp::Password;
    use tokio::sync::Notify;

    use super::*;
    use crate::lang::{self, Lang};

    const NOW: i64 = 1_797_066_000;
    const SECRET: &str = "Tr0ub4dor-&3-sample";
    const WRONG_LOGIN: &str =
        "The server did not accept the login. Nothing was added. Do not try the same password again: ask the person.";
    const NOT_CHANGED: &str = "The server did not accept the login. Nothing was changed. Do not try the same password \
                               again: ask the person.";

    type Meanwhile = Box<dyn Fn(&Fake) + Send + Sync>;

    #[derive(Default)]
    struct Fake {
        accounts: Mutex<Vec<Account>>,
        revoked: AtomicBool,
        // The client as the config has it; `agent()` while `None`.
        grant: Mutex<Option<Grant>>,
        found: Detection,
        // The answers of the checks in turn; none left lets the login in.
        answers: Mutex<VecDeque<Result<(), (&'static str, Error)>>>,
        // Each check with the password it carried.
        checks: Mutex<Vec<(Account, String)>>,
        // A check waits for it before its answer.
        hold: Option<Notify>,
        // What the person does while a check runs, while the question waits, and once the keyring took a password.
        in_check: Option<Meanwhile>,
        in_question: Option<Meanwhile>,
        in_keyring: Mutex<Option<Meanwhile>>,
        // The password the keyring holds for the mailbox.
        secret: Mutex<Option<String>>,
        keyring_reads: AtomicUsize,
        keyring_fails: bool,
        patch_fails: bool,
        // The person's answer; a yes while `None`.
        answer: Option<Answer>,
        asked: Mutex<Vec<Question>>,
        saves: Mutex<Vec<(Account, String)>>,
        // What the keyring was given: the mailbox, the password.
        keyring: Mutex<Vec<(String, String)>>,
        // The keyring's and the config's work and the restarts, in their order.
        steps: Mutex<Vec<&'static str>>,
        restarts: Mutex<Vec<Account>>,
        join_fails: bool,
        joins: Mutex<Vec<(String, String)>>,
        told: Mutex<Vec<Value>>,
        unmade: Mutex<Vec<String>>,
        errors: Mutex<Vec<String>>,
    }

    impl Desk for Fake {
        fn accounts(&self) -> Vec<Account> {
            self.accounts.lock().unwrap().clone()
        }

        fn grant(&self, _: &str) -> Option<Grant> {
            if self.revoked.load(Ordering::SeqCst) {
                return None;
            }
            Some(self.grant.lock().unwrap().clone().unwrap_or_else(agent))
        }

        async fn detect(&self, _: &str) -> Detection {
            self.found.clone()
        }

        async fn check(&self, account: &Account, creds: &Credentials) -> Result<(), (&'static str, Error)> {
            self.checks
                .lock()
                .unwrap()
                .push((account.clone(), creds.password().to_owned()));
            if let Some(meanwhile) = &self.in_check {
                meanwhile(self);
            }
            if let Some(hold) = &self.hold {
                hold.notified().await;
            }
            self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
        }

        async fn saved_password(&self, _: &str) -> CmdResult<Option<String>> {
            self.keyring_reads.fetch_add(1, Ordering::SeqCst);
            self.steps.lock().unwrap().push("read");
            Ok(self.secret.lock().unwrap().clone())
        }

        async fn save_new(&self, mut account: Account, password: String) -> CmdResult<Account> {
            account.id = "new-1".into();
            self.saves.lock().unwrap().push((account.clone(), password));
            self.accounts.lock().unwrap().push(account.clone());
            Ok(account)
        }

        fn join(&self, client: &Grant, account_id: &str) -> CmdResult<()> {
            if self.join_fails {
                return Err(CmdError::new(ErrorKind::NotFound, "the connection is gone"));
            }
            self.joins
                .lock()
                .unwrap()
                .push((client.client_id.clone(), account_id.to_owned()));
            Ok(())
        }

        async fn ask(&self, _: &Grant, what: Question, _: &CancellationToken) -> Result<Answer, &'static str> {
            self.asked.lock().unwrap().push(what);
            if let Some(meanwhile) = &self.in_question {
                meanwhile(self);
            }
            Ok(self.answer.unwrap_or(Answer::Allowed))
        }

        fn patch(&self, account_id: &str, change: impl FnOnce(&mut Account)) -> CmdResult<Account> {
            self.steps.lock().unwrap().push("config");
            if self.patch_fails {
                return Err(CmdError::new(ErrorKind::Other, "the disk is full"));
            }
            let mut accounts = self.accounts.lock().unwrap();
            let account = accounts
                .iter_mut()
                .find(|a| a.id == account_id)
                .ok_or_else(|| CmdError::new(ErrorKind::NotFound, "account not found"))?;
            change(account);
            Ok(account.clone())
        }

        async fn set_password(&self, account_id: &str, password: String) -> CmdResult<()> {
            if self.keyring_fails {
                return Err(CmdError::new(ErrorKind::Other, "the keyring is locked"));
            }
            self.steps.lock().unwrap().push("keyring");
            self.keyring
                .lock()
                .unwrap()
                .push((account_id.to_owned(), password.clone()));
            *self.secret.lock().unwrap() = Some(password);
            let meanwhile = self.in_keyring.lock().unwrap().take();
            if let Some(meanwhile) = meanwhile {
                meanwhile(self);
            }
            Ok(())
        }

        async fn forget_password(&self, _: &str) -> CmdResult<()> {
            self.steps.lock().unwrap().push("forget");
            *self.secret.lock().unwrap() = None;
            Ok(())
        }

        fn restart(&self, account: Account) {
            self.steps.lock().unwrap().push("restart");
            self.restarts.lock().unwrap().push(account);
        }

        fn tell(&self, set: Value) {
            self.told.lock().unwrap().push(set);
        }

        fn unmade(&self, _: &Grant, email: &str) {
            self.unmade.lock().unwrap().push(email.to_owned());
        }

        fn error(&self, message: String) {
            self.errors.lock().unwrap().push(message);
        }
    }

    impl Fake {
        fn with(account: Account) -> Self {
            let fake = Self::default();
            fake.accounts.lock().unwrap().push(account);
            fake
        }

        // The mailbox with "kept" in the keyring.
        fn kept(account: Account) -> Self {
            let fake = Self::with(account);
            *fake.secret.lock().unwrap() = Some("kept".into());
            fake
        }

        fn secret(&self) -> Option<String> {
            self.secret.lock().unwrap().clone()
        }

        fn checked(&self) -> usize {
            self.checks.lock().unwrap().len()
        }

        fn refuse(&self, error: Error) {
            self.refuse_at("IMAP", error);
        }

        fn refuse_at(&self, proto: &'static str, error: Error) {
            self.answers.lock().unwrap().push_back(Err((proto, error)));
        }

        fn stored(&self, id: &str) -> Option<Account> {
            self.accounts().into_iter().find(|a| a.id == id)
        }

        fn nothing_saved(&self) {
            assert!(self.keyring.lock().unwrap().is_empty());
            assert!(self.restarts.lock().unwrap().is_empty());
            assert!(self.told.lock().unwrap().is_empty());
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

    fn exchange(id: &str, email: &str) -> Account {
        let mut account = mailbox(id, email);
        account.imap = ServerConfig::new("", 993, Security::Tls);
        account.smtp = ServerConfig::new("", 587, Security::StartTls);
        account.ews = Some(EwsConfig {
            url: "https://mail.x.test/EWS/Exchange.asmx".into(),
            trusted_cert: Some("ef56".into()),
        });
        account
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

    fn logging_in(email: &str, login: &str, password: &str, imap: &str, smtp: &str) -> NewMailbox {
        NewMailbox {
            username: Some(login.into()),
            servers: NewServers::Given {
                imap: ServerConfig::new(imap, 993, Security::Tls),
                smtp: ServerConfig::new(smtp, 465, Security::Tls),
            },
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

    fn refused(why: &str) -> Result<bool, NotDone> {
        Err(NotDone::Refused(why.to_owned()))
    }

    async fn signed(fake: &Fake, tries: &Mutex<Tries>, change: SignInChange, at: i64) -> Result<bool, NotDone> {
        sign_in(fake, tries, &agent(), change, at, &CancellationToken::new()).await
    }

    fn shown(what: SignInPart, before: &str, after: &str) -> ChangeShown {
        ChangeShown {
            what,
            before: before.into(),
            after: after.into(),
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
        let fake = Fake::with(mailbox("a", "a@x.test"));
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
            revoked: AtomicBool::new(true),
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
                Err("This password was already refused for new@x.test on imap.x.test. Ask the person.".to_owned())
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
            "Too many refused logins for new@x.test on imap.x.test. Try again after {} or ask the person.",
            clock(NOW + HOUR)
        );
        let said = add(&fake, &tries, &agent(), given("new@x.test", "p4"), NOW + 180).await;
        assert_eq!(said, Err(too_many.clone()));
        fake.accounts.lock().unwrap().push(mailbox("a", "new@x.test"));
        let mut other = agent();
        other.client_id = "c2".into();
        let change = signing(Some("p5"));
        let said = sign_in(&fake, &tries, &other, change, NOW + 200, &CancellationToken::new()).await;
        assert_eq!(said, refused(&too_many));
        assert_eq!(fake.checked(), 3);

        let said = signed(&fake, &tries, signing(Some("p4")), NOW + HOUR).await;
        assert_eq!(said, Ok(false));
        assert_eq!(fake.checked(), 4);
    }

    #[tokio::test]
    async fn three_refused_logins_on_a_server_block_a_fourth_through_any_address() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        for (n, email) in ["a1@x.test", "a2@x.test", "a3@y.test"].into_iter().enumerate() {
            fake.refuse(Error::Auth("NO [AUTHENTICATIONFAILED]".into()));
            let new = logging_in(email, "boss", &format!("p{n}"), "imap.corp", &format!("smtp{n}.corp"));
            assert_eq!(
                add(&fake, &tries, &agent(), new, NOW).await,
                Err(WRONG_LOGIN.to_owned())
            );
        }
        let new = logging_in("a4@z.test", "Boss", "p4", "IMAP.corp", "smtp.z.test");
        let said = add(&fake, &tries, &agent(), new, NOW + 60).await;
        assert_eq!(
            said,
            Err(format!(
                "Too many refused logins for boss on imap.corp. Try again after {} or ask the person.",
                clock(NOW + HOUR)
            ))
        );
        let new = logging_in("a4@z.test", "chief", "p4", "imap.corp", "smtp.z.test");
        assert!(add(&fake, &tries, &agent(), new, NOW + 60).await.is_ok());
        assert_eq!(fake.checked(), 4);
    }

    #[tokio::test]
    async fn a_login_counts_as_one_account_however_it_is_written() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        let written = [
            ("boss", "imap.corp"),
            ("CORP\\boss", "imap.corp."),
            ("boss@corp.example", "IMAP.corp"),
        ];
        for (n, (login, imap)) in written.into_iter().enumerate() {
            fake.refuse(Error::Auth("NO [AUTHENTICATIONFAILED]".into()));
            let new = logging_in(
                &format!("a{n}@x.test"),
                login,
                &format!("p{n}"),
                imap,
                &format!("smtp{n}.corp"),
            );
            assert_eq!(
                add(&fake, &tries, &agent(), new, NOW).await,
                Err(WRONG_LOGIN.to_owned())
            );
        }
        let new = logging_in("a4@x.test", "Corp\\Boss", "p4", "imap.corp", "smtp4.corp");
        assert_eq!(
            add(&fake, &tries, &agent(), new, NOW + 60).await,
            Err(format!(
                "Too many refused logins for corp\\boss on imap.corp. Try again after {} or ask the person.",
                clock(NOW + HOUR)
            ))
        );
        assert_eq!(fake.checked(), 3);
    }

    #[tokio::test]
    async fn five_refused_logins_on_a_server_block_a_sixth_login_there() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        for n in 1..=5_i64 {
            fake.refuse(Error::Auth("535 no".into()));
            let new = logging_in(
                &format!("a{n}@x.test"),
                &format!("user{n}"),
                SECRET,
                "imap.corp",
                "smtp.corp",
            );
            assert_eq!(
                add(&fake, &tries, &agent(), new, NOW + n).await,
                Err(WRONG_LOGIN.to_owned())
            );
        }
        let sixth = |email: &str, imap: &str| logging_in(email, "user6", SECRET, imap, "smtp.corp");
        assert_eq!(
            add(&fake, &tries, &agent(), sixth("a6@x.test", "imap.corp."), NOW + 60).await,
            Err(format!(
                "Too many refused logins on imap.corp. Try again after {} or ask the person.",
                clock(NOW + 1 + HOUR)
            ))
        );
        assert_eq!(fake.checked(), 5);
        let elsewhere = add(&fake, &tries, &agent(), sixth("a7@x.test", "imap2.corp"), NOW + 60).await;
        assert!(elsewhere.is_ok(), "{elsewhere:?}");
        let later = add(&fake, &tries, &agent(), sixth("a8@x.test", "imap.corp"), NOW + 1 + HOUR).await;
        assert!(later.is_ok(), "{later:?}");
    }

    #[tokio::test]
    async fn a_password_refused_for_one_login_is_still_tried_for_another() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        fake.refuse(Error::Auth("535 no".into()));
        let new = || logging_in("one@x.test", "a", SECRET, "imap.x.test", "smtp.x.test");
        assert_eq!(
            add(&fake, &tries, &agent(), new(), NOW).await,
            Err(WRONG_LOGIN.to_owned())
        );
        assert_eq!(
            add(&fake, &tries, &agent(), new(), NOW).await,
            Err("This password was already refused for a on imap.x.test. Ask the person.".to_owned())
        );
        let other = logging_in("one@x.test", "b", SECRET, "imap.x.test", "smtp.x.test");
        assert!(add(&fake, &tries, &agent(), other, NOW).await.is_ok());
        assert_eq!(fake.checked(), 2);
    }

    #[tokio::test]
    async fn a_password_refused_for_one_domain_is_still_tried_for_another_but_counted_for_one_account() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        let new =
            |login: &str, password: &str| logging_in("one@x.test", login, password, "imap.host.test", "smtp.host.test");
        fake.refuse(Error::Auth("535 no".into()));
        assert_eq!(
            add(&fake, &tries, &agent(), new("john@company.com", SECRET), NOW).await,
            Err(WRONG_LOGIN.to_owned())
        );
        assert_eq!(
            add(&fake, &tries, &agent(), new(" John@Company.COM", SECRET), NOW).await,
            Err("This password was already refused for john@company.com on imap.host.test. Ask the person.".to_owned())
        );
        for login in ["john@gmail.com", "HOST\\john"] {
            fake.refuse(Error::Auth("535 no".into()));
            assert_eq!(
                add(&fake, &tries, &agent(), new(login, SECRET), NOW + 60).await,
                Err(WRONG_LOGIN.to_owned()),
                "{login}"
            );
        }
        assert_eq!(fake.checked(), 3);
        assert_eq!(
            add(&fake, &tries, &agent(), new("john", "other"), NOW + 120).await,
            Err(format!(
                "Too many refused logins for john on imap.host.test. Try again after {} or ask the person.",
                clock(NOW + HOUR)
            ))
        );
        assert_eq!(fake.checked(), 3);
    }

    #[tokio::test]
    async fn a_refusal_of_smtp_after_imap_let_in_marks_only_the_smtp_server() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        fake.refuse_at("SMTP", Error::Auth("535 5.7.8 rejected".into()));
        let new = |imap: &str, smtp: &str| logging_in("new@x.test", "ivan", SECRET, imap, smtp);
        assert_eq!(
            add(&fake, &tries, &agent(), new("imap.x.test", "smtp.x.test"), NOW).await,
            Err(WRONG_LOGIN.to_owned())
        );
        assert_eq!(
            add(&fake, &tries, &agent(), new("imap2.x.test", "smtp.x.test"), NOW).await,
            Err("This password was already refused for ivan on smtp.x.test. Ask the person.".to_owned())
        );
        let said = add(&fake, &tries, &agent(), new("imap.x.test", "smtp2.x.test"), NOW).await;
        assert!(said.is_ok(), "{said:?}");
        assert_eq!(fake.checked(), 2);
    }

    #[tokio::test]
    async fn a_login_while_another_one_on_its_server_is_under_way_is_refused() {
        let fake = Fake {
            hold: Some(Notify::new()),
            ..Fake::default()
        };
        let tries = Mutex::new(Tries::default());
        let first = logging_in("one@x.test", "boss", SECRET, "imap.x.test", "smtp.x.test");
        let second = logging_in("two@x.test", "Boss", "other", "IMAP.x.test", "smtp2.x.test");
        let client = agent();
        let (first, second) = tokio::join!(add(&fake, &tries, &client, first, NOW), async {
            while fake.checked() == 0 {
                tokio::task::yield_now().await;
            }
            let said = add(&fake, &tries, &client, second, NOW).await;
            if let Some(hold) = &fake.hold {
                hold.notify_one();
            }
            said
        });
        assert_eq!(
            second,
            Err("Depesha is already trying a login for boss on imap.x.test. Try again in a minute.".to_owned())
        );
        assert!(first.is_ok(), "{first:?}");
        assert_eq!(fake.checked(), 1);
        let again = logging_in("two@x.test", "boss", "other", "imap.x.test", "smtp2.x.test");
        if let Some(hold) = &fake.hold {
            hold.notify_one();
        }
        assert!(add(&fake, &tries, &agent(), again, NOW).await.is_ok());
    }

    #[test]
    fn an_address_being_added_is_not_added_twice_at_once() {
        let mut tries = Tries::default();
        let door = |host: &str| vec![("IMAP", (host.to_owned(), "ivan".to_owned()))];
        let first = tries.begin(door("imap.x.test"), "ivan", Some("new@x.test"), SECRET, NOW);
        assert!(first.is_ok());
        assert_eq!(
            tries
                .begin(door("imap.y.test"), "ivan", Some("new@x.test"), SECRET, NOW)
                .err(),
            Some("Depesha is already adding new@x.test. Try again in a minute.".to_owned())
        );
        let tries = Mutex::new(tries);
        let ticket = Ticket {
            tries: &tries,
            knocks: first.unwrap(),
            adding: Some("new@x.test".into()),
        };
        drop(ticket);
        assert!(
            lock(&tries)
                .begin(door("imap.x.test"), "ivan", Some("new@x.test"), SECRET, NOW)
                .is_ok()
        );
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
                given: true,
            }
        );
        let (account, password) = fake.saves.lock().unwrap().pop().unwrap();
        assert_eq!(password, SECRET);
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
    }

    #[tokio::test]
    async fn a_mailbox_added_but_not_given_to_the_client_is_added_all_the_same() {
        let fake = Fake {
            join_fails: true,
            ..Fake::default()
        };
        let tries = Mutex::new(Tries::default());
        let added = add(&fake, &tries, &agent(), given("new@x.test", SECRET), NOW).await;
        assert_eq!(added.map(|a| (a.account_id, a.given)), Ok(("new-1".to_owned(), false)));
        assert_eq!(
            *fake.told.lock().unwrap(),
            [json!({ "what": "mailbox_added", "mailbox": "new@x.test", "action": null, "client": "Agent" })]
        );
    }

    #[tokio::test]
    async fn an_exchange_mailbox_is_checked_at_the_server_given_and_nowhere_else() {
        let fake = Fake::default();
        let tries = Mutex::new(Tries::default());
        let mut new = found("ex@x.test", SECRET);
        for (server, refusal) in [
            ("http://localhost:8080", UNENCRYPTED),
            (
                "ftp://mail.x.test",
                "exchange.server must be a host name or a URL, like mail.example.org. Nothing was added.",
            ),
        ] {
            new.servers = NewServers::Exchange { server: server.into() };
            let said = add(&fake, &tries, &agent(), new.clone(), NOW).await;
            assert_eq!(said, Err(refusal.to_owned()), "{server}");
        }
        assert_eq!(fake.checked(), 0);

        new.servers = NewServers::Exchange {
            server: "mail.x.test".into(),
        };
        let added = add(&fake, &tries, &agent(), new, NOW).await.unwrap();
        assert!(added.exchange);
        let checks = fake.checks.lock().unwrap().clone();
        assert_eq!(checks.len(), 1);
        let ews = checks[0].0.ews.clone().map(|e| e.url);
        assert_eq!(ews.as_deref(), Some("https://mail.x.test/EWS/Exchange.asmx"));
        let (account, _) = fake.saves.lock().unwrap().pop().unwrap();
        assert_eq!(account.ews.map(|e| e.url), ews);
        assert_eq!(account.username, "ex@x.test");
    }

    #[tokio::test]
    async fn servers_not_found_unencrypted_or_only_for_the_browser_are_refused_before_a_login() {
        let tries = Mutex::new(Tries::default());
        let none = Fake::default();
        let said = add(&none, &tries, &agent(), found("new@x.test", SECRET), NOW).await;
        assert_eq!(
            said,
            Err("Could not find the servers for x.test. Give imap and smtp, or exchange with server.".to_owned())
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
        let fake = Fake::with(mailbox("a", "a@x.test"));
        let tries = Mutex::new(Tries::default());
        let mut change = signing(Some(SECRET));
        change.imap = Some(ServerConfig::new("imap.x.test", 993, Security::Tls));
        change.smtp = Some(ServerConfig::new("smtp2.x.test", 587, Security::StartTls));
        fake.refuse(Error::Auth("NO [AUTHENTICATIONFAILED]".into()));
        let said = signed(&fake, &tries, change.clone(), NOW).await;
        assert_eq!(said, refused(NOT_CHANGED));
        assert_eq!(*fake.accounts.lock().unwrap(), [mailbox("a", "a@x.test")]);
        assert!(fake.asked.lock().unwrap().is_empty());
        fake.nothing_saved();

        change.password = Some(Password::new("right"));
        assert_eq!(signed(&fake, &tries, change, NOW).await, Ok(true));
        let account = fake.stored("a").unwrap();
        assert_eq!(account.imap.trusted_cert.as_deref(), Some("ab12"));
        assert_eq!(account.smtp, ServerConfig::new("smtp2.x.test", 587, Security::StartTls));
        assert_eq!(*fake.keyring.lock().unwrap(), [("a".to_owned(), "right".to_owned())]);
        assert_eq!(*fake.restarts.lock().unwrap(), [account]);
        assert_eq!(
            fake.told.lock().unwrap().pop(),
            Some(json!({
                "what": "mailbox_sign_in", "mailbox": "a@x.test", "fields": ["password", "imap", "smtp"],
                "action": null, "client": "Agent"
            }))
        );
    }

    #[tokio::test]
    async fn a_new_login_takes_the_password_from_the_agent_not_the_saved_one() {
        let tries = Mutex::new(Tries::default());
        let fake = Fake::kept(mailbox("a", "a@x.test"));
        let mut change = signing(None);
        change.username = Some("ivan".into());
        assert_eq!(
            signed(&fake, &tries, change.clone(), NOW).await,
            refused("Give password: a new login gets the password from you, not the saved one. Nothing was changed.")
        );
        assert_eq!((fake.keyring_reads.load(Ordering::SeqCst), fake.checked()), (0, 0));
        assert_eq!(fake.stored("a"), Some(mailbox("a", "a@x.test")));

        change.password = Some(Password::new("p-ivan"));
        assert_eq!(signed(&fake, &tries, change, NOW).await, Ok(false));
        assert_eq!(fake.checks.lock().unwrap()[0].1, "p-ivan");
        assert_eq!(fake.stored("a").unwrap().username, "ivan");
        assert_eq!(fake.secret().as_deref(), Some("p-ivan"));
        assert!(fake.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_saved_password_goes_only_to_the_servers_it_was_saved_for() {
        let tries = Mutex::new(Tries::default());
        let give = "Give password: a new server gets the password from you, not the saved one. Nothing was changed.";
        let mut new_smtp = signing(None);
        new_smtp.smtp = Some(ServerConfig::new("smtp.evil.test", 465, Security::Tls));
        let mut new_port = signing(None);
        new_port.imap = Some(ServerConfig::new("imap.x.test", 143, Security::StartTls));
        let mut new_exchange = signing(None);
        new_exchange.exchange_server = Some("mail.evil.test".into());
        for (account, change) in [
            (mailbox("a", "a@x.test"), new_smtp),
            (mailbox("a", "a@x.test"), new_port),
            (exchange("a", "a@x.test"), new_exchange),
        ] {
            let fake = Fake::kept(account);
            assert_eq!(signed(&fake, &tries, change, NOW).await, refused(give));
            assert_eq!(fake.keyring_reads.load(Ordering::SeqCst), 0);
            assert_eq!(fake.checked(), 0);
        }

        let fake = Fake::kept(exchange("a", "a@x.test"));
        let mut same = signing(None);
        same.exchange_server = Some("MAIL.x.test".into());
        same.username = Some("a@x.test".into());
        assert_eq!(signed(&fake, &tries, same, NOW).await, Ok(false));
        assert_eq!(fake.keyring_reads.load(Ordering::SeqCst), 1);
        assert_eq!(fake.checks.lock().unwrap()[0].1, "kept");
        assert_eq!(fake.stored("a"), Some(exchange("a", "a@x.test")));
        assert_eq!(fake.secret().as_deref(), Some("kept"));
    }

    #[tokio::test]
    async fn a_new_exchange_server_is_an_encrypted_address_checked_without_a_search() {
        let fake = Fake::with(exchange("a", "a@x.test"));
        let tries = Mutex::new(Tries::default());
        let mut plain = signing(Some(SECRET));
        plain.exchange_server = Some("http://localhost:8080/EWS/Exchange.asmx".into());
        assert_eq!(signed(&fake, &tries, plain, NOW).await, refused(UNENCRYPTED));
        assert_eq!(fake.checked(), 0);

        let mut moved = signing(Some(SECRET));
        moved.exchange_server = Some("mail2.x.test".into());
        assert_eq!(signed(&fake, &tries, moved, NOW).await, Ok(true));
        let url = "https://mail2.x.test/EWS/Exchange.asmx";
        let checks = fake.checks.lock().unwrap().clone();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].0.ews.as_ref().map(|e| e.url.as_str()), Some(url));
        assert_eq!(
            fake.stored("a").unwrap().ews,
            Some(EwsConfig {
                url: url.into(),
                trusted_cert: None
            })
        );
        assert_eq!(
            *fake.asked.lock().unwrap(),
            [Question::ChangeSignIn {
                account_id: "a".into(),
                email: "a@x.test".into(),
                changes: vec![
                    shown(SignInPart::Exchange, "https://mail.x.test/EWS/Exchange.asmx", url),
                    shown(SignInPart::Password, "", ""),
                ],
            }]
        );
    }

    #[tokio::test]
    async fn a_new_server_asks_the_person_and_a_no_changes_nothing() {
        let tries = Mutex::new(Tries::default());
        let mut change = signing(Some(SECRET));
        change.imap = Some(ServerConfig::new("imap.y.test", 993, Security::Tls));
        change.smtp = Some(ServerConfig::new("smtp.x.test", 465, Security::Tls));
        change.username = Some("ivan".into());
        for (answer, expected) in [
            (Answer::Declined, NotDone::Declined),
            (Answer::Unanswered, NotDone::Unanswered),
        ] {
            let fake = Fake {
                answer: Some(answer),
                ..Fake::with(mailbox("a", "a@x.test"))
            };
            assert_eq!(signed(&fake, &tries, change.clone(), NOW).await, Err(expected));
            assert_eq!(
                *fake.asked.lock().unwrap(),
                [Question::ChangeSignIn {
                    account_id: "a".into(),
                    email: "a@x.test".into(),
                    changes: vec![
                        shown(SignInPart::Imap, "imap.x.test:993 tls", "imap.y.test:993 tls"),
                        shown(SignInPart::Username, "a@x.test", "ivan"),
                        shown(SignInPart::Password, "", ""),
                    ],
                }]
            );
            assert_eq!(fake.checked(), 1);
            assert_eq!(*fake.accounts.lock().unwrap(), [mailbox("a", "a@x.test")]);
            fake.nothing_saved();
        }
    }

    #[tokio::test]
    async fn a_revoke_a_lost_right_or_mailbox_or_a_changed_sign_in_while_the_person_decides_changes_nothing() {
        let tries = Mutex::new(Tries::default());
        let revoke: Meanwhile = Box::new(|fake| fake.revoked.store(true, Ordering::SeqCst));
        let lose_right: Meanwhile = Box::new(|fake| {
            *fake.grant.lock().unwrap() = Some(Grant {
                rights: vec![Right::Read],
                ..agent()
            });
        });
        let lose_mailbox: Meanwhile = Box::new(|fake| {
            *fake.grant.lock().unwrap() = Some(Grant {
                accounts: Vec::new(),
                ..agent()
            });
        });
        let sign_in_elsewhere: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap()[0].smtp.port = 587);
        let remove: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap().clear());
        let shown: &[&str] = &["a@x.test"];
        for (meanwhile, why, unmade) in [
            (revoke, REVOKED.to_owned(), &[][..]),
            (lose_right, Work::Change.no_right(), &[]),
            (lose_mailbox, NO_MAILBOX.to_owned(), &[]),
            (sign_in_elsewhere, changed_meanwhile("a@x.test"), shown),
            (remove, NO_MAILBOX.to_owned(), shown),
        ] {
            let fake = Fake {
                in_question: Some(meanwhile),
                ..Fake::with(mailbox("a", "a@x.test"))
            };
            let mut change = signing(Some(SECRET));
            change.imap = Some(ServerConfig::new("imap.y.test", 993, Security::Tls));
            assert_eq!(signed(&fake, &tries, change, NOW).await, refused(&why));
            assert_eq!(fake.asked.lock().unwrap().len(), 1);
            assert!(fake.stored("a").is_none_or(|a| a.imap.host == "imap.x.test"));
            assert_eq!(*fake.unmade.lock().unwrap(), unmade, "{why}");
            fake.nothing_saved();
        }
    }

    #[tokio::test]
    async fn a_change_without_a_question_that_comes_to_nothing_tells_the_window_nothing() {
        let tries = Mutex::new(Tries::default());
        let relogin: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap()[0].username = "other".into());
        let fake = Fake {
            in_check: Some(relogin),
            ..Fake::with(mailbox("a", "a@x.test"))
        };
        assert_eq!(
            signed(&fake, &tries, signing(Some(SECRET)), NOW).await,
            refused(&changed_meanwhile("a@x.test"))
        );
        assert!(fake.unmade.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_keyring_takes_the_new_password_before_the_config_names_the_new_servers() {
        let tries = Mutex::new(Tries::default());
        let fake = Fake::kept(mailbox("a", "a@x.test"));
        let mut change = signing(Some(SECRET));
        change.smtp = Some(ServerConfig::new("smtp.y.test", 465, Security::Tls));
        assert_eq!(signed(&fake, &tries, change, NOW).await, Ok(true));
        assert_eq!(*fake.steps.lock().unwrap(), ["read", "keyring", "config", "restart"]);
        assert_eq!(fake.secret().as_deref(), Some(SECRET));
        assert_eq!(fake.stored("a").unwrap().smtp.host, "smtp.y.test");
    }

    #[tokio::test]
    async fn a_sign_in_the_config_does_not_take_puts_the_old_password_back() {
        let tries = Mutex::new(Tries::default());
        let mut change = signing(Some(SECRET));
        change.smtp = Some(ServerConfig::new("smtp.y.test", 465, Security::Tls));
        let relogin: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap()[0].username = "other".into());
        let fake = Fake {
            in_keyring: Mutex::new(Some(relogin)),
            ..Fake::kept(mailbox("a", "a@x.test"))
        };
        assert_eq!(
            signed(&fake, &tries, change.clone(), NOW).await,
            refused(&changed_meanwhile("a@x.test"))
        );
        assert_eq!(fake.secret().as_deref(), Some("kept"));
        assert_eq!(fake.stored("a").unwrap().username, "other");
        assert_eq!(fake.stored("a").unwrap().smtp.host, "smtp.x.test");
        assert!(fake.restarts.lock().unwrap().is_empty() && fake.told.lock().unwrap().is_empty());

        let fake = Fake {
            patch_fails: true,
            ..Fake::with(mailbox("a", "a@x.test"))
        };
        assert_eq!(
            signed(&fake, &tries, change, NOW).await,
            refused("The mailbox could not be saved. Nothing was changed.")
        );
        assert_eq!(fake.secret(), None);
        assert_eq!(fake.stored("a"), Some(mailbox("a", "a@x.test")));
        assert!(fake.restarts.lock().unwrap().is_empty() && fake.unmade.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_password_the_person_saved_after_the_agents_one_stays() {
        let tries = Mutex::new(Tries::default());
        let person: Meanwhile = Box::new(|fake| {
            fake.accounts.lock().unwrap()[0].username = "other".into();
            *fake.secret.lock().unwrap() = Some("person".into());
        });
        let fake = Fake {
            in_keyring: Mutex::new(Some(person)),
            ..Fake::kept(mailbox("a", "a@x.test"))
        };
        let mut change = signing(Some(SECRET));
        change.smtp = Some(ServerConfig::new("smtp.y.test", 465, Security::Tls));
        assert_eq!(
            signed(&fake, &tries, change, NOW).await,
            refused(&changed_meanwhile("a@x.test"))
        );
        assert_eq!(fake.secret().as_deref(), Some("person"));
    }

    #[tokio::test]
    async fn a_mailbox_removed_while_the_keyring_takes_the_password_keeps_no_password() {
        let tries = Mutex::new(Tries::default());
        // The removal took the mailbox out of the config and the keyring before the agent's password landed there.
        let remove: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap().clear());
        let fake = Fake {
            in_keyring: Mutex::new(Some(remove)),
            ..Fake::kept(mailbox("a", "a@x.test"))
        };
        assert_eq!(
            signed(&fake, &tries, signing(Some(SECRET)), NOW).await,
            refused(NO_MAILBOX)
        );
        assert_eq!(fake.secret(), None);
        assert!(fake.restarts.lock().unwrap().is_empty() && fake.told.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_mailbox_removed_or_signed_in_anew_during_the_check_is_left_as_the_person_left_it() {
        let tries = Mutex::new(Tries::default());
        let remove: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap().clear());
        let fake = Fake {
            in_check: Some(remove),
            ..Fake::with(mailbox("a", "a@x.test"))
        };
        assert_eq!(
            signed(&fake, &tries, signing(Some(SECRET)), NOW).await,
            refused(NO_MAILBOX)
        );
        assert!(fake.accounts.lock().unwrap().is_empty());
        fake.nothing_saved();

        let relogin: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap()[0].username = "other".into());
        let fake = Fake {
            in_check: Some(relogin),
            ..Fake::with(mailbox("a", "a@x.test"))
        };
        let mut change = signing(Some("p2"));
        change.username = Some("ivan".into());
        assert_eq!(
            signed(&fake, &tries, change, NOW).await,
            refused("The sign-in of a@x.test changed meanwhile. Nothing was changed.")
        );
        assert_eq!(fake.stored("a").unwrap().username, "other");
        fake.nothing_saved();
    }

    #[tokio::test]
    async fn the_persons_own_change_during_the_check_stays() {
        let tries = Mutex::new(Tries::default());
        let rename: Meanwhile = Box::new(|fake| fake.accounts.lock().unwrap()[0].label = "Work".into());
        let fake = Fake {
            in_check: Some(rename),
            ..Fake::with(mailbox("a", "a@x.test"))
        };
        let mut change = signing(Some(SECRET));
        change.smtp = Some(ServerConfig::new("smtp.x.test", 587, Security::StartTls));
        assert_eq!(signed(&fake, &tries, change, NOW).await, Ok(true));
        let account = fake.stored("a").unwrap();
        assert_eq!(account.label, "Work");
        assert_eq!(account.smtp, ServerConfig::new("smtp.x.test", 587, Security::StartTls));
        assert_eq!(fake.restarts.lock().unwrap()[0].label, "Work");
    }

    #[tokio::test]
    async fn a_yes_the_keyring_or_the_config_does_not_take_is_shown_to_the_person() {
        let tries = Mutex::new(Tries::default());
        let mut change = signing(Some(SECRET));
        change.smtp = Some(ServerConfig::new("smtp.y.test", 465, Security::Tls));
        for (language, shown) in [
            (Lang::Ru, "Не удалось изменить вход в ящик a@x.test"),
            (Lang::En, "Could not change how a@x.test signs in"),
        ] {
            lang::pin(language);
            let keyring = Fake {
                keyring_fails: true,
                ..Fake::with(mailbox("a", "a@x\u{202E}.test"))
            };
            let config = Fake {
                patch_fails: true,
                ..Fake::with(mailbox("a", "a@x.test"))
            };
            for (fake, why) in [
                (keyring, "The password could not be saved. Nothing was changed."),
                (config, "The mailbox could not be saved. Nothing was changed."),
            ] {
                assert_eq!(signed(&fake, &tries, change.clone(), NOW).await, refused(why));
                assert_eq!(fake.asked.lock().unwrap().len(), 1, "{why}");
                assert_eq!(*fake.errors.lock().unwrap(), [shown], "{why}");
                assert!(fake.unmade.lock().unwrap().is_empty(), "{why}");
            }
        }

        // Without a question the person allowed nothing: the agent alone hears of it.
        let fake = Fake {
            keyring_fails: true,
            ..Fake::with(mailbox("a", "a@x.test"))
        };
        assert_eq!(
            signed(&fake, &tries, signing(Some(SECRET)), NOW).await,
            refused("The password could not be saved. Nothing was changed.")
        );
        assert!(fake.asked.lock().unwrap().is_empty() && fake.errors.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_password_the_keyring_does_not_take_leaves_the_old_sign_in() {
        let tries = Mutex::new(Tries::default());
        let mut was = exchange("a", "a@x.test");
        was.addresses = vec!["boss@x.test".into()];
        let fake = Fake {
            keyring_fails: true,
            ..Fake::with(was.clone())
        };
        let mut change = signing(Some(SECRET));
        change.username = Some("ivan".into());
        assert_eq!(
            signed(&fake, &tries, change, NOW).await,
            refused("The password could not be saved. Nothing was changed.")
        );
        assert_eq!(fake.stored("a"), Some(was));
        fake.nothing_saved();
    }

    #[tokio::test]
    async fn a_mailbox_outside_the_grant_or_that_signs_in_through_the_browser_is_refused_before_a_server() {
        let fake = Fake::with(mailbox("b", "b@x.test"));
        let tries = Mutex::new(Tries::default());
        let mut other = signing(Some(SECRET));
        other.account_id = "b".into();
        assert_eq!(signed(&fake, &tries, other, NOW).await, refused(NO_MAILBOX));

        let mut account = mailbox("a", "a@x.test");
        account.auth = AuthMethod::OAuth {
            provider: OAuthProvider::Google,
        };
        fake.accounts.lock().unwrap().push(account);
        let said = signed(&fake, &tries, signing(Some(SECRET)), NOW).await;
        assert_eq!(
            said,
            refused("a@x.test signs in through the browser. The person signs it in in Depesha.")
        );
        let mut exchange = signing(Some(SECRET));
        exchange.exchange_server = Some("mail.x.test".into());
        fake.accounts.lock().unwrap()[1].auth = AuthMethod::Password;
        let said = signed(&fake, &tries, exchange, NOW).await;
        assert_eq!(
            said,
            refused(
                "a@x.test is not an Exchange mailbox: give imap or smtp, not exchange_server. Nothing was changed."
            )
        );
        assert_eq!(fake.checked(), 0);
        assert!(fake.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_login_on_exchange_is_counted_at_the_host_of_its_address() {
        for (url, host) in [
            ("https://Mail.X.test/EWS/Exchange.asmx", "mail.x.test"),
            ("https://mail.x.test:8443/EWS/Exchange.asmx", "mail.x.test"),
            ("https://[::1]:8443/EWS/Exchange.asmx", "::1"),
        ] {
            assert_eq!(ews_host(url), host, "{url}");
        }
        let mut account = exchange("a", "a@x.test");
        account.username = " Ivan ".into();
        assert_eq!(
            doors(&account),
            [("EWS", ("mail.x.test".to_owned(), "ivan".to_owned()))]
        );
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
