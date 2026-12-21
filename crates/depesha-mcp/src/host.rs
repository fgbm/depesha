use std::{borrow::Cow, fmt, future::Future, pin::Pin, sync::Arc, time::Duration};

use depesha_core::{
    account::{OAuthProvider, ServerConfig, Waiting},
    domain::Addr,
    store::{MessageRow, Reader},
};
use rmcp::schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::access::{Client, Grant};

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// What the server needs from the application around it.
pub trait Host: Send + Sync + 'static {
    /// Read on every request, so a revoked token stops working at the next call.
    fn clients(&self) -> Vec<Client>;
    fn mailboxes(&self) -> Vec<Mailbox>;
    fn called(&self, call: Call);
    /// The mail; `None` while the app keeps it closed.
    fn reader(&self) -> Option<Arc<Reader>>;
    /// The whole letter, downloaded from the server; the error is a phrase for the agent.
    fn raw(&self, row: &MessageRow) -> BoxFuture<Result<Vec<u8>, String>>;
    fn sender(&self, row: &MessageRow, raw: &[u8]) -> Sender;
    /// Changes the letters, which the server has already checked belong to the client; the error is a phrase for the agent.
    fn change(&self, client: &Grant, rows: Vec<MessageRow>, change: Change) -> BoxFuture<Result<Changed, String>>;
    /// Moves drafts the server has checked to the Trash; one the client did not write needs `Right::OthersDrafts` and the user's yes, and `cancelled` withdraws the question.
    fn delete_drafts(
        &self,
        client: &Grant,
        rows: Vec<MessageRow>,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<Changed, NotDone>>;
    /// Erases letters of one folder that the server has checked, after the user's yes, and answers how many went; `cancelled` withdraws the question.
    fn delete_forever(
        &self,
        client: &Grant,
        rows: Vec<MessageRow>,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<usize, NotDone>>;
    /// Queues a draft the server has checked, after the user's yes; `cancelled` withdraws the question.
    fn send_draft(
        &self,
        client: &Grant,
        row: MessageRow,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<Sent, NotDone>>;
    /// Takes back an action of this client.
    fn undo(&self, client: &Grant, action: u64) -> BoxFuture<Result<(), String>>;
    /// Saves a draft as the window writes one; the error is a phrase for the agent.
    fn draft(&self, client: &Grant, letter: NewLetter) -> BoxFuture<Result<Drafted, String>>;
    /// A link the user can open to see this letter in Depesha; `None` when the letter has no Message-ID.
    fn link(&self, row: &MessageRow) -> Option<String>;
    /// The open settings and the built-in plugins as they are now; the error is a phrase for the agent.
    fn settings(&self, client: &Grant) -> BoxFuture<Result<SettingsView, String>>;
    /// Applies a change the server has checked, all of it or nothing, and answers what really changed.
    fn change_settings(&self, client: &Grant, change: SettingsChange) -> BoxFuture<Result<SettingsDone, String>>;
    /// Adds a signature to a mailbox the server has checked, or changes one keeping what the write leaves out, and
    /// answers what really changed; an id the mailbox does not have is refused with `no_signature`.
    fn write_signature(&self, client: &Grant, write: SignatureWrite) -> BoxFuture<Result<SignatureDone, String>>;
    /// Deletes a signature by its mailbox and id, moving its roles as the window does; an id the mailbox does not have
    /// is refused with `no_signature`.
    fn delete_signature(
        &self,
        client: &Grant,
        account_id: String,
        id: String,
    ) -> BoxFuture<Result<SignatureDone, String>>;
    /// Sets a rule the server has checked, making a record for an address without one, and answers the rule now.
    fn set_contact_rule(&self, client: &Grant, rule: RuleChange) -> BoxFuture<Result<RuleDone, String>>;
    /// The commands of the «Keys» page as the main window lists them; the error is a phrase for the agent.
    fn keys(&self, client: &Grant) -> BoxFuture<Result<Vec<KeyInfo>, String>>;
    /// Gives a command exactly the keys asked once the main window finds them free, and answers what really changed.
    fn change_keys(&self, client: &Grant, change: KeysChange) -> BoxFuture<Result<KeysDone, KeysNotDone>>;
    /// A mailbox of the client as it is now; the error is a phrase for the agent.
    fn read_mailbox(&self, client: &Grant, account_id: String) -> BoxFuture<Result<MailboxView, String>>;
    /// Sets the own fields of a mailbox the server has checked, all of them or none, and answers which really changed.
    fn change_mailbox(&self, client: &Grant, change: MailboxChange) -> BoxFuture<Result<MailboxDone, String>>;
    /// Adds a mailbox that signs in with a password, only after its server lets it in, and gives it to the client;
    /// the error is a phrase for the agent.
    fn add_mailbox(&self, client: &Grant, new: NewMailbox) -> BoxFuture<Result<MailboxAdded, String>>;
    /// Changes how a mailbox of the client signs in, only after its server lets it in and, for a new server, after the
    /// user's yes; answers whether the user was asked, and `cancelled` withdraws the question.
    fn change_sign_in(
        &self,
        client: &Grant,
        change: SignInChange,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<bool, NotDone>>;
    /// Takes a mailbox of the client out of Depesha as the window does, after the user's yes, and answers its address;
    /// `cancelled` withdraws the question.
    fn remove_mailbox(
        &self,
        client: &Grant,
        account_id: String,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<String, NotDone>>;
}

/// A password an agent typed: it has no `Serialize` and no `Display`, and its `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text itself, only for the keyring and the login.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(hidden)")
    }
}

// A plain string to the agent: the words above are not for it.
impl JsonSchema for Password {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Password".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        String::json_schema(generator)
    }
}

// Through `Value`: an error of serde would quote a number or a list given as the password.
impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::String(text) => Ok(Self(text)),
            _ => Err(de::Error::custom("password must be text")),
        }
    }
}

