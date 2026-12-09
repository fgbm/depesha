//! The meetings of the Exchange mailboxes for the calendar plugin.

use std::collections::HashMap;

use chrono::DateTime;
use depesha_calendar::Event;
use depesha_core::ErrorKind;
use depesha_core::account::Account;
use depesha_core::ews::Session;
use depesha_core::mail::Conn;
use serde::Serialize;

use crate::error::{CmdError, CmdResult};
use crate::state::{AppState, lock};
use crate::tr;

/// An EWS session per account id, kept between calls; one that failed is dropped.
#[derive(Default)]
pub struct Service {
    sessions: tokio::sync::Mutex<HashMap<String, Session>>,
}

#[derive(Debug, Serialize)]
pub struct Week {
    pub events: Vec<Event>,
    /// Mailboxes that did not answer: one does not hide the meetings of the others.
    pub failed: Vec<Failed>,
}

#[derive(Debug, Serialize)]
pub struct Failed {
    pub account_id: String,
    pub error: CmdError,
}

/// The meetings between `from` and `to` (unix seconds) of every Exchange mailbox.
pub async fn events(state: &AppState, from: i64, to: i64) -> CmdResult<Week> {
    let (Some(from), Some(to)) = (DateTime::from_timestamp(from, 0), DateTime::from_timestamp(to, 0)) else {
        return Err(window_error());
    };
    if from >= to {
        return Err(window_error());
    }
    let accounts: Vec<Account> = lock(&state.config)
        .accounts
        .iter()
        .filter(|a| a.ews.is_some())
        .cloned()
        .collect();
    state
        .calendar
        .sessions
        .lock()
        .await
        .retain(|id, _| accounts.iter().any(|a| a.id == *id));
    let mut week = Week {
        events: Vec::new(),
        failed: Vec::new(),
    };
    for account in &accounts {
        // Taken out for the call: a call made meanwhile opens a session of its own instead of waiting.
        let kept = state.calendar.sessions.lock().await.remove(&account.id);
        let session = match kept {
            Some(s) => Ok(Some(s)),
            None => state.connect(account).await.map(|conn| match conn {
                Conn::Ews(s) => Some(s),
                Conn::Imap(_) => None,
            }),
        };
        let mut session = match session {
            Ok(Some(s)) => s,
            // An account with `ews` set always connects over EWS.
            Ok(None) => continue,
            Err(e) => {
                week.failed.push(Failed {
                    account_id: account.id.clone(),
                    error: e.into(),
                });
                continue;
            }
        };
        match depesha_calendar::ews::events(&mut session, &account.id, from, to).await {
            Ok(events) => {
                week.events.extend(events);
                state.calendar.sessions.lock().await.insert(account.id.clone(), session);
            }
            Err(e) => week.failed.push(Failed {
                account_id: account.id.clone(),
                error: e.into(),
            }),
        }
    }
    Ok(week)
}

fn window_error() -> CmdError {
    CmdError::new(
        ErrorKind::BadRequest,
        tr!("the period of the calendar is wrong", "период календаря задан неверно"),
    )
}
