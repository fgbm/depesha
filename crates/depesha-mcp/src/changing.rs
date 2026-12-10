use std::sync::Arc;

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone, Utc};
use depesha_core::{
    domain::FolderRole,
    store::{FolderInfo, MessageRow, Reader},
    visible,
};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    drafting::in_drafts,
    host::{Change, Changed, NotDone, Outcome, Sent, Target},
    letters,
    reading::{Env, Out, blocking, failed, text},
    tools::may_call,
};

const MOST_LETTERS: usize = 50;
const SOONEST: i64 = 60;
const LATEST: i64 = 365 * 24 * 3600;
// The app waits 5 minutes for the user's answer: QUESTION_WAIT.
pub(crate) const UNANSWERED: &str = "The user did not answer in 5 minutes.";
const DECLINED: &str = "The user declined.";
const NOTHING_DELETED: &str = "Nothing was deleted.";
const NOTHING_SENT: &str = "Nothing was sent.";
const NO_FOLDER: &str =
    "No such folder in this mailbox to move letters to. Call list_mailboxes, or use archive, inbox, trash or spam.";
const NOT_MOVABLE: &str = "A draft cannot be moved or snoozed. Nothing was changed.";
const NOT_ERASABLE: &str = "A draft is deleted with delete_drafts. Nothing was deleted.";
const NOT_ONE_FOLDER: &str = "Letters of one folder of one mailbox at a time. Nothing was deleted.";
const NOT_SENDABLE: &str = "That letter is not a draft: only a draft can be sent. Nothing was sent.";

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct MarkArgs {
    /// 1 to 50 letter ids, as the answers of search_letters or read_thread gave them.
    pub ids: Vec<String>,
    /// True marks the letters read, false unread.
    pub read: Option<bool>,
    /// True flags the letters, false takes the flag off.
    pub flagged: Option<bool>,
    /// A label that exists in the letters' mailboxes (see list_mailboxes). Labels cannot be made here.
    pub add_label: Option<String>,
    /// A label to take off the letters.
    pub remove_label: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct MoveArgs {
    /// 1 to 50 letter ids, as the answers of search_letters or read_thread gave them.
    pub ids: Vec<String>,
    /// archive, inbox, trash or spam, or the name of a folder of list_mailboxes when all letters are of one mailbox.
    pub to: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct SnoozeArgs {
    /// 1 to 50 letter ids, as the answers of search_letters or read_thread gave them.
    pub ids: Vec<String>,
    /// The user's local time as YYYY-MM-DD HH:MM: from a minute to a year ahead.
    pub until: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct DeleteArgs {
    /// 1 to 50 draft ids, as the answers of search_letters, read_thread or write_draft gave them.
    pub ids: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct SendArgs {
    /// The draft's id, as write_draft or search_letters gave it.
    pub id: String,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct ForeverArgs {
    /// 1 to 50 ids of letters of one folder of one mailbox, as the answers of search_letters or read_thread gave them.
    pub ids: Vec<String>,
}

/// Which folders the letters of a call may be in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kept {
    Anywhere,
    /// With the refusal for a draft.
    OutOfDrafts(&'static str),
    InDrafts,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct UndoArgs {
    /// The action number an earlier answer of this connection gave.
    pub action: u64,
}

fn single(rows: &[MessageRow]) -> Option<&str> {
    let first = rows.first()?.account_id.as_str();
    rows.iter().all(|r| r.account_id == first).then_some(first)
}

fn accounts_of(rows: &[MessageRow]) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    for row in rows {
        if !accounts.contains(&row.account_id) {
            accounts.push(row.account_id.clone());
        }
    }
    accounts
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 letter".to_owned()
    } else {
        format!("{n} letters")
    }
}

fn drafts(n: usize) -> String {
    if n == 1 {
        "1 draft".to_owned()
    } else {
        format!("{n} drafts")
    }
}

/// The sentence that ends the answer of a change `undo` can take back.
pub(crate) fn take_back(action: u64) -> String {
    format!(" To take it back, call undo with action {action}.")
}

/// `undo` is named only to an agent that may call it.
fn deleted(total: usize, changed: &Changed, undo: bool) -> String {
    let mut out = match (changed.letters, &changed.left) {
        (0, None) => "Nothing was deleted.".to_owned(),
        (0, Some(why)) => format!("Nothing was deleted. {why}"),
        (n, _) if n >= total => format!("Moved {} to the Trash.", drafts(n)),
        (n, Some(why)) => format!("Moved {n} of {} to the Trash. The rest stayed: {why}", drafts(total)),
        (n, None) => format!("Moved {n} of {} to the Trash.", drafts(total)),
    };
    if let Some(action) = changed.action.filter(|_| undo) {
        out.push_str(&take_back(action));
    }
    out
}

fn report(verb: &str, total: usize, changed: &Changed, until: Option<&str>) -> String {
    let when = until.map_or_else(String::new, |t| format!(" until {t}"));
    let mut out = match (changed.letters, &changed.left) {
        (0, None) => "The letters are already there.".to_owned(),
        (0, Some(why)) => format!("Nothing was done. {why}"),
        (n, _) if n >= total => format!("{verb} {}{when}.", count(n)),
        (n, Some(why)) => format!("{verb} {n} of {}{when}. The rest stayed: {why}", count(total)),
        (n, None) => format!("{verb} {n} of {}{when}. The rest were already there.", count(total)),
    };
    if let Some(action) = changed.action {
        out.push_str(&take_back(action));
    }
    out
}

/// Local time, to the minute, as unix seconds; the offset `letters::date` adds may follow, so a time an answer showed
/// can be given back. `name` is the argument the refusals name.
pub(crate) fn parse_until(wanted: &str, now: i64, name: &str) -> Result<i64, String> {
    let bad = || format!("{name} must be local time like 2026-12-12 09:00.");
    let wanted = wanted.trim().replacen('T', " ", 1);
    let at = if let Ok(at) = DateTime::parse_from_str(&wanted, "%Y-%m-%d %H:%M %:z") {
        at.timestamp()
    } else {
        let naive = NaiveDateTime::parse_from_str(&wanted, "%Y-%m-%d %H:%M").map_err(|_| bad())?;
        match Local.from_local_datetime(&naive) {
            LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at.timestamp(),
            LocalResult::None => {
                return Err("That time does not exist on the user's clock. Choose another.".to_owned());
            }
        }
    };
    if at < now + SOONEST {
        return Err(format!("{name} must be at least a minute ahead."));
    }
    if at > now + LATEST {
        return Err(format!("{name} must be within a year."));
    }
    Ok(at)
}

impl Env {
    pub(crate) async fn folders_of(
        &self,
        reader: &Arc<Reader>,
        accounts: Vec<String>,
    ) -> Result<Vec<FolderInfo>, String> {
        let reader = reader.clone();
        blocking(move || reader.folders(&accounts)).await?.map_err(failed)
    }

    /// The letters of `ids`, each once; one that cannot be had refuses the whole call.
    async fn rows_of(&self, reader: &Arc<Reader>, ids: &[String], kept: Kept) -> Result<Vec<MessageRow>, String> {
        if ids.is_empty() || ids.len() > MOST_LETTERS {
            return Err(format!("Give from 1 to {MOST_LETTERS} letter ids in one call."));
        }
        let mut rows: Vec<MessageRow> = Vec::new();
        let mut numbers: Vec<usize> = Vec::new();
        for (n, id) in ids.iter().enumerate() {
            let row = self
                .find(reader, id)
                .await
                .map_err(|why| format!("Letter number {} of ids: {why} Nothing was changed.", n + 1))?;
            if !rows.iter().any(|r| r.id == row.id) {
                rows.push(row);
                numbers.push(n + 1);
            }
        }
        if kept == Kept::Anywhere {
            return Ok(rows);
        }
        let folders = self.folders_of(reader, accounts_of(&rows)).await?;
        if let Kept::OutOfDrafts(why) = kept
            && rows.iter().any(|r| in_drafts(&folders, r))
        {
            return Err(why.to_owned());
        }
        let outside = rows.iter().zip(&numbers).find(|(r, _)| !in_drafts(&folders, r));
        if let (Kept::InDrafts, Some((_, n))) = (kept, outside) {
            return Err(format!(
                "Letter number {n} of ids is not a draft: only drafts can be deleted. Nothing was deleted."
            ));
        }
        Ok(rows)
    }

    /// `wanted` as every mailbox of `rows` spells it.
    async fn spelled(
        &self,
        reader: &Arc<Reader>,
        rows: &[MessageRow],
        wanted: Option<&str>,
    ) -> Result<Option<String>, String> {
        let Some(wanted) = wanted.map(str::trim) else {
            return Ok(None);
        };
        if wanted.is_empty() {
            return Err("A label name is empty.".to_owned());
        }
        let accounts = accounts_of(rows);
        let labels = {
            let (reader, accounts) = (reader.clone(), accounts.clone());
            blocking(move || reader.labels(&accounts)).await?.map_err(failed)?
        };
        let mut found: Option<&str> = None;
        for account in &accounts {
            let own = labels
                .iter()
                .find(|(a, l)| a == account && !l.stripping && l.name.to_lowercase() == wanted.to_lowercase())
                .map(|(_, l)| l.name.as_str())
                .ok_or_else(|| {
                    format!(
                        "Mailbox {} has no such label. Call list_mailboxes to see its labels. Nothing was changed.",
                        self.email_of(account)
                    )
                })?;
            if found.is_some_and(|f| f != own) {
                return Err(
                    "The label is spelled differently in these mailboxes. Change them one mailbox at a time."
                        .to_owned(),
                );
            }
            found = Some(own);
        }
        Ok(found.map(str::to_owned))
    }

    async fn target(&self, reader: &Arc<Reader>, rows: &[MessageRow], to: &str) -> Result<Target, String> {
        let to = to.trim();
        match to.to_lowercase().as_str() {
            "archive" => return Ok(Target::Archive),
            "inbox" => return Ok(Target::Inbox),
            "trash" => return Ok(Target::Trash),
            "spam" => return Ok(Target::Spam),
            _ => {}
        }
        let Some(account) = single(rows) else {
            return Err("A folder name works for the letters of one mailbox. Use archive, inbox, trash or spam, or move one mailbox at a time.".to_owned());
        };
        let folders = self.folders_of(reader, vec![account.to_owned()]).await?;
        let open: Vec<_> = folders
            .iter()
            .map(|f| &f.folder)
            .filter(|f| {
                f.selectable && !f.hidden && matches!(f.role, None | Some(FolderRole::Inbox | FolderRole::Archive))
            })
            .collect();
        if let Some(f) = open.iter().find(|f| f.name == to) {
            return Ok(Target::Folder(f.name.clone()));
        }
        let titled: Vec<_> = open
            .iter()
            .filter(|f| f.display_name.to_lowercase() == to.to_lowercase())
            .collect();
        match titled.as_slice() {
            [one] => Ok(Target::Folder(one.name.clone())),
            _ => Err(NO_FOLDER.to_owned()),
        }
    }

    async fn apply(&self, rows: Vec<MessageRow>, change: Change, verb: &str, until: Option<&str>) -> Out {
        let (total, mailbox) = (rows.len(), single(&rows).map(str::to_owned));
        if let Some(id) = &mailbox {
            self.note.mailbox(id);
        }
        let changed = self.host.change(&self.grant, rows, change).await?;
        self.note.letters(changed.letters);
        self.note.action(changed.action);
        text(report(verb, total, &changed, until))
    }

    pub async fn mark_letters(&self, args: MarkArgs) -> Out {
        if args.read.is_none() && args.flagged.is_none() && args.add_label.is_none() && args.remove_label.is_none() {
            return Err("Say what to change: read, flagged, add_label or remove_label.".to_owned());
        }
        let reader = self.reader()?;
        let rows = self.rows_of(&reader, &args.ids, Kept::Anywhere).await?;
        let add_label = self.spelled(&reader, &rows, args.add_label.as_deref()).await?;
        let remove_label = self.spelled(&reader, &rows, args.remove_label.as_deref()).await?;
        let change = Change::Mark {
            seen: args.read,
            flagged: args.flagged,
            add_label,
            remove_label,
        };
        self.apply(rows, change, "Changed", None).await
    }

    pub async fn move_letters(&self, args: MoveArgs) -> Out {
        let reader = self.reader()?;
        let rows = self.rows_of(&reader, &args.ids, Kept::OutOfDrafts(NOT_MOVABLE)).await?;
        let target = self.target(&reader, &rows, &args.to).await?;
        self.apply(rows, Change::Move(target), "Moved", None).await
    }

    pub async fn snooze_letters(&self, args: SnoozeArgs) -> Out {
        let until = parse_until(&args.until, Utc::now().timestamp(), "until")?;
        let reader = self.reader()?;
        let rows = self.rows_of(&reader, &args.ids, Kept::OutOfDrafts(NOT_MOVABLE)).await?;
        let shown = visible::line(&letters::date(until));
        self.apply(rows, Change::Snooze { until }, "Snoozed", Some(&shown))
            .await
    }

    pub async fn delete_drafts(&self, args: DeleteArgs) -> Out {
        let reader = self.reader()?;
        let rows = self.rows_of(&reader, &args.ids, Kept::InDrafts).await?;
        let total = rows.len();
        if let Some(id) = single(&rows) {
            self.note.mailbox(id);
        }
        match self.host.delete_drafts(&self.grant, rows, self.cancelled.clone()).await {
            Ok(changed) => {
                self.note.letters(changed.letters);
                self.note.action(changed.action);
                if changed.asked {
                    self.note.outcome(Outcome::Allowed);
                }
                text(deleted(total, &changed, may_call(&self.grant, "undo")))
            }
            Err(why) => Err(self.not_done(total, why, NOTHING_DELETED)),
        }
    }

    pub async fn send_draft(&self, args: SendArgs) -> Out {
        let reader = self.reader()?;
        let row = self.find(&reader, &args.id).await?;
        let folders = self.folders_of(&reader, vec![row.account_id.clone()]).await?;
        if !in_drafts(&folders, &row) {
            return Err(NOT_SENDABLE.to_owned());
        }
        self.note.mailbox(&row.account_id);
        match self.host.send_draft(&self.grant, row, self.cancelled.clone()).await {
            Ok(Sent { at, to }) => {
                self.note.letters(1);
                self.note.recipients(&to);
                self.note.outcome(Outcome::Allowed);
                let leaves = visible::line(&letters::date(at));
                text(format!(
                    "Queued. It leaves {leaves} unless the user cancels it first; until then it waits in the Outbox."
                ))
            }
            Err(why) => Err(self.not_done(1, why, NOTHING_SENT)),
        }
    }

    pub async fn delete_forever(&self, args: ForeverArgs) -> Out {
        let reader = self.reader()?;
        let rows = self
            .rows_of(&reader, &args.ids, Kept::OutOfDrafts(NOT_ERASABLE))
            .await?;
        let (account, folder) = rows
            .first()
            .map(|r| (r.account_id.clone(), r.folder.clone()))
            .unwrap_or_default();
        if rows.iter().any(|r| r.account_id != account || r.folder != folder) {
            return Err(NOT_ONE_FOLDER.to_owned());
        }
        let total = rows.len();
        self.note.mailbox(&account);
        match self
            .host
            .delete_forever(&self.grant, rows, self.cancelled.clone())
            .await
        {
            Ok(erased) => {
                self.note.letters(erased);
                self.note.outcome(Outcome::Allowed);
                text(if erased < total {
                    format!("Deleted {erased} of {} for good. The rest stayed.", count(total))
                } else {
                    format!("Deleted {} for good.", count(erased))
                })
            }
            Err(why) => Err(self.not_done(total, why, NOTHING_DELETED)),
        }
    }

    /// Returns why the change was not made, for the agent, and journals the user's no or missing answer.
    fn not_done(&self, total: usize, why: NotDone, nothing: &str) -> String {
        let (outcome, why) = match why {
            NotDone::Refused(why) => return why,
            NotDone::Declined => (Outcome::Declined, DECLINED),
            NotDone::Unanswered => (Outcome::Unanswered, UNANSWERED),
        };
        self.note.outcome(outcome);
        self.note.letters(total);
        format!("{why} {nothing}")
    }

    pub async fn undo(&self, args: UndoArgs) -> Out {
        self.host.undo(&self.grant, args.action).await?;
        text("Taken back.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(letters: usize, action: Option<u64>, left: Option<&str>) -> Changed {
        Changed {
            letters,
            action,
            left: left.map(str::to_owned),
            asked: false,
        }
    }

    #[test]
    fn the_report_counts_and_names_the_undo() {
        assert_eq!(
            report("Moved", 12, &changed(12, Some(7), None), None),
            "Moved 12 letters. To take it back, call undo with action 7."
        );
        assert_eq!(report("Changed", 1, &changed(1, None, None), None), "Changed 1 letter.");
        assert_eq!(
            report("Moved", 12, &changed(7, Some(7), Some("It failed.")), None),
            "Moved 7 of 12 letters. The rest stayed: It failed. To take it back, call undo with action 7."
        );
        assert_eq!(
            report("Moved", 3, &changed(0, None, None), None),
            "The letters are already there."
        );
        assert_eq!(
            report("Snoozed", 3, &changed(3, None, None), Some("2026-12-12 09:00 +03:00")),
            "Snoozed 3 letters until 2026-12-12 09:00 +03:00."
        );
    }

    #[test]
    fn a_deletion_names_undo_only_to_an_agent_that_may_call_it() {
        assert_eq!(
            deleted(2, &changed(2, Some(7), None), true),
            "Moved 2 drafts to the Trash. To take it back, call undo with action 7."
        );
        assert_eq!(
            deleted(1, &changed(1, Some(7), None), false),
            "Moved 1 draft to the Trash."
        );
        assert_eq!(
            deleted(3, &changed(1, Some(7), Some("It failed.")), false),
            "Moved 1 of 3 drafts to the Trash. The rest stayed: It failed."
        );
        assert_eq!(deleted(1, &changed(0, None, None), true), "Nothing was deleted.");
    }

    #[test]
    fn a_time_is_checked_against_now() {
        let now = Utc::now().timestamp();
        let local = |secs: i64| {
            Local
                .timestamp_opt(now + secs, 0)
                .unwrap()
                .format("%Y-%m-%d %H:%M")
                .to_string()
        };
        assert!(parse_until(&local(-86400), now, "until").is_err());
        assert!(parse_until(&local(30), now, "until").is_err());
        assert!(parse_until(&local(2 * 365 * 86400), now, "until").is_err());
        assert_eq!(
            parse_until("tomorrow", now, "until"),
            Err("until must be local time like 2026-12-12 09:00.".to_owned())
        );
        assert!(parse_until(&local(86400), now, "until").is_ok());
        assert!(parse_until(&local(86400).replacen(' ', "T", 1), now, "until").is_ok());
    }

    #[test]
    fn a_time_an_answer_showed_is_read_back_as_the_same_time() {
        let now = Utc::now().timestamp();
        let at = (now + 86400) / 60 * 60;
        assert_eq!(parse_until(&letters::date(at), now, "until"), Ok(at));
        assert_eq!(
            parse_until("2030-01-01 09:00 +00:00", 1_893_456_000, "until"),
            Ok(1_893_488_400)
        );
        assert!(parse_until(&letters::date(now - 3600), now, "until").is_err());
    }
}