/// A mailbox an agent adds, with its values checked; the host finds what is left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMailbox {
    pub email: String,
    pub password: Password,
    /// One line of up to 100 characters; empty takes the address.
    pub display_name: String,
    /// One line of up to 60 characters; empty shows the address.
    pub label: String,
    /// `None` takes what the detection of the servers gives, else the address.
    pub username: Option<String>,
    pub servers: NewServers,
}

/// Where a new mailbox finds its servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewServers {
    /// By its address, as the window finds them.
    Found,
    /// IMAP and SMTP as the agent gave them, each with encryption.
    Given { imap: ServerConfig, smtp: ServerConfig },
    /// Exchange Web Services at this host or `https` URL; Depesha does not search for it with the password.
    Exchange { server: String },
}

/// A mailbox that was added; the client has it at once, unless `given` is false.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailboxAdded {
    pub account_id: String,
    pub address: String,
    pub exchange: bool,
    pub given: bool,
}

/// A new sign-in for a mailbox of the client, with its values checked; `None` keeps a part as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignInChange {
    pub account_id: String,
    /// Left out, Depesha tries the one in the keyring, only with the servers and the login it was saved for.
    pub password: Option<Password>,
    pub username: Option<String>,
    /// With encryption.
    pub imap: Option<ServerConfig>,
    /// With encryption.
    pub smtp: Option<ServerConfig>,
    /// The host or `https` URL of an Exchange mailbox's server.
    pub exchange_server: Option<String>,
}

impl SignInChange {
    /// The names of the arguments given, in the order of the tool's arguments; never a value.
    pub fn fields(&self) -> Vec<String> {
        [
            ("password", self.password.is_some()),
            ("username", self.username.is_some()),
            ("imap", self.imap.is_some()),
            ("smtp", self.smtp.is_some()),
            ("exchange_server", self.exchange_server.is_some()),
        ]
        .into_iter()
        .filter(|(_, given)| *given)
        .map(|(name, _)| name.to_owned())
        .collect()
    }
}

/// What an agent with `Right::Mailboxes` may see of one of its mailboxes: no password and no token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailboxView {
    pub address: String,
    pub own: MailboxOwn,
    pub link: MailboxLink,
    pub login: String,
    /// Whether the keyring holds the password or the sign-in token; `None` when the keyring could not be read.
    pub secret_saved: Option<bool>,
    pub state: MailboxState,
    /// Why the mailbox stands still, as the user reads it.
    pub error: Option<String>,
}

