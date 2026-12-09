//! MCP server of Depesha: a localhost listener that lets an agent read mail, put it in order and prepare drafts on the user's terms.

mod access;
mod changing;
mod drafting;
mod gate;
mod host;
mod letters;
mod reading;
mod server;
mod tools;

pub use access::{Client, Grant, Right, hash, issue};
pub use host::{
    BoxFuture, Call, Change, Changed, Drafted, Host, Mailbox, NewLetter, NotDone, OldDraft, Outcome, Sender, Sent,
    SentTo, Target,
};
pub use server::Server;
pub use tokio_util::sync::CancellationToken;
