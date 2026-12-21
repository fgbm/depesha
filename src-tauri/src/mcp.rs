//! The agent server inside the app: it runs while the `mcp` plugin is on, and the app keeps
//! its connections and its journal.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use depesha_core::account::Account;
use depesha_core::avatar::Receiver;
use depesha_core::domain::FolderRole;
use depesha_core::store::{MessageRow, Reader};
use depesha_core::{Error, ErrorKind, message};
use depesha_mcp::{
    BoxFuture, Call, CancellationToken, Change, Changed, Client, Drafted, Grant, Host, KeyInfo, KeysChange, KeysDone,
    KeysNotDone, Mailbox, MailboxAdded, MailboxChange, MailboxDone, MailboxView, NewLetter, NewMailbox, NotDone,
    Outcome, PLUGIN, Right, RuleChange, RuleDone, Sender, Sent, SentTo, Server, SetNote, SettingsChange, SettingsDone,
    SettingsView, SignInChange, SignatureDone, SignatureWrite,
};
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::config::{self, Config};
use crate::error::{CmdError, CmdResult};
use crate::plugins;
use crate::state::{AppState, lock};
use crate::tr;
use crate::worker::{Output, Work};

mod changes;
mod drafts;
mod erasing;
mod keys;
mod mailboxes;
mod questions;
mod removing;
mod rules;
mod sending;
mod settings;
mod sign_in;
mod signatures;

pub use drafts::DraftCopy;
#[cfg(test)]
pub use {
    changes::{McpMoved, MovedFolder, MovedTo},
    drafts::McpDraft,
    erasing::McpErased,
    keys::McpKeys,
    questions::{ChangeShown, McpQuestion, McpUnmade, Question, QuestionKind, Shown, SignInPart},
    sending::McpSend,
    settings::McpSet,
};

const JOURNAL_MAX: usize = 200;
const CLIENTS_MAX: usize = 20;
const NAME_MAX: usize = 60;

#[derive(Default)]
pub struct Service {
    running: tokio::sync::Mutex<Option<Running>>,
    status: Mutex<Status>,
    reader: Mutex<Option<Arc<Reader>>>,
    journal: Mutex<VecDeque<McpEntry>>,
    seen: Mutex<HashMap<String, i64>>,
    undos: Mutex<changes::Undos>,
    written: Mutex<drafts::Written>,
    asks: drafts::Asks,
    keys: keys::Asks,
    sends: sending::Sends,
    ask_last: std::sync::atomic::AtomicU64,
    questions: Mutex<questions::Questions>,
    tries: Mutex<sign_in::Tries>,
}

struct Running {
    server: Server,
    port: u16,
}

#[derive(Default, Clone, PartialEq, Eq)]
enum Status {
    #[default]
    Off,
    Running,
    Busy,
    Failed(String),
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum McpStatus {
    Off,
    Running,
    Busy,
    Failed,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpState {
    pub status: McpStatus,
    pub error: Option<String>,
    pub port: u16,
    pub url: String,
    pub clients: Vec<McpClient>,
    pub journal: Vec<McpEntry>,
    /// The oldest first: the window shows the first.
    pub questions: Vec<questions::McpQuestion>,
}

/// A connection as the interface sees it: without the token's hash.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpClient {
    pub id: String,
    pub name: String,
    pub rights: Vec<Right>,
    pub accounts: Vec<String>,
    pub created_at: i64,
    pub seen_at: Option<i64>,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum McpOutcome {
    Done,
    Refused,
    Failed,
    Undone,
    Declined,
    Unanswered,
    Allowed,
    NoRight,
}

impl From<Outcome> for McpOutcome {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Done => Self::Done,
            Outcome::Refused => Self::Refused,
            Outcome::Failed => Self::Failed,
            Outcome::Declined => Self::Declined,
            Outcome::Unanswered => Self::Unanswered,
            Outcome::Allowed => Self::Allowed,
            Outcome::NoRight => Self::NoRight,
        }
    }
}

#[derive(Serialize, Clone)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpEntry {
    pub id: u64,
    pub at: i64,
    pub client: String,
    pub tool: String,
    pub mailbox: Option<String>,
    pub letters: u32,
    /// `allowed`: the user said yes to the call's question and it did its work; `no_right`: the client lacks the
    /// tool's right.
    pub outcome: McpOutcome,
    /// The number `undo` takes this call back by, while that is still possible.
    pub undo: Option<u64>,
    /// Whom the letter of a done `send_draft` went to.
    pub to: Option<SentTo>,
    /// What a done call changed apart from the mail: settings and plugins, a signature, a contact's rule or a mailbox.
    /// Null for a refused call, a call that changed nothing, or a read.
    pub set: Option<SetNote>,
}