/// The fields of a mailbox that never reach its server, as the mailbox keeps them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailboxOwn {
    /// Empty shows the address.
    pub label: String,
    /// `#rrggbb`; empty takes a colour from the palette.
    pub color: String,
    pub display_name: String,
    pub save_sent_copy: bool,
    /// `plain`, `html`, `markdown`, or empty to follow the settings.
    pub compose_format: String,
    /// `html`, `markdown`, `text`, or empty to follow the settings.
    pub letter_view: String,
    pub waiting: Waiting,
    pub trust_by_address: bool,
    pub quota_warn: bool,
    /// Megabytes; 0 takes the server's quota.
    pub quota_limit_mb: u64,
}

/// How a mailbox reaches its server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailboxLink {
    /// IMAP and SMTP with a password.
    Password { imap: ServerConfig, smtp: ServerConfig },
    /// IMAP and SMTP with a sign-in through the browser with the provider.
    Browser {
        provider: OAuthProvider,
        imap: ServerConfig,
        smtp: ServerConfig,
    },
    /// Exchange Web Services with a password.
    Exchange { url: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailboxState {
    Connecting,
    Online,
    Error,
    /// Waits for the user to fix its password or its connection.
    Paused,
}

/// Own fields of a mailbox to set, with their values checked; `None` leaves a field as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailboxChange {
    pub account_id: String,
    /// One line of up to 60 characters; empty shows the address.
    pub label: Option<String>,
    /// `#rrggbb` in lowercase, or empty for a colour from the palette.
    pub color: Option<String>,
    /// One line of up to 100 characters; empty takes the address.
    pub display_name: Option<String>,
    pub save_sent_copy: Option<bool>,
    /// `plain`, `html`, `markdown`, or empty to follow the settings.
    pub compose_format: Option<String>,
    /// `html`, `markdown`, `text`, or empty to follow the settings.
    pub letter_view: Option<String>,
    pub waiting: Option<WaitingChange>,
    pub trust_by_address: Option<bool>,
    pub quota_warn: Option<bool>,
    /// Megabytes up to 10485760; 0 takes the server's quota.
    pub quota_limit_mb: Option<u64>,
}

/// The parts of the wait for replies to set; `None` leaves a part as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaitingChange {
    pub park: Option<bool>,
    /// A folder of the mailbox without a role, as the cache names it; empty makes the default one at the first answer.
    pub folder: Option<String>,
    pub stop_to_archive: Option<bool>,
}

/// What a change of a mailbox did; empty when everything already was so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailboxDone {
    /// What `undo` takes back, when something changed.
    pub action: Option<u64>,
    /// The names of the arguments whose value really changed, in the order of the tool's arguments.
    pub fields: Vec<String>,
}

/// What an agent with `Right::Settings` may see of the settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsView {
    /// Only the keys `is_open` names, as `Settings` stores them.
    pub values: Map<String, Value>,
    /// Every built-in plugin in the order of `builtin_plugins`, and whether it is on.
    pub plugins: Vec<(String, bool)>,
    /// Only of the client's mailboxes, in the user's order.
    pub signatures: Vec<MailboxSignatures>,
    /// Contacts with a format or a view of their own, by address: up to `RULES_LISTED`, and one more when there are
    /// more.
    pub rules: Vec<RuleView>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailboxSignatures {
    pub account_id: String,
    pub address: String,
    /// In the user's order.
    pub list: Vec<SignatureView>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignatureView {
    pub id: String,
    pub name: String,
    /// Without pictures, for letters in plain text and Markdown.
    pub text: String,
    pub for_new: bool,
    /// Replies get it: as their own, or as the one of new letters when none is set for them.
    pub for_replies: bool,
}

/// How letters to a contact are written and how theirs are shown; empty follows the mailbox.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleView {
    pub email: String,
    /// `plain`, `html`, `markdown` or empty.
    pub format: String,
    /// `html`, `markdown`, `text` or empty.
    pub view: String,
}

/// A signature to add or change, with its name and text checked and its HTML not yet cleaned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureWrite {
    pub account_id: String,
    /// The signature to change; `None` adds one.
    pub id: Option<String>,
    /// `None` keeps the name of the signature changed; the server gives it for a new one.
    pub name: Option<String>,
    /// `None` keeps the text and the HTML of the signature changed; the server gives it for a new one.
    pub text: Option<String>,
    /// As the agent gave it, and only with `text`; `None` makes it from `text`.
    pub html: Option<String>,
    /// `Some(true)` gives the signature this role, `Some(false)` takes the role from it when it has it.
    pub for_new: Option<bool>,
    pub for_replies: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum SignatureChange {
    Added,
    Changed,
    Deleted,
}

