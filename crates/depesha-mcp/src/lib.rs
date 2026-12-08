//! MCP server of Depesha: a localhost listener that lets an agent read and, later, write mail on the user's terms.

mod access;
mod gate;
mod host;
mod server;
mod tools;

pub use access::{Client, Grant, Level, hash, issue};
pub use host::{Call, Host, Mailbox, Outcome};
pub use server::Server;