/// The token is shown to the user once; it has no `Debug` so it cannot reach a log.
#[derive(Serialize)]
pub struct McpConnected {
    pub id: String,
    pub token: String,
}

pub fn state(app_state: &AppState) -> McpState {
    let service = &app_state.mcp;
    let (port, clients) = {
        let config = lock(&app_state.config);
        (config.mcp.port, config.mcp.clients.clone())
    };
    let (status, error) = match &*lock(&service.status) {
        Status::Off => (McpStatus::Off, None),
        Status::Running => (McpStatus::Running, None),
        Status::Busy => (McpStatus::Busy, None),
        Status::Failed(text) => (McpStatus::Failed, Some(text.clone())),
    };
    let seen = lock(&service.seen);
    McpState {
        status,
        error,
        port,
        url: format!("http://127.0.0.1:{port}/mcp"),
        clients: clients.into_iter().map(|c| view_of(c, &seen)).collect(),
        journal: {
            let undos = lock(&service.undos);
            lock(&service.journal)
                .iter()
                .cloned()
                .map(|mut entry| {
                    entry.undo = entry.undo.filter(|id| undos.has(*id));
                    entry
                })
                .collect()
        },
        questions: lock(&service.questions).listed(),
    }
}

fn view_of(client: Client, seen: &HashMap<String, i64>) -> McpClient {
    McpClient {
        seen_at: seen.get(&client.id).copied(),
        id: client.id,
        name: client.name,
        rights: client.rights,
        accounts: client.accounts,
        created_at: client.created_at,
    }
}

/// Brings the listener in line with the plugin switch and the port.
pub fn sync(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { apply(&app).await });
}

async fn apply(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let state = state.inner().clone();
    let service = &state.mcp;
    let mut running = service.running.lock().await;
    // Read inside the lock: two quick switches must not end up apart.
    let wanted = {
        let config = lock(&state.config);
        plugins::enabled(&config.settings, PLUGIN).then_some(config.mcp.port)
    };
    let current = running.as_ref().map(|r| r.port);
    if wanted == current && (wanted.is_some() || *lock(&service.status) == Status::Off) {
        return;
    }
    if let Some(old) = running.take() {
        old.server.stop().await;
        *lock(&service.reader) = None;
        questions::end_all(&state);
    }
    let status = match wanted {
        None => Status::Off,
        Some(port) => match start(app, &state, port).await {
            Ok(server) => {
                *running = Some(Running { server, port });
                Status::Running
            }
            Err(Failure::Busy) => Status::Busy,
            Err(Failure::Other(text)) => Status::Failed(text),
        },
    };
    if *lock(&service.status) != status {
        *lock(&service.status) = status;
        state.emit_main("mcp-changed", serde_json::json!({}));
    }
}

enum Failure {
    Busy,
    Other(String),
}

async fn start(app: &AppHandle, state: &AppState, port: u16) -> Result<Server, Failure> {
    let dir = app.path().app_data_dir().map_err(|e| Failure::Other(e.to_string()))?;
    let reader = Reader::open(dir.join("mail.sqlite")).map_err(|e| Failure::Other(e.to_string()))?;
    *lock(&state.mcp.reader) = Some(Arc::new(reader));
    let host = Arc::new(AppHost { app: app.clone() });
    match Server::start(host, port).await {
        Ok(server) => Ok(server),
        Err(e) => {
            *lock(&state.mcp.reader) = None;
            Err(if e.kind() == std::io::ErrorKind::AddrInUse {
                Failure::Busy
            } else {
                Failure::Other(e.to_string())
            })
        }
    }
}

struct AppHost {
    app: AppHandle,
}

impl AppHost {
    fn state(&self) -> Option<Arc<AppState>> {
        self.app.try_state::<Arc<AppState>>().map(|s| s.inner().clone())
    }
}

const PAUSED: &str = "The mailbox is paused: the user has to fix its password or connection in Depesha.";
const GONE: &str = "The letter is no longer on the server.";
const FAILED: &str = "The mail server did not give the letter. Try again later.";

impl Host for AppHost {
    fn clients(&self) -> Vec<Client> {
        self.state()
            .map(|s| lock(&s.config).mcp.clients.clone())
            .unwrap_or_default()
    }