/// What a change of a signature did; `change` is `None` when everything already was so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignatureDone {
    /// What `undo` takes back, when something changed.
    pub action: Option<u64>,
    pub change: Option<SignatureChange>,
    pub id: String,
    /// As it is kept, or as it was kept before it was deleted.
    pub name: String,
    /// Pictures of the HTML were removed: only inline PNG, GIF, JPEG and WebP are kept.
    pub pictures_dropped: bool,
    /// The name of the signature new letters get after the call.
    pub new_letters: Option<String>,
    /// The name of the signature replies get after the call, their own or the one of new letters.
    pub replies: Option<String>,
}

/// A rule of a contact; `Some("")` follows the mailbox, `None` leaves that part as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleChange {
    pub email: String,
    /// `plain`, `html`, `markdown` or empty.
    pub format: Option<String>,
    /// `html`, `markdown`, `text` or empty.
    pub view: Option<String>,
}

/// The rule of a contact after a change; empty follows the mailbox.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleDone {
    /// What `undo` takes back, when something changed.
    pub action: Option<u64>,
    /// False when the rule already was so.
    pub changed: bool,
    pub format: String,
    pub view: String,
}

/// A command of the «Keys» page as the main window lists it; keys are named as Depesha saves them (`Mod+k`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct KeyInfo {
    pub id: String,
    pub title: String,
    /// In force now, best first; a default another command took is left out.
    pub keys: Vec<String>,
    pub defaults: Vec<String>,
    pub group: KeyGroup,
    /// Its keys are not changed: Ctrl+K of the palette.
    pub locked: bool,
    /// It has keys other than the defaults.
    pub changed: bool,
}

/// The area of the «Keys» page a command is listed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyGroup {
    Everywhere,
    List,
    Compose,
    /// Run from the command palette in the main window.
    Other,
}

/// Why a key that no other command has does not suit a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyProblem {
    /// Copy, paste and cut.
    System,
    /// Ctrl+K opens the command palette.
    Palette,
    /// In the letter window the key types text.
    Letter,
}

/// The keys an agent gives a command, as it wrote them; an empty list takes all the command's keys off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeysChange {
    pub command: String,
    /// As the main window lists it, for the window's toast.
    pub title: String,
    pub keys: Vec<String>,
}

/// What a change of keys did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeysDone {
    /// What `undo` takes back; `None` when the command already had these keys.
    pub action: Option<u64>,
    /// The command's keys after the call, as Depesha saves them.
    pub keys: Vec<String>,
}

/// Why a command did not get the keys asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeysNotDone {
    /// The main window knows no such command.
    Unknown,
    Locked,
    /// A text that names no key, as the agent wrote it.
    Bad {
        key: String,
    },
    Problem {
        key: String,
        kind: KeyProblem,
    },
    /// The key of another command that works at the same time; it is never taken from it.
    Conflict {
        key: String,
        other: String,
        other_title: String,
    },
    /// Worded for the agent.
    Refused(String),
}

impl From<String> for KeysNotDone {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsChange {
    /// Open keys with checked values, as `Settings` stores them.
    pub settings: Vec<(String, Value)>,
    /// Built-in plugins other than the agents' own, and whether to switch each on.
    pub plugins: Vec<(String, bool)>,
}

/// What a change of settings did; empty when everything already was so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsDone {
    /// What `undo` takes back, when something changed.
    pub action: Option<u64>,
    /// Only the keys whose value really changed, in the order asked.
    pub settings: Vec<String>,
    /// The plugins that were switched, and whether each is on now.
    pub plugins: Vec<(String, bool)>,
}

