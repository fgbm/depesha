// Generated from the Rust structs by `scripts/gen-types.sh` (#143). Do not edit by hand:
// change the Rust type and run the script; the test `generated_types_are_current` checks it.

import type { Addr } from "@depesha/plugin-api";

export type ChangeShown = { what: SignInPart, 
/**
 * A server as `host:port tls`, or the URL of Exchange.
 */
before: string, after: string, };

export type DraftCopy = { id: number, message_id: string, };

export type McpClient = { id: string, name: string, rights: Array<Right>, accounts: Array<string>, created_at: number, seen_at: number | null, };

export type McpDraft = { ask: number, client: string, account_id: string, reply_to: number | null, reply_all: boolean, forward: number | null, to: Array<Addr>, cc: Array<Addr>, subject: string, text: string, replace: DraftCopy | null, 
/**
 * An agent revised a draft it did not write: `replace` is null, and the backend moves the old copy to Trash
 * after the save.
 */
old_to_trash: boolean, };

export type McpEntry = { id: number, at: number, client: string, tool: string, mailbox: string | null, letters: number, 
/**
 * `allowed`: the user said yes to the call's question and it did its work; `no_right`: the client lacks the
 * tool's right.
 */
outcome: McpOutcome, 
/**
 * The number `undo` takes this call back by, while that is still possible.
 */
undo: number | null, 
/**
 * Whom the letter of a done `send_draft` went to.
 */
to: SentTo | null, 
/**
 * What a done call changed apart from the mail: settings and plugins, a signature, a contact's rule or a mailbox.
 * Null for a refused call, a call that changed nothing, or a read.
 */
set: SetNote | null, };

export type McpErased = { client: string, letters: number, };

export type McpKeys = { ask: number, } & ({ "op": "list" } | { "op": "check", command: string, keys: Array<string>, });

export type McpMoved = { action: number | null, client: string, letters: number, to: MovedTo, folder: MovedFolder | null, 
/**
 * Unix seconds.
 */
until: number | null, 
/**
 * Drafts deleted, not letters moved; `to` is then `trash`.
 */
drafts: boolean, };

export type McpOutcome = "done" | "refused" | "failed" | "undone" | "declined" | "unanswered" | "allowed" | "no_right";

export type McpQuestion = { id: number, client: string, 
/**
 * Unix seconds.
 */
at: number, 
/**
 * Unix seconds: the question ends unanswered then.
 */
until: number, } & ({ "kind": "delete_drafts", count: number, 
/**
 * Of the first five drafts; "" for no subject.
 */
subjects: Array<string>, } | { "kind": "delete_forever", count: number, account_id: string, 
/**
 * As the cache stores it.
 */
folder: string, 
/**
 * Capped at three, whatever `count` says.
 */
letters: Array<Shown>, } | { "kind": "send_draft", account_id: string, copy: DraftCopy, } | { "kind": "remove_mailbox", account_id: string, email: string, 
/**
 * The letters of the mailbox waiting in the Outbox: they go with it.
 */
outbox: number, } | { "kind": "change_sign_in", account_id: string, email: string, changes: Array<ChangeShown>, });

export type McpSend = { ask: number, client: string, account_id: string, copy: DraftCopy, };

export type McpSet = { action: number | null, client: string, } & ({ "what": "settings", settings: Array<string>, plugins: Array<PluginSwitch>, } | { "what": "signature", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, name: string, change: SignatureChange, } | { "what": "rule", email: string, } | { "what": "keys", command: string, title: string, 
/**
 * The keys in force after the call, as saved (`Mod+k`).
 */
keys: Array<string>, } | { "what": "mailbox", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, 
/**
 * The names of the arguments whose value changed.
 */
fields: Array<string>, } | { "what": "mailbox_added", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, } | { "what": "mailbox_sign_in", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, 
/**
 * The names of the arguments given; a password is named, never shown.
 */
fields: Array<string>, } | { "what": "mailbox_removed", 
/**
 * An email: the id of a removed mailbox names nothing.
 */
mailbox: string, });

export type McpState = { status: McpStatus, error: string | null, port: number, url: string, clients: Array<McpClient>, journal: Array<McpEntry>, 
/**
 * The oldest first: the window shows the first.
 */
questions: Array<McpQuestion>, };

export type McpStatus = "off" | "running" | "busy" | "failed";

export type McpUnmade = { client: string, kind: QuestionKind, 
/**
 * Only with the two kinds about a mailbox.
 */
email?: string, };

export type MovedFolder = { account_id: string | null, 
/**
 * As the server knows it.
 */
name: string, };

export type MovedTo = "archive" | "inbox" | "trash" | "spam" | "snoozed" | "folder";

export type PluginSwitch = { id: string, on: boolean, };

export type Question = { "kind": "delete_drafts", count: number, 
/**
 * Of the first five drafts; "" for no subject.
 */
subjects: Array<string>, } | { "kind": "delete_forever", count: number, account_id: string, 
/**
 * As the cache stores it.
 */
folder: string, 
/**
 * Capped at three, whatever `count` says.
 */
letters: Array<Shown>, } | { "kind": "send_draft", account_id: string, copy: DraftCopy, } | { "kind": "remove_mailbox", account_id: string, email: string, 
/**
 * The letters of the mailbox waiting in the Outbox: they go with it.
 */
outbox: number, } | { "kind": "change_sign_in", account_id: string, email: string, changes: Array<ChangeShown>, };

export type QuestionKind = "delete_drafts" | "delete_forever" | "send_draft" | "remove_mailbox" | "change_sign_in";

export type Right = "read" | "order" | "drafts" | "others_drafts" | "send" | "delete_forever" | "settings" | "mailboxes";

export type SentTo = { first: string, more: number, };

export type SetNote = { "what": "settings", settings: Array<string>, plugins: Array<PluginSwitch>, } | { "what": "signature", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, name: string, change: SignatureChange, } | { "what": "rule", email: string, } | { "what": "keys", command: string, title: string, 
/**
 * The keys in force after the call, as saved (`Mod+k`).
 */
keys: Array<string>, } | { "what": "mailbox", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, 
/**
 * The names of the arguments whose value changed.
 */
fields: Array<string>, } | { "what": "mailbox_added", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, } | { "what": "mailbox_sign_in", 
/**
 * An email, not an id: the journal shows it as it is.
 */
mailbox: string, 
/**
 * The names of the arguments given; a password is named, never shown.
 */
fields: Array<string>, } | { "what": "mailbox_removed", 
/**
 * An email: the id of a removed mailbox names nothing.
 */
mailbox: string, };

export type Shown = { 
/**
 * Empty when the letter has none.
 */
subject: string, 
/**
 * The sender's name, or the address when there is none.
 */
from: string, };

export type SignInPart = "imap" | "smtp" | "exchange" | "username" | "password";

export type SignatureChange = "added" | "changed" | "deleted";