    fn mailboxes(&self) -> Vec<Mailbox> {
        self.state()
            .map(|s| {
                s.accounts()
                    .iter()
                    .map(|a| Mailbox {
                        id: a.id.clone(),
                        name: mailbox_name(a),
                        email: a.email.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn called(&self, call: Call) {
        let Some(state) = self.state() else { return };
        let service = &state.mcp;
        lock(&service.seen).insert(call.client_id.clone(), call.at);
        record(
            &mut lock(&service.journal),
            McpEntry {
                id: 0,
                at: call.at,
                client: call.client_name,
                tool: call.tool,
                mailbox: call.mailbox,
                letters: call.letters,
                outcome: call.outcome.into(),
                undo: call.action,
                to: call.to,
                set: call.set,
            },
        );
        state.emit_main("mcp-changed", serde_json::json!({}));
    }

    fn reader(&self) -> Option<Arc<Reader>> {
        lock(&self.state()?.mcp.reader).clone()
    }

    fn raw(&self, row: &MessageRow) -> BoxFuture<Result<Vec<u8>, String>> {
        let state = self.state();
        let (id, account_id) = (row.id, row.account_id.clone());
        Box::pin(async move {
            let state = state.ok_or_else(|| FAILED.to_owned())?;
            let worker = state.worker(&account_id).map_err(|_| FAILED.to_owned())?;
            // Not `run`: that would take a paused mailbox off its pause.
            let work = Work::LoadBody {
                id,
                gate: None,
                timing: None,
            };
            match worker.run_background(work).await {
                Ok(Output::Body(raw)) => Ok(raw),
                Ok(_) => Err(FAILED.to_owned()),
                Err(e @ (Error::Paused | Error::Keyring(_))) => Err(changes::reason(&e.into())),
                Err(Error::NotFound) => Err(GONE.to_owned()),
                Err(e) => {
                    tracing::debug!(error = %e, "mcp: the letter was not loaded");
                    Err(FAILED.to_owned())
                }
            }
        })
    }

    fn change(&self, client: &Grant, rows: Vec<MessageRow>, change: Change) -> BoxFuture<Result<Changed, String>> {
        Box::pin(changes::change(self.app.clone(), client.clone(), rows, change))
    }

    fn delete_drafts(
        &self,
        client: &Grant,
        rows: Vec<MessageRow>,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<Changed, NotDone>> {
        Box::pin(drafts::delete(self.app.clone(), client.clone(), rows, cancelled))
    }

    fn delete_forever(
        &self,
        client: &Grant,
        rows: Vec<MessageRow>,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<usize, NotDone>> {
        Box::pin(erasing::erase(self.app.clone(), client.clone(), rows, cancelled))
    }

    fn send_draft(
        &self,
        client: &Grant,
        row: MessageRow,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<Sent, NotDone>> {
        Box::pin(sending::send(self.app.clone(), client.clone(), row, cancelled))
    }

    fn undo(&self, client: &Grant, action: u64) -> BoxFuture<Result<(), String>> {
        let (app, client) = (self.app.clone(), client.client_id.clone());
        Box::pin(async move { changes::take_back(&app, action, &client).await })
    }

    fn draft(&self, client: &Grant, letter: NewLetter) -> BoxFuture<Result<Drafted, String>> {
        Box::pin(drafts::draft(self.app.clone(), client.clone(), letter))
    }

    fn link(&self, row: &MessageRow) -> Option<String> {
        let mid = row.message_id.as_deref()?;
        Some(crate::desktop_notify::letter_link(&row.account_id, row.id, mid))
    }

    fn settings(&self, client: &Grant) -> BoxFuture<Result<SettingsView, String>> {
        Box::pin(settings::view(self.app.clone(), client.clone()))
    }

    fn change_settings(&self, client: &Grant, change: SettingsChange) -> BoxFuture<Result<SettingsDone, String>> {
        Box::pin(settings::change(self.app.clone(), client.clone(), change))
    }

    fn write_signature(&self, client: &Grant, write: SignatureWrite) -> BoxFuture<Result<SignatureDone, String>> {
        Box::pin(signatures::write(self.app.clone(), client.clone(), write))
    }

    fn delete_signature(
        &self,
        client: &Grant,
        account_id: String,
        id: String,
    ) -> BoxFuture<Result<SignatureDone, String>> {
        Box::pin(signatures::delete(self.app.clone(), client.clone(), account_id, id))
    }

    fn set_contact_rule(&self, client: &Grant, rule: RuleChange) -> BoxFuture<Result<RuleDone, String>> {
        Box::pin(rules::change(self.app.clone(), client.clone(), rule))
    }

    fn keys(&self, client: &Grant) -> BoxFuture<Result<Vec<KeyInfo>, String>> {
        Box::pin(keys::list(self.app.clone(), client.clone()))
    }

    fn change_keys(&self, client: &Grant, change: KeysChange) -> BoxFuture<Result<KeysDone, KeysNotDone>> {
        Box::pin(keys::change(self.app.clone(), client.clone(), change))
    }

    fn read_mailbox(&self, client: &Grant, account_id: String) -> BoxFuture<Result<MailboxView, String>> {
        Box::pin(mailboxes::view(self.app.clone(), client.clone(), account_id))
    }

    fn change_mailbox(&self, client: &Grant, change: MailboxChange) -> BoxFuture<Result<MailboxDone, String>> {
        Box::pin(mailboxes::change(self.app.clone(), client.clone(), change))
    }

    fn add_mailbox(&self, client: &Grant, new: NewMailbox) -> BoxFuture<Result<MailboxAdded, String>> {
        Box::pin(sign_in::add_mailbox(self.app.clone(), client.clone(), new))
    }

    fn change_sign_in(
        &self,
        client: &Grant,
        change: SignInChange,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<bool, NotDone>> {
        Box::pin(sign_in::change_sign_in(
            self.app.clone(),
            client.clone(),
            change,
            cancelled,
        ))
    }

    fn remove_mailbox(
        &self,
        client: &Grant,
        account_id: String,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<String, NotDone>> {
        Box::pin(removing::remove_mailbox(
            self.app.clone(),
            client.clone(),
            account_id,
            cancelled,
        ))
    }

    fn sender(&self, row: &MessageRow, raw: &[u8]) -> Sender {
        let Some(state) = self.state() else {
            return Sender::Unconfirmed;
        };
        let is =
            |role| matches!(state.store.folder_by_role(&row.account_id, role), Ok(Some(name)) if name == row.folder);
        if is(FolderRole::Sent) {
            return Sender::User;
        }
        if is(FolderRole::Drafts) {
            return Sender::Draft;
        }
        let Ok(account) = state.account(&row.account_id) else {
            return Sender::Unconfirmed;
        };
        let auth = message::authenticity(raw, &Receiver::of(&account));
        if auth.verified() && !auth.uneven && message::sole_from(raw).is_some() {
            Sender::Confirmed
        } else {
            Sender::Unconfirmed
        }
    }
}

fn mailbox_name(account: &Account) -> String {
    [&account.label, &account.display_name, &account.email]
        .into_iter()
        .find(|name| !name.is_empty())
        .cloned()
        .unwrap_or_default()
}

fn record(journal: &mut VecDeque<McpEntry>, entry: McpEntry) {
    let id = journal.front().map_or(1, |newest| newest.id + 1);
    journal.push_front(McpEntry { id, ..entry });
    journal.truncate(JOURNAL_MAX);
}

fn refuse(text: String) -> CmdError {
    CmdError::new(ErrorKind::BadRequest, text)
}

/// Adds a connection to `config` and returns it with its token, which is kept nowhere.
fn connect(
    config: &mut Config,
    name: &str,
    rights: Vec<Right>,
    accounts: Vec<String>,
    now: i64,
) -> CmdResult<(Client, String)> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(refuse(tr!(
            "the name must be 1 to {NAME_MAX} characters",
            "имя должно быть от 1 до {NAME_MAX} символов"
        )));
    }
    if accounts.is_empty() {
        return Err(refuse(tr!("choose at least one mailbox", "выберите хотя бы один ящик")));
    }
    for (i, id) in accounts.iter().enumerate() {
        if !config.accounts.iter().any(|a| &a.id == id) {
            return Err(CmdError::new(
                ErrorKind::NotFound,
                tr!("account not found", "учётная запись не найдена"),
            ));
        }
        if accounts[..i].contains(id) {
            return Err(refuse(tr!("a mailbox is listed twice", "ящик указан дважды")));
        }
    }
    if config.mcp.clients.len() >= CLIENTS_MAX {
        return Err(refuse(tr!(
            "at most {CLIENTS_MAX} connections: revoke one first",
            "не больше {CLIENTS_MAX} подключений: сначала отзовите одно"
        )));
    }
    let (token, token_hash) = depesha_mcp::issue().map_err(|_| {
        CmdError::new(
            ErrorKind::Other,
            tr!("could not make a token", "не удалось создать токен"),
        )
    })?;
    let client = Client {
        id: token_hash.chars().take(12).collect(),
        name: name.to_owned(),
        rights: Right::normalized(rights),
        accounts,
        token_hash,
        created_at: now,
    };
    config.mcp.clients.push(client.clone());
    Ok((client, token))
}

fn revoke(config: &mut Config, id: &str) -> CmdResult<()> {
    let before = config.mcp.clients.len();
    config.mcp.clients.retain(|c| c.id != id);
    if config.mcp.clients.len() == before {
        return Err(CmdError::new(
            ErrorKind::NotFound,
            tr!("connection not found", "подключение не найдено"),
        ));
    }
    Ok(())
}

/// Takes a mailbox that left Depesha out of every connection: none keeps a grant to an id that names nothing.
pub fn forget_account(config: &mut Config, account_id: &str) {
    for client in &mut config.mcp.clients {
        client.accounts.retain(|a| a != account_id);
    }
}

/// Changes the config under its lock and writes it; a write that fails leaves the memory as the disk has it.
fn edit<T>(state: &AppState, change: impl FnOnce(&mut Config) -> CmdResult<T>) -> CmdResult<T> {
    let mut config = lock(&state.config);
    let before = config.mcp.clone();
    let out = change(&mut config)?;
    if let Err(e) = config::save(&state.config_path, &config) {
        config.mcp = before;
        return Err(e.into());
    }
    Ok(out)
}

pub fn connect_client(
    state: &AppState,
    name: &str,
    rights: Vec<Right>,
    accounts: Vec<String>,
) -> CmdResult<McpConnected> {
    let now = chrono::Utc::now().timestamp();
    let (client, token) = edit(state, |config| connect(config, name, rights, accounts, now))?;
    state.emit_main("mcp-changed", serde_json::json!({}));
    Ok(McpConnected { id: client.id, token })
}

pub fn revoke_client(state: &AppState, id: &str) -> CmdResult<()> {
    edit(state, |config| revoke(config, id))?;
    lock(&state.mcp.seen).remove(id);
    questions::end_of(state, id);
    state.emit_main("mcp-changed", serde_json::json!({}));
    Ok(())
}

pub async fn undo_by_user(app: &AppHandle, id: u64) -> CmdResult<()> {
    changes::take_back_by_user(app, id).await
}

/// The window's answer to an `mcp-draft` event.
pub fn drafted(state: &AppState, ask: u64, saved: bool, copy: Option<DraftCopy>) {
    drafts::answered(&state.mcp.asks, &state.mcp.written, ask, saved, copy);
}

/// The window's answer to an `mcp-send` event: when the queued letter leaves, in Unix seconds, or `None` when it was
/// not queued, and the addresses it was queued to.
pub fn sent(state: &AppState, ask: u64, at: Option<i64>, to: Option<Vec<String>>) {
    sending::answered(&state.mcp.sends, &state.mcp.written, ask, at, to.unwrap_or_default());
}

/// The window's answer to an `mcp-keys` event: the list of commands, or what a check of keys found.
pub fn keys_answered(state: &AppState, ask: u64, answer: serde_json::Value) {
    keys::answered(&state.mcp.keys, ask, answer);
}

/// The user's answer to a question of `McpState::questions`; false when the question is already gone.
pub fn answer(state: &AppState, id: u64, allow: bool) -> bool {
    questions::answered(state, id, allow)
}

pub async fn set_port(state: &AppState, port: u16) -> CmdResult<()> {
    if port < 1024 {
        return Err(refuse(tr!(
            "the port must be between 1024 and 65535",
            "порт должен быть от 1024 до 65535"
        )));
    }
    edit(state, |config| {
        config.mcp.port = port;
        Ok(())
    })?;
    // Awaited, so that the page reads the status of the new port.
    apply(&state.app).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str) -> Account {
        serde_json::from_str(&format!(
            r#"{{"id":"{id}","display_name":"Jane","email":"j@x.test","username":"j","imap":{{"host":"i","port":993,"security":"tls"}},"smtp":{{"host":"s","port":465,"security":"tls"}}}}"#
        ))
        .unwrap()
    }

    fn config() -> Config {
        Config {
            accounts: vec![account("a"), account("b")],
            ..Config::default()
        }
    }

    fn entry(n: i64) -> McpEntry {
        McpEntry {
            id: 0,
            at: n,
            client: "c".into(),
            tool: "t".into(),
            mailbox: None,
            letters: 0,
            outcome: McpOutcome::Done,
            undo: None,
            to: None,
            set: None,
        }
    }

    #[test]
    fn a_connection_gets_a_token_that_matches_its_hash() {
        let mut config = config();
        let (client, token) = connect(&mut config, "  Agent\n ", vec![Right::Read], vec!["a".into()], 7).unwrap();
        assert_eq!(client.name, "Agent");
        assert_eq!(client.token_hash, depesha_mcp::hash(&token));
        assert_eq!(client.id, client.token_hash[..12]);
        assert_eq!(client.created_at, 7);
        assert_eq!(config.mcp.clients.len(), 1);
        let saved = serde_json::to_string(&config).unwrap();
        assert!(!saved.contains(&token));
    }

    #[test]
    fn a_connection_is_refused_for_a_bad_name_or_mailboxes() {
        let mut config = config();
        let mut ask = |name: &str, accounts: &[&str]| {
            connect(
                &mut config,
                name,
                vec![Right::Read],
                accounts.iter().map(|a| (*a).to_owned()).collect(),
                0,
            )
            .is_err()
        };
        assert!(ask("", &["a"]));
        assert!(ask(" \t\n", &["a"]));
        assert!(ask(&"x".repeat(61), &["a"]));
        assert!(ask("n", &[]));
        assert!(ask("n", &["nope"]));
        assert!(ask("n", &["a", "a"]));
        assert!(!ask(&"x".repeat(60), &["a", "b"]));
        assert_eq!(config.mcp.clients.len(), 1);
    }

    #[test]
    fn there_are_at_most_twenty_connections() {
        let mut config = config();
        for _ in 0..CLIENTS_MAX {
            connect(&mut config, "n", vec![Right::Read], vec!["a".into()], 0).unwrap();
        }
        assert!(connect(&mut config, "n", vec![Right::Read], vec!["a".into()], 0).is_err());
        assert_eq!(config.mcp.clients.len(), CLIENTS_MAX);
    }

    #[test]
    fn a_revoked_connection_is_gone_and_a_second_revoke_fails() {
        let mut config = config();
        let (client, _) = connect(&mut config, "n", vec![Right::Read], vec!["a".into()], 0).unwrap();
        revoke(&mut config, &client.id).unwrap();
        assert!(config.mcp.clients.is_empty());
        assert!(revoke(&mut config, &client.id).is_err());
    }

    #[test]
    fn the_state_for_the_window_has_no_hash() {
        let mut config = config();
        let every = vec![Right::Read, Right::Order, Right::Drafts];
        let (client, _) = connect(&mut config, "n", every, vec!["a".into()], 0).unwrap();
        let hash = client.token_hash.clone();
        let seen = HashMap::from([(client.id.clone(), 9)]);
        let text = serde_json::to_string(&view_of(client, &seen)).unwrap();
        assert!(!text.contains("token_hash") && !text.contains(&hash));
        assert!(text.contains(r#""seen_at":9"#));
        assert!(text.contains(r#""rights":["read","order","drafts"]"#), "{text}");
    }

    #[test]
    fn a_connection_always_reads_and_names_each_right_once() {
        let mut config = config();
        let given = vec![Right::Drafts, Right::Drafts];
        let (client, _) = connect(&mut config, "n", given, vec!["a".into()], 0).unwrap();
        assert_eq!(client.rights, [Right::Read, Right::Drafts]);
        assert_eq!(config.mcp.clients[0].rights, [Right::Read, Right::Drafts]);
        let saved = serde_json::to_string(&config).unwrap();
        assert!(saved.contains(r#""rights":["read","drafts"]"#), "{saved}");
    }

    #[test]
    fn the_right_to_delete_forever_is_saved_by_its_name_and_brings_nothing_else() {
        let mut config = config();
        let (client, _) = connect(&mut config, "n", vec![Right::DeleteForever], vec!["a".into()], 0).unwrap();
        assert_eq!(client.rights, [Right::Read, Right::DeleteForever]);
        let saved = serde_json::to_string(&config).unwrap();
        assert!(saved.contains(r#""rights":["read","delete_forever"]"#), "{saved}");
        let again: Config = serde_json::from_str(&saved).unwrap();
        assert_eq!(again.mcp.clients[0].rights, [Right::Read, Right::DeleteForever]);
    }

    #[test]
    fn the_journal_keeps_the_newest_two_hundred() {
        let mut journal = VecDeque::new();
        for n in 0..250 {
            record(&mut journal, entry(n));
        }
        assert_eq!(journal.len(), JOURNAL_MAX);
        assert_eq!(journal.front().map(|e| e.at), Some(249));
        assert_eq!(journal.back().map(|e| e.at), Some(50));
        assert_eq!(journal.iter().map(|e| e.id).max(), Some(250));
        assert_eq!(journal.back().map(|e| e.id), Some(51));
    }

    #[test]
    fn a_question_of_the_user_ends_in_the_journal_by_its_answer() {
        assert_eq!(McpOutcome::from(Outcome::Declined), McpOutcome::Declined);
        assert_eq!(McpOutcome::from(Outcome::Unanswered), McpOutcome::Unanswered);
        assert_eq!(McpOutcome::from(Outcome::Failed), McpOutcome::Failed);
        assert_eq!(McpOutcome::from(Outcome::Allowed), McpOutcome::Allowed);
        assert_eq!(McpOutcome::from(Outcome::NoRight), McpOutcome::NoRight);
        let outcomes = [
            McpOutcome::Declined,
            McpOutcome::Unanswered,
            McpOutcome::Allowed,
            McpOutcome::NoRight,
        ];
        let text = serde_json::to_string(&outcomes).unwrap();
        assert_eq!(text, r#"["declined","unanswered","allowed","no_right"]"#);
    }

    #[test]
    fn a_sent_letter_is_journaled_with_its_first_recipient_and_the_count_of_the_others() {
        let mut sent = entry(5);
        sent.tool = "send_draft".into();
        sent.outcome = McpOutcome::Allowed;
        sent.to = Some(SentTo {
            first: "bob@example.org".into(),
            more: 2,
        });
        assert_eq!(
            serde_json::to_value(&sent).unwrap(),
            serde_json::json!({
                "id": 0, "at": 5, "client": "c", "tool": "send_draft", "mailbox": null, "letters": 0,
                "outcome": "allowed", "undo": null, "to": { "first": "bob@example.org", "more": 2 }, "set": null
            })
        );
        assert_eq!(serde_json::to_value(entry(5)).unwrap()["to"], serde_json::Value::Null);
    }

    #[test]
    fn a_change_of_settings_is_journaled_with_what_it_set() {
        let mut set = entry(5);
        set.tool = "change_settings".into();
        set.undo = Some(3);
        set.set = Some(SetNote::Settings {
            settings: vec!["notify".into()],
            plugins: vec![depesha_mcp::PluginSwitch {
                id: "typography".into(),
                on: true,
            }],
        });
        assert_eq!(
            serde_json::to_value(&set).unwrap(),
            serde_json::json!({
                "id": 0, "at": 5, "client": "c", "tool": "change_settings", "mailbox": null, "letters": 0,
                "outcome": "done", "undo": 3, "to": null,
                "set": { "what": "settings", "settings": ["notify"], "plugins": [{ "id": "typography", "on": true }] }
            })
        );
    }

    #[test]
    fn a_signature_and_a_rule_are_journaled_with_what_they_set() {
        let mut signed = entry(5);
        signed.tool = "write_signature".into();
        signed.mailbox = Some("a".into());
        signed.undo = Some(4);
        signed.set = Some(SetNote::Signature {
            mailbox: "a@example.org".into(),
            name: "Work".into(),
            change: depesha_mcp::SignatureChange::Added,
        });
        assert_eq!(
            serde_json::to_value(&signed).unwrap()["set"],
            serde_json::json!({ "what": "signature", "mailbox": "a@example.org", "name": "Work", "change": "added" })
        );
        let mut ruled = entry(5);
        ruled.tool = "set_contact_rule".into();
        ruled.set = Some(SetNote::Rule {
            email: "bob@example.org".into(),
        });
        assert_eq!(
            serde_json::to_value(&ruled).unwrap(),
            serde_json::json!({
                "id": 0, "at": 5, "client": "c", "tool": "set_contact_rule", "mailbox": null, "letters": 0,
                "outcome": "done", "undo": null, "to": null, "set": { "what": "rule", "email": "bob@example.org" }
            })
        );
        let event = settings::event(
            &SetNote::Signature {
                mailbox: "a@example.org".into(),
                name: "Work".into(),
                change: depesha_mcp::SignatureChange::Deleted,
            },
            "Agent",
            Some(4),
        );
        assert_eq!(
            event,
            serde_json::json!({
                "what": "signature", "mailbox": "a@example.org", "name": "Work", "change": "deleted",
                "action": 4, "client": "Agent"
            })
        );
        assert_eq!(
            settings::event(
                &SetNote::Rule {
                    email: "bob@example.org".into()
                },
                "Agent",
                Some(5)
            ),
            serde_json::json!({ "what": "rule", "email": "bob@example.org", "action": 5, "client": "Agent" })
        );
    }

    #[test]
    fn a_change_of_a_mailbox_is_journaled_with_its_fields_and_told_flat() {
        let mut set = entry(5);
        set.tool = "change_mailbox".into();
        set.mailbox = Some("a".into());
        set.undo = Some(7);
        let note = SetNote::Mailbox {
            mailbox: "a@example.org".into(),
            fields: vec!["label".into(), "waiting".into()],
        };
        set.set = Some(note.clone());
        assert_eq!(
            serde_json::to_value(&set).unwrap(),
            serde_json::json!({
                "id": 0, "at": 5, "client": "c", "tool": "change_mailbox", "mailbox": "a", "letters": 0,
                "outcome": "done", "undo": 7, "to": null,
                "set": { "what": "mailbox", "mailbox": "a@example.org", "fields": ["label", "waiting"] }
            })
        );
        assert_eq!(
            settings::event(&note, "Agent", Some(7)),
            serde_json::json!({
                "what": "mailbox", "mailbox": "a@example.org", "fields": ["label", "waiting"],
                "action": 7, "client": "Agent"
            })
        );
    }

    #[test]
    fn an_added_mailbox_and_a_sign_in_are_journaled_by_their_address_and_field_names() {
        let mut added = entry(5);
        added.tool = "add_mailbox".into();
        added.mailbox = Some("new-1".into());
        added.set = Some(SetNote::MailboxAdded {
            mailbox: "new@example.org".into(),
        });
        assert_eq!(
            serde_json::to_value(&added).unwrap(),
            serde_json::json!({
                "id": 0, "at": 5, "client": "c", "tool": "add_mailbox", "mailbox": "new-1", "letters": 0,
                "outcome": "done", "undo": null, "to": null,
                "set": { "what": "mailbox_added", "mailbox": "new@example.org" }
            })
        );
        let mut signed = entry(5);
        signed.tool = "change_mailbox_sign_in".into();
        signed.mailbox = Some("a".into());
        signed.set = Some(SetNote::MailboxSignIn {
            mailbox: "a@example.org".into(),
            fields: vec!["password".into(), "username".into()],
        });
        assert_eq!(
            serde_json::to_value(&signed).unwrap()["set"],
            serde_json::json!({ "what": "mailbox_sign_in", "mailbox": "a@example.org", "fields": ["password", "username"] })
        );
    }

    #[test]
    fn a_removed_mailbox_is_journaled_and_told_by_its_address() {
        let mut removed = entry(5);
        removed.tool = "remove_mailbox".into();
        removed.mailbox = Some("a".into());
        removed.outcome = McpOutcome::Allowed;
        let note = SetNote::MailboxRemoved {
            mailbox: "a@example.org".into(),
        };
        removed.set = Some(note.clone());
        assert_eq!(
            serde_json::to_value(&removed).unwrap(),
            serde_json::json!({
                "id": 0, "at": 5, "client": "c", "tool": "remove_mailbox", "mailbox": "a", "letters": 0,
                "outcome": "allowed", "undo": null, "to": null,
                "set": { "what": "mailbox_removed", "mailbox": "a@example.org" }
            })
        );
        assert_eq!(
            settings::event(&note, "Agent", None),
            serde_json::json!({ "what": "mailbox_removed", "mailbox": "a@example.org", "action": null, "client": "Agent" })
        );
    }

    #[test]
    fn a_removed_mailbox_leaves_every_connection_and_the_others_stay() {
        let mut config = config();
        connect(&mut config, "one", vec![Right::Read], vec!["a".into(), "b".into()], 0).unwrap();
        connect(&mut config, "two", vec![Right::Mailboxes], vec!["a".into()], 0).unwrap();
        forget_account(&mut config, "a");
        let left: Vec<&[String]> = config.mcp.clients.iter().map(|c| c.accounts.as_slice()).collect();
        assert_eq!(left, [&["b".to_owned()][..], &[][..]]);
    }

    #[test]
    fn a_mailbox_is_named_by_label_then_name_then_address() {
        let mut a = account("a");
        assert_eq!(mailbox_name(&a), "Jane");
        a.label = "Work".into();
        assert_eq!(mailbox_name(&a), "Work");
        a.label.clear();
        a.display_name.clear();
        assert_eq!(mailbox_name(&a), "j@x.test");
    }
}
