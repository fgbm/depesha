use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use depesha_core::store::{MessageRow, Reader};

use crate::access::Client;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// What the server needs from the application around it.
pub trait Host: Send + Sync + 'static {
    /// Read on every request, so a revoked token stops working at the next call.
    fn clients(&self) -> Vec<Client>;
    fn mailboxes(&self) -> Vec<Mailbox>;
    fn called(&self, call: Call);
    /// The mail; `None` while the app keeps it closed.
    fn reader(&self) -> Option<Arc<Reader>>;
    /// The whole letter, downloaded when the cache does not have it; the error is a phrase for the agent.
    fn raw(&self, row: &MessageRow) -> BoxFuture<Result<Vec<u8>, String>>;
    /// The mailbox's own server vouched for the letter's sender.
    fn confirmed(&self, row: &MessageRow, raw: &[u8]) -> bool;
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
    /// Unix seconds.
    pub at: i64,
    pub took: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Refused,
    Failed,
}
