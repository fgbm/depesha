// Generated from the Rust structs by `scripts/gen-types.sh` (#143). Do not edit by hand:
// change the Rust type and run the script; the test `generated_types_are_current` checks it.

import type { Answer, Party, Wall } from "@depesha/plugin-api";

export type CalendarOf = { account_id: string, 
/**
 * The path on the mailbox's CalDAV server or the EWS folder id, as `Event::calendar` gives it.
 */
href: string, name: string, };

export type CertProblem = { host: string, 
/**
 * Why, in English; the words the user reads are made from `why` (or this, for `Other`).
 */
reason: string, why: CertWhy, 
/**
 * SHA-256 of the DER certificate, lowercase hex; this is what gets pinned.
 */
sha256: string, subject: string, issuer: string, not_after: number | null, };

export type CertWhy = "Expired" | "NotYetValid" | "UnknownIssuer" | "WrongName" | "Revoked" | "Failed" | "Other";

export type CmdError = { kind: ErrorKind, message: string, cert?: CertProblem | null, };

export type ErrorKind = "certificate" | "no-tls" | "auth" | "not-found" | "too-large" | "imap-unavailable" | "rate-limited" | "paused" | "cache-too-new" | "folder-changed" | "no-rights" | "network" | "other" | "io" | "extension" | "bad-request" | "input" | "keyring" | "save-folder" | "dangerous" | "unsupported" | "print" | "cancelled" | "window" | "not-a-file" | "not-a-picture" | "update" | "not-chosen" | "copy-filed" | "superseded";

export type Event = { account_id: string, 
/**
 * EWS `ItemId`, or the CalDAV href with `#` and the `RECURRENCE-ID` of the occurrence; for a
 * repeated meeting, of this occurrence.
 */
id: string, 
/**
 * The version of the item `id` names, which a change of the meeting must refer to: the EWS
 * `ChangeKey`, or the ETag of the CalDAV object that holds the meeting.
 */
change_key: string | null, uid: string | null, title: string, start: Wall, end: Wall, 
/**
 * On Exchange `start` and `end` of such a meeting are the UTC instants of the mailbox's
 * midnights, with their own `all_day` false. The days run from the local midnight nearest to
 * `start` to the one nearest to `end`. That is a day off when the mailbox's and the reader's
 * zones are 12 h or more apart.
 */
all_day: boolean, location: string | null, 
/**
 * The way into the meeting's call, which «Подключиться» opens: see
 * [`depesha_core::calendar::meeting_link`].
 */
link: string | null, 
/**
 * Plain text: the card shows it as text and makes only its addresses links.
 */
description: string | null, organizer: Party | null, mine: Mine, cancelled: boolean, 
/**
 * The CalDAV href or the EWS folder id of the calendar the meeting comes from, as given to
 * [`caldav::CalDav::events`] or [`ews::events`].
 */
calendar: string | null, };

export type Failed = { account_id: string, 
/**
 * The name of the calendar that did not answer; null when the whole mailbox did not.
 */
calendar: string | null, 
/**
 * That calendar's href, as `Event::calendar` gives it.
 */
href: string | null, error: CmdError, };

export type Kind = "exchange" | "yandex" | "google";

export type MeetingLetter = { message_id: string, answerable: boolean, answer: Answer | null, };

export type Mine = "organizer" | "unanswered" | "accepted" | "tentative" | "declined" | "unknown";

export type Reminder = { title: string, body: string, 
/**
 * The way into the meeting's call, a web link.
 */
link: string | null, };

export type Span = { events: Array<Event>, 
/**
 * Mailboxes and calendars that did not answer: one does not hide the meetings of the others.
 */
failed: Array<Failed>, 
/**
 * Every calendar of the mailboxes asked, hidden ones too, in the server's order: a calendar
 * keeps its place among its mailbox's, and so its shade, whatever is ticked.
 */
calendars: Array<CalendarOf>, };

export type State = "ready" | "needs_password" | "needs_access" | "refused";

export type Status = { account_id: string, kind: Kind, state: State, };

