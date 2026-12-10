//! MCP server of Depesha: a localhost listener that lets an agent read mail, put it in order and prepare drafts on the user's terms.

mod access;
mod changing;
mod drafting;
mod gate;
mod host;
mod keys;
mod letters;
mod mailboxes;
mod reading;
mod rules;
mod server;
mod settings;
mod sign_in;
mod signatures;
mod tools;

pub use access::{Client, Grant, Right, hash, issue};
pub use host::{
    BoxFuture, Call, Change, Changed, Drafted, Host, KeyGroup, KeyInfo, KeyProblem, KeysChange, KeysDone, KeysNotDone,
    Mailbox, MailboxAdded, MailboxChange, MailboxDone, MailboxLink, MailboxOwn, MailboxSignatures, MailboxState,
    MailboxView, NewLetter, NewMailbox, NewServers, NotDone, OldDraft, Outcome, Password, PluginSwitch, RuleChange,
    RuleDone, RuleView, Sender, Sent, SentTo, SetNote, SettingsChange, SettingsDone, SettingsView, SignInChange,
    SignatureChange, SignatureDone, SignatureView, SignatureWrite, Target, WaitingChange,
};
pub use rules::{RULES_LISTED, contact_address};
pub use server::Server;
pub use settings::{BuiltinPlugin, PLUGIN, builtin_plugins, is_open, open_keys};
pub use sign_in::UNENCRYPTED;
pub use signatures::no_signature;
pub use tokio_util::sync::CancellationToken;
