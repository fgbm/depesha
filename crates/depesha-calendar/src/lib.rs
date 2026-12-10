//! The calendar of Depesha: meetings are not mail, so they live outside the mail core.

pub mod caldav;
pub mod ews;
mod ical;
mod rule;

pub use ical::events_in;

use depesha_core::calendar::{Party, Wall};
use serde::Serialize;

/// A meeting of one of a mailbox's calendars in the window asked for. Exchange gives its walls in
/// UTC; a CalDAV meeting keeps its own wall clock, with `offset` from its `VTIMEZONE` or `None` when unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct Event {
    pub account_id: String,
    /// EWS `ItemId`, or the CalDAV href with `#` and the `RECURRENCE-ID` of the occurrence; for a
    /// repeated meeting, of this occurrence.
    pub id: String,
    /// The version of the item `id` names, which a change of the meeting must refer to: the EWS
    /// `ChangeKey`, or the ETag of the CalDAV object that holds the meeting.
    pub change_key: Option<String>,
    pub uid: Option<String>,
    pub title: String,
    pub start: Wall,
    pub end: Wall,
    pub all_day: bool,
    pub location: Option<String>,
    /// The way into the meeting's call, which «Подключиться» opens: see
    /// [`depesha_core::calendar::meeting_link`].
    pub link: Option<String>,
    pub description: Option<String>,
    pub organizer: Option<Party>,
    pub mine: Mine,
    pub cancelled: bool,
    /// The CalDAV href or the EWS folder id of the calendar the meeting comes from, as given to
    /// [`caldav::CalDav::events`] or [`ews::events`].
    pub calendar: Option<String>,
    /// The version of the meeting, its iCalendar `SEQUENCE`; none when the server gives none. Only
    /// the check of cancelling letters reads it, so the plugin is not sent it.
    #[serde(skip)]
    pub sequence: Option<u32>,
}

/// What the mailbox's owner is to the meeting: its organizer, or what they answered the invitation with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mine {
    Organizer,
    Unanswered,
    Accepted,
    Tentative,
    Declined,
    Unknown,
}
