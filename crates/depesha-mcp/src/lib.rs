//! MCP server of Depesha: a localhost listener that lets an agent read mail, put it in order and prepare drafts on the user's terms.

mod access;
mod changing;
mod drafting;
mod gate;
mod host;
mod letters;
mod mailboxes;
mod reading;
mod rules;
mod server;
mod settings;
mod signatures;
mod tools;

pub use access::{Client, Grant, Right, hash, issue};
pub use host::{
    BoxFuture, Call, Change, Changed, Drafted, Host, Mailbox, MailboxChange, MailboxDone, MailboxLink, MailboxOwn,
    MailboxSignatures, MailboxState, MailboxView, NewLetter, NotDone, OldDraft, Outcome, PluginSwitch, RuleChange,
    RuleDone, RuleView, Sender, Sent, SentTo, SetNote, SettingsChange, SettingsDone, SettingsView, SignatureChange,
    SignatureDone, SignatureView, SignatureWrite, Target, WaitingChange,
};
pub use rules::{RULES_LISTED, contact_address};
pub use server::Server;
pub use settings::{BuiltinPlugin, PLUGIN, builtin_plugins, is_open, open_keys};
pub use signatures::no_signature;
pub use tokio_util::sync::CancellationToken;
