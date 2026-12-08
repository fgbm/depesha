//! MCP server of Depesha: a localhost listener that lets an agent read mail and put it in order on the user's terms.

mod access;
mod changing;
mod gate;
mod host;
mod letters;
mod reading;
mod server;
mod tools;

pub use access::{Client, Grant, Level, hash, issue};
pub use host::{BoxFuture, Call, Change, Changed, Host, Mailbox, Outcome, Sender, Target};
pub use server::Server;
