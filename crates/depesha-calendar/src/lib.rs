//! The calendar of Depesha: meetings are not mail, so they live outside the mail core.

pub mod caldav;
pub mod ews;
mod ical;
mod rule;

pub use ical::events_in;

use depesha_core::calendar::{Party, Wall};
use serde::{Deserialize, Serialize};

/// A meeting of one of a mailbox's calendars in the window asked for. Exchange gives its walls in
/// UTC; a CalDAV meeting keeps its own wall clock, with `offset` from its `VTIMEZONE` or `None` when unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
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
    /// On Exchange `start` and `end` of such a meeting are the UTC instants of the mailbox's
    /// midnights, with their own `all_day` false. The days run from the local midnight nearest to
    /// `start` to the one nearest to `end`. That is a day off when the mailbox's and the reader's
    /// zones are 12 h or more apart.
    pub all_day: bool,
    pub location: Option<String>,
    /// The way into the meeting's call, which «Подключиться» opens: see
    /// [`depesha_core::calendar::meeting_link`].
    pub link: Option<String>,
    /// Plain text: the card shows it as text and makes only its addresses links.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Mine {
    Organizer,
    Unanswered,
    Accepted,
    Tentative,
    Declined,
    Unknown,
}

/// What says a meeting is cancelled, which tells how much of it a removal takes off its calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelledBy {
    /// The meeting's own flag on its server; an occurrence of a series carries the series' flag.
    Server,
    /// A letter of its mailbox. A letter about one occurrence is not indexed, so a letter cancels
    /// a whole meeting or series.
    Letter,
}

/// Whether the letters of its mailbox may cancel the meeting `e`: for the organizer only the
/// server tells, as a cancellation sent to one removed attendee carries the meeting's UID too.
pub fn letters_may_cancel(e: &Event) -> bool {
    !e.cancelled && e.mine != Mine::Organizer
}

/// The rule by which the calendar's listing and a removal both hold a meeting cancelled.
/// `letter` is the `SEQUENCE` of the newest letter about the meeting's UID in its mailbox, when
/// that letter is a cancellation.
pub fn cancelled_by(e: &Event, letter: Option<u32>) -> Option<CancelledBy> {
    if e.cancelled {
        return Some(CancelledBy::Server);
    }
    // A cancellation of an older version than the server's does not cancel a re-invitation whose
    // letter is gone. One of the same version does: the server may have taken the cancellation
    // without flagging the meeting. An exception of an Exchange series may carry its own version,
    // above the series', and a `CalendarView` has no cheap way to the series' one, so a
    // cancellation of the whole series may leave that occurrence held.
    let by_letter =
        letters_may_cancel(e) && letter.is_some_and(|version| e.sequence.is_none_or(|held| version >= held));
    by_letter.then_some(CancelledBy::Letter)
}
