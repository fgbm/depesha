use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use depesha_core::{
    domain::Addr,
    store::{MessageRow, Reader},
};
use serde::Serialize;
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
