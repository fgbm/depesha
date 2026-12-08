use std::time::Duration;

use crate::access::Client;

/// What the server needs from the application around it.
pub trait Host: Send + Sync + 'static {
    /// Read on every request, so a revoked token stops working at the next call.
    fn clients(&self) -> Vec<Client>;
    fn mailboxes(&self) -> Vec<Mailbox>;
    fn called(&self, call: Call);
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