/// What a call set apart from the mail, as the journal and the window tell it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum SetNote {
    Settings {
        settings: Vec<String>,
        plugins: Vec<PluginSwitch>,
    },
    Signature {
        /// An email, not an id: the journal shows it as it is.
        mailbox: String,
        name: String,
        change: SignatureChange,
    },
    Rule {
        email: String,
    },
    Keys {
        command: String,
        title: String,
        /// The keys in force after the call, as saved (`Mod+k`).
        keys: Vec<String>,
    },
    Mailbox {
        /// An email, not an id: the journal shows it as it is.
        mailbox: String,
        /// The names of the arguments whose value changed.
        fields: Vec<String>,
    },
    MailboxAdded {
        /// An email, not an id: the journal shows it as it is.
        mailbox: String,
    },
    MailboxSignIn {
        /// An email, not an id: the journal shows it as it is.
        mailbox: String,
        /// The names of the arguments given; a password is named, never shown.
        fields: Vec<String>,
    },
    MailboxRemoved {
        /// An email: the id of a removed mailbox names nothing.
        mailbox: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PluginSwitch {
    pub id: String,
    pub on: bool,
}

/// A draft an agent asked for; the app writes it with the mailbox's signature, quote and format.
#[derive(Clone, Debug)]
pub struct NewLetter {
    pub account_id: String,
    pub reply_to: Option<MessageRow>,
    pub reply_all: bool,
    pub forward: Option<MessageRow>,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub subject: String,
    /// Plain text: the window adds the signature and the quote.
    pub text: String,
    /// A draft this one takes the place of: the client's own, or another's that then goes to the Trash.
    pub replaces: Option<MessageRow>,
}

#[derive(Clone, Debug)]
pub struct Drafted {
    /// `None` when the server does not show the saved letter.
    pub row: Option<MessageRow>,
    /// What became of another's draft that this one replaced.
    pub old: Option<OldDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// Unix seconds: when the letter leaves.
    pub at: i64,
    /// The addresses the letter was queued to: to, cc and bcc.
    pub to: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OldDraft {
    /// `undo` takes the move back by this action, when it can.
    Trashed(Option<u64>),
    /// The draft is still in Drafts: it changed, was open, or the move failed.
    Kept,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Mark {
        seen: Option<bool>,
        flagged: Option<bool>,
        /// Spelled as the mailbox keeps it.
        add_label: Option<String>,
        remove_label: Option<String>,
    },
    Move(Target),
    /// Unix seconds.
    Snooze {
        until: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Archive,
    Inbox,
    Trash,
    Spam,
    /// The name of a folder as `list_mailboxes` gives it.
    Folder(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub letters: usize,
    /// What `undo` takes back, when it can be.
    pub action: Option<u64>,
    /// Why the other letters were left as they were: a phrase for the agent.
    pub left: Option<String>,
    /// The user allowed the change in answer to a question.
    pub asked: bool,
}

/// Why a change that may wait for the user's answer was not made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDone {
    Declined,
    /// The user did not answer in time.
    Unanswered,
    /// Why the change was refused, worded for the agent.
    Refused(String),
}

impl From<String> for NotDone {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

/// Who stands behind the From address of a letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sender {
    /// The user: a letter of Sent.
    User,
    /// A letter of Drafts: the user or an agent wrote it.
    Draft,
    /// The mailbox's own server vouched for the address.
    Confirmed,
    Unconfirmed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mailbox {
    pub id: String,
    pub name: String,
    pub email: String,
}

/// One entry of the journal the user sees: no arguments and no mail text.
#[derive(Clone, Debug)]
pub struct Call {
    pub client_id: String,
    pub client_name: String,
    pub tool: String,
    pub outcome: Outcome,
    /// The mailbox the call was limited to, by its id.
    pub mailbox: Option<String>,
    /// How many letters the call found or read.
    pub letters: u32,
    /// The action of the call that `undo` takes back.
    pub action: Option<u64>,
    /// Unix seconds.
    pub at: i64,
    pub took: Duration,
    /// Whom a letter the call sent went to.
    pub to: Option<SentTo>,
    /// What the call set apart from the mail.
    pub set: Option<SetNote>,
}

/// The recipients of a sent letter as the journal keeps them: the first address and how many others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SentTo {
    pub first: String,
    pub more: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Refused,
    Failed,
    /// The user said no to a question of the call.
    Declined,
    /// The user did not answer a question of the call in time.
    Unanswered,
    /// The user said yes to a question of the call, and the call did its work.
    Allowed,
    /// The client lacks the right to the tool.
    NoRight,
}
