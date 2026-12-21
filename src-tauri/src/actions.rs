//! What is done with letters on the user's or an agent's word: moving, erasing, snoozing, flags, labels and the
//! undo. The window commands and the MCP server call these.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use depesha_core::domain::{FlagChange, FolderRole};
use depesha_core::port::MailQueue;
use depesha_core::snooze;
use depesha_core::store::{MessageRow, Snooze};
use depesha_core::{Error, best_effort};
use serde::{Deserialize, Serialize};

use crate::error::{CmdError, CmdResult};
use crate::lang::pick;
use crate::state::AppState;
use crate::tr;
use crate::worker::{self, Output, Queue, Work};

/// Message rows by (account, folder, UIDVALIDITY) for server operations: the worker
/// refuses UIDs of a folder renumbered since they were read.
fn group_rows(state: &AppState, ids: &[i64]) -> CmdResult<BTreeMap<(String, String, u32), Vec<MessageRow>>> {
    let mut groups: BTreeMap<(String, String, u32), Vec<MessageRow>> = BTreeMap::new();
    for (r, validity) in state.store.get_many_at(ids)? {
        groups
            .entry((r.account_id.clone(), r.folder.clone(), validity))
            .or_default()
            .push(r);
    }
    Ok(groups)
}

/// What a move did, so it can be undone. Messages are found again by Message-ID.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Moved {
    pub(crate) account_id: String,
    from: String,
    to: String,
    pub(crate) message_ids: Vec<String>,
    /// The waits the move touched: their Message-IDs, so an undo parks them again.
    #[serde(default)]
    waits: Vec<String>,
    /// The letters that were unread when the action marked them read: an undo makes them
    /// unread again.
    #[serde(default)]
    unseen: Vec<String>,
    /// The snoozes the move dropped (a snoozed letter brought back or moved by hand): an
    /// undo sets them again, for the same time.
    #[serde(default)]
    snoozed: Vec<Snooze>,
}

/// The letters an action is about, among the rows it moves (the rest of their
/// conversations moves along but is not marked read). `None`: the action reads nothing.
type Acted<'a> = Option<&'a HashSet<i64>>;

/// Of the rows `(id, uid, read, Message-ID)` a move takes, what the action reads: the UIDs
/// it marks `\Seen`, and the Message-IDs of those that were unread (an undo restores them).
fn split_acted<'a>(
    rows: impl Iterator<Item = (i64, u32, bool, Option<&'a str>)>,
    acted: Acted<'_>,
) -> (Vec<u32>, Vec<String>) {
    let mut seen = Vec::new();
    let mut unseen = Vec::new();
    for (id, uid, read, message_id) in rows {
        if !acted.is_some_and(|a| a.contains(&id)) {
            continue;
        }
        seen.push(uid);
        if let (false, Some(mid)) = (read, message_id) {
            unseen.push(mid.to_owned());
        }
    }
    (seen, unseen)
}

/// What an undo moves back, in two runs: the letters the action marked read go back
/// unread, the others as they are.
fn undo_runs(m: &Moved) -> [(Vec<String>, bool); 2] {
    let (unread, read) = m.message_ids.iter().cloned().partition(|id| m.unseen.contains(id));
    [(read, false), (unread, true)]
}

pub(crate) async fn move_group(
    state: &AppState,
    (account_id, from, validity): &(String, String, u32),
    rows: &[MessageRow],
    to: &str,
    acted: Acted<'_>,
) -> CmdResult<Moved> {
    let (seen, unseen) = split_acted(
        rows.iter()
            .map(|r| (r.id, r.uid, r.flags.seen, r.message_id.as_deref())),
        acted,
    );
    state
        .worker(account_id)?
        .run(Work::Move {
            from: from.to_owned(),
            validity: *validity,
            uids: rows.iter().map(|r| r.uid).collect(),
            to: to.to_owned(),
            seen,
        })
        .await?;
    let message_ids: Vec<String> = rows.iter().filter_map(|r| r.message_id.clone()).collect();
    // Kept so an undo can park the waits and set the snoozes again.
    let (waits, snoozed) = left_folder(&state.store, account_id, from, &message_ids)?;
    if !waits.is_empty() || !snoozed.is_empty() {
        state.emit("counters-changed", serde_json::json!({}));
    }
    Ok(Moved {
        account_id: account_id.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
        message_ids,
        waits,
        unseen,
        snoozed,
    })
}

/// Letters gone from `folder`, moved or erased: their waits end, or the rest of a wait comes
/// back, and their snoozes are dropped, as a snoozed letter moved by hand stays where it was put.
/// Answers the Message-IDs of the waits touched and the snoozes dropped.
fn left_folder(
    store: &depesha_core::store::Store,
    account_id: &str,
    folder: &str,
    message_ids: &[String],
) -> depesha_core::Result<(Vec<String>, Vec<Snooze>)> {
    let waits = store.followups_left(account_id, folder, message_ids, chrono::Utc::now().timestamp())?;
    let snoozed = store.snooze_drop_in_folder(account_id, folder, message_ids)?;
    Ok((waits, snoozed))
}

/// The folder with this role, created under `name` when the server has none.
pub(crate) async fn role_folder(state: &AppState, account_id: &str, role: FolderRole, name: &str) -> CmdResult<String> {
    if let Some(f) = state.store.folder_by_role(account_id, role)? {
        return Ok(f);
    }
    state
        .worker(account_id)?
        .run(Work::CreateFolder {
            parent: None,
            name: name.to_owned(),
        })
        .await?;
    state.store.folder_by_role(account_id, role)?.ok_or_else(|| {
        CmdError::new(
            depesha_core::ErrorKind::NotFound,
            tr!(
                "could not create the folder “{name}” on the server",
                "не удалось создать папку «{name}» на сервере"
            ),
        )
    })
}

pub(crate) async fn set_flag(state: &AppState, ids: Vec<i64>, change: FlagChange) -> CmdResult<()> {
    for ((account_id, folder, validity), rows) in group_rows(state, &ids)? {
        let worker = state.worker(&account_id)?;
        let uids: Vec<u32> = rows.iter().map(|r| r.uid).collect();
        // A read mark in a folder with no right to keep it, or one where the server
        // refused, is kept only here: no request, no refusal (#42, frame 7, note 2).
        if let FlagChange::Seen(value) = change
            && local_seen_folder(state, &account_id, &folder)
        {
            let at = chrono::Utc::now().timestamp();
            if value {
                state.store.set_local_seen(&account_id, &folder, &uids, at)?;
            } else {
                state.store.clear_local_seen(&account_id, &folder, &uids)?;
            }
            // The list reacts at once; no request goes to the server, so no refusal comes back.
            state
                .store
                .change_flags(&account_id, &folder, &uids, FlagChange::Seen(value))?;
            state.store.settle_flags(&account_id, &folder, &uids);
            // The read mark of the folder is the authority here: no pass has anything to undo.
            best_effort(
                "confirm the local flags",
                state.store.confirm_flags(&account_id, &folder),
            );
            state.emit(
                "mail-changed",
                serde_json::json!({ "account_id": account_id, "folder": folder }),
            );
            continue;
        }
        let mut done = flag_group(state, &worker, &account_id, &folder, validity, &uids, change).await;
        if matches!(done, Err(Error::FolderChanged)) {
            done = reflag(state, &worker, &account_id, &folder, &rows, change).await;
        }
        after_change(state, &worker, &account_id, &folder, &done)?;
        done?;
    }
    Ok(())
}

/// Whether a read mark must be kept only here: the folder's rights say so — it can be
/// read but not marked read for the user (`r` without `s`, #42, frame 7, note 2). A
/// remembered refusal is not enough: a flag or a label refused in a folder that does have
/// `s` must not turn every letter's read mark local for good.
fn local_seen_folder(state: &AppState, account_id: &str, folder: &str) -> bool {
    let Ok(Some(props)) = state.store.folder_prop(account_id, folder) else {
        return false;
    };
    local_seen_by_rights(Some(&props))
}

/// The decision itself, apart from the store: the folder's rights forbid the `s` mark.
fn local_seen_by_rights(props: Option<&depesha_core::acl::FolderProps>) -> bool {
    props.is_some_and(|p| p.rights.is_some_and(|r| r.read && !r.seen))
}

/// Puts a label on rows or takes it off: an IMAP keyword, an Exchange category.
pub(crate) async fn set_label(state: &AppState, ids: Vec<i64>, name: String, value: bool) -> CmdResult<()> {
    for ((account_id, folder, validity), rows) in group_rows(state, &ids)? {
        if state.store.label_is_stripping(&account_id, &name)? {
            return Err(depesha_core::Error::LabelStripping.into());
        }
        let Some(keyword) = state.store.label_keyword(&account_id, &name)? else {
            continue;
        };
        let label = depesha_core::acl::Label {
            name: name.clone(),
            keyword,
            color: String::new(),
            stripping: false,
        };
        let (add, remove) = if value {
            (vec![label], Vec::new())
        } else {
            (Vec::new(), vec![label])
        };
        let worker = state.worker(&account_id)?;
        let uids: Vec<u32> = rows.iter().map(|r| r.uid).collect();
        let done = worker
            .run(Work::SetLabels {
                folder: folder.clone(),
                validity,
                uids,
                add,
                remove,
            })
            .await;
        after_change(state, &worker, &account_id, &folder, &done)?;
        done?;
    }
    Ok(())
}

// Shared by flags and labels. The caller still returns the error of `done` itself.
fn after_change<T>(
    state: &AppState,
    worker: &worker::Worker,
    account_id: &str,
    folder: &str,
    done: &depesha_core::Result<T>,
) -> CmdResult<()> {
    if done.is_err() {
        // Refused or not sent: the list shows the server's state again.
        worker.kick(Work::SyncFolder(folder.to_owned()));
    }
    if let Err(e) = done
        && e.no_rights()
    {
        // No rights in this folder: remembered, so the button turns off here alone (#42).
        state
            .store
            .refuse_folder(account_id, folder, "no-rights", chrono::Utc::now().timestamp())?;
        crate::server::changed(state, account_id);
    }
    if done.is_ok() {
        best_effort("forget the refusal", state.store.clear_refusal(account_id, folder));
    }
    Ok(())
}

async fn flag_group(
    state: &AppState,
    worker: &worker::Worker,
    account_id: &str,
    folder: &str,
    validity: u32,
    uids: &[u32],
    change: FlagChange,
) -> depesha_core::Result<()> {
    // Local first so the list reacts at once; syncs keep it until the server answers.
    state.store.change_flags(account_id, folder, uids, change)?;
    state.emit(
        "mail-changed",
        serde_json::json!({ "account_id": account_id, "folder": folder }),
    );
    let done = worker
        .run(Work::SetFlag {
            folder: folder.to_owned(),
            validity,
            uids: uids.to_vec(),
            change,
        })
        .await;
    if done.is_ok() {
        state.store.settle_flags(account_id, folder, uids);
        // The action went through: whatever refusal was remembered here is over (#42).
        best_effort("forget the refusal", state.store.clear_refusal(account_id, folder));
        // Nothing of this folder waits for the server: a pass after a restart may skip its flags.
        best_effort("confirm the flags", state.store.confirm_flags(account_id, folder));
    } else {
        // The refusal first: recorded here, another command of the folder cannot confirm it
        // away while this change still waits.
        best_effort("ask for a full pass", state.store.fail_flags(account_id, folder));
        state.store.settle_flags(account_id, folder, uids);
    }
    done.map(|_| ())
}

/// The server renumbered the folder before the flag was set: the same letters are
/// found by Message-ID in the folder synced anew and flagged there. A flag set twice
/// does no harm; moves and deletes are not repeated by such a guess.
async fn reflag(
    state: &AppState,
    worker: &worker::Worker,
    account_id: &str,
    folder: &str,
    rows: &[MessageRow],
    change: FlagChange,
) -> depesha_core::Result<()> {
    worker.run(Work::SyncFolder(folder.to_owned())).await?;
    let mut found: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut missing = false;
    for r in rows {
        let again = match &r.message_id {
            Some(mid) => match state.store.find_by_message_id(account_id, folder, mid)? {
                Some(again) => state.store.get_at(again.id)?,
                None => None,
            },
            None => None,
        };
        match again {
            Some((again, validity)) => found.entry(validity).or_default().push(again.uid),
            None => missing = true,
        }
    }
    for (validity, uids) in found {
        flag_group(state, worker, account_id, folder, validity, &uids, change).await?;
    }
    // Letters without a Message-ID, or gone: the user sees that not all were changed.
    if missing {
        return Err(Error::FolderChanged);
    }
    Ok(())
}

/// The letters an archive, delete or spam is about: `own` when the caller names them (the
/// rest of the ids is their conversations), otherwise all of `ids`.
fn acted_ids(ids: &[i64], own: Option<Vec<i64>>) -> HashSet<i64> {
    own.unwrap_or_else(|| ids.to_vec()).into_iter().collect()
}

pub(crate) async fn move_messages(state: &AppState, ids: Vec<i64>, to: String) -> CmdResult<Vec<Moved>> {
    let mut done = Vec::new();
    for (key, rows) in group_rows(state, &ids)? {
        if key.1 != to {
            done.push(move_group(state, &key, &rows, &to, None).await?);
        }
    }
    Ok(done)
}

/// "Done": out of the inbox into the archive, which is created if missing.
pub(crate) async fn archive(state: &AppState, ids: Vec<i64>, own: Option<Vec<i64>>) -> CmdResult<Vec<Moved>> {
    let acted = acted_ids(&ids, own);
    let mut done = Vec::new();
    for (key, rows) in group_rows(state, &ids)? {
        let archive = role_folder(state, &key.0, FolderRole::Archive, pick("Archive", "Архив")).await?;
        if key.1 != archive {
            done.push(move_group(state, &key, &rows, &archive, Some(&acted)).await?);
        }
    }
    Ok(done)
}

/// Spam: into the junk folder; the server's filters learn from it on most systems.
pub(crate) async fn mark_spam(state: &AppState, ids: Vec<i64>, own: Option<Vec<i64>>) -> CmdResult<Vec<Moved>> {
    let acted = acted_ids(&ids, own);
    let mut done = Vec::new();
    for (key, rows) in group_rows(state, &ids)? {
        let junk = role_folder(state, &key.0, FolderRole::Junk, pick("Junk", "Спам")).await?;
        if key.1 != junk {
            done.push(move_group(state, &key, &rows, &junk, Some(&acted)).await?);
        }
    }
    Ok(done)
}

/// To the trash; from the trash (or without one) for good, which cannot be undone.
pub(crate) async fn delete_messages(state: &AppState, ids: Vec<i64>, own: Option<Vec<i64>>) -> CmdResult<Vec<Moved>> {
    let acted = acted_ids(&ids, own);
    let mut done = Vec::new();
    for (key, rows) in group_rows(state, &ids)? {
        match state.store.folder_by_role(&key.0, FolderRole::Trash)? {
            Some(trash) if trash != key.1 => done.push(move_group(state, &key, &rows, &trash, Some(&acted)).await?),
            _ => erase_group(state, &key, &rows).await?,
        }
    }
    Ok(done)
}

/// Deletes the letters of one folder for good, by the UIDs of `rows`; nothing brings them back.
pub(crate) async fn erase_group(
    state: &AppState,
    (account_id, folder, validity): &(String, String, u32),
    rows: &[MessageRow],
) -> CmdResult<()> {
    let uids = rows.iter().map(|r| r.uid).collect();
    state
        .worker(account_id)?
        .run(Work::Delete {
            folder: folder.clone(),
            validity: *validity,
            uids,
        })
        .await?;
    let message_ids: Vec<String> = rows.iter().filter_map(|r| r.message_id.clone()).collect();
    // The letters are gone already: a failure here must not report the erasing as failed.
    let forgot = left_folder(&state.store, account_id, folder, &message_ids);
    if forgot
        .as_ref()
        .is_ok_and(|(waits, snoozed)| !waits.is_empty() || !snoozed.is_empty())
    {
        state.emit("counters-changed", serde_json::json!({}));
    }
    best_effort("forget the waits and snoozes of erased letters", forgot);
    Ok(())
}

/// Snoozes mail until `until`: it waits in the server's Snoozed folder (visible in
/// other clients too) and comes back unread. Messages without Message-ID cannot be tracked.
pub(crate) async fn snooze(state: &AppState, ids: Vec<i64>, until: i64) -> CmdResult<Vec<Moved>> {
    let mut done = Vec::new();
    for (key, rows) in group_rows(state, &ids)? {
        let (account_id, folder, _) = &key;
        let Some(snooze::Trackable { rows, batch }) = snooze::trackable(rows) else {
            return Err(CmdError::new(
                depesha_core::ErrorKind::Other,
                tr!(
                    "the message has no Message-ID and cannot be snoozed",
                    "у письма нет Message-ID, отложить его нельзя"
                ),
            ));
        };
        let snoozed = role_folder(state, account_id, FolderRole::Snoozed, pick("Snoozed", "Отложенные")).await?;
        // Snoozing a series is one commit, not one per letter.
        state
            .store
            .snooze_add_batch(account_id, &snoozed, folder, until, &batch)?;
        if *folder != snoozed {
            done.push(move_group(state, &key, &rows, &snoozed, None).await?);
        }
    }
    state.scheduler_notify.notify_one();
    state.emit("counters-changed", serde_json::json!({}));
    Ok(done)
}

/// Brings snoozed mail back before its time: into the folder it was snoozed from, unread
/// as when the time comes, and the time is dropped. The undo snoozes it again for the same time.
/// When some letters stayed, "unsnooze-partial" says so.
pub(crate) async fn unsnooze(state: &Arc<AppState>, ids: Vec<i64>) -> CmdResult<Vec<Moved>> {
    let mut groups = Vec::new();
    for (key, rows) in group_rows(state, &ids)? {
        let (account_id, folder, _) = &key;
        let message_ids: Vec<String> = rows.iter().filter_map(|r| r.message_id.clone()).collect();
        groups.extend(snooze::releases(&state.store, account_id, folder, &message_ids)?);
    }
    let (done, partial) = snooze::release_groups(groups, |group| {
        let state = state.clone();
        async move {
            let bring = group.bring();
            let moved = Moved {
                account_id: group.account_id.clone(),
                from: group.folder.clone(),
                to: group.to.clone(),
                message_ids: bring.message_ids.clone(),
                waits: Vec::new(),
                unseen: Vec::new(),
                snoozed: group.snoozed.clone(),
            };
            // A mailbox that is not running is not a failure of the move: nothing was tried.
            let mut queue = Queue::urgent(&state, &group.account_id)?;
            match queue.move_by_message_id(bring).await {
                // Moved, whole or in part: the cache tells which letters left.
                Ok(n) if n > 0 => {}
                Ok(_) => return Ok(None),
                Err(e) => {
                    // Logged before the words of the interface take its place: only the kind
                    // and the variant may reach the log.
                    tracing::warn!(
                        kind = e.kind().as_str(),
                        tag = e.tag(),
                        "unsnooze: a group of letters stayed"
                    );
                    let e = CmdError::from(e);
                    return Err(e);
                }
            }
            // The letters are back: a failure to forget their times is logged, not allowed to
            // take the undo of this and the earlier groups away.
            if let Err(e) = snooze::drop_left(
                &state.store,
                &group.account_id,
                &group.folder,
                &group.to,
                &moved.message_ids,
            ) {
                tracing::warn!("unsnooze: the times of the letters were not dropped: {e}");
            }
            Ok(Some(moved))
        }
    })
    .await?;
    state.scheduler_notify.notify_one();
    state.emit("counters-changed", serde_json::json!({}));
    if partial {
        state.emit("unsnooze-partial", serde_json::json!({}));
    }
    if done.is_empty() {
        return Err(CmdError::new(
            depesha_core::ErrorKind::NotFound,
            tr!("the message is not snoozed", "письмо не отложено"),
        ));
    }
    Ok(done)
}

/// Puts moved messages back where they were and forgets their snooze times.
pub(crate) async fn undo(state: &AppState, moved: Vec<Moved>) -> CmdResult<()> {
    let mut back = 0;
    for m in moved {
        // The letters the action marked read come back unread, the rest as they are.
        let mut n = 0;
        for (message_ids, unseen) in undo_runs(&m) {
            if message_ids.is_empty() {
                continue;
            }
            let out = state
                .worker(&m.account_id)?
                .run(Work::MoveByMessageId(depesha_core::port::Move {
                    from: m.to.clone(),
                    message_ids,
                    to: m.from.clone(),
                    unseen,
                }))
                .await?;
            if let Output::Count(c) = out {
                n += c;
            }
        }
        back += n;
        // Letters back where a wait parks them: the wait is parked again; snoozed ones wait
        // for their time again.
        if n > 0 {
            // Only for the letters that left the Snoozed folder: one moved on meanwhile keeps its time.
            if let Err(e) = snooze::drop_left(&state.store, &m.account_id, &m.to, &m.from, &m.message_ids) {
                tracing::warn!("undo: the times of the letters were not dropped: {e}");
            }
            // Back out of the archive: a wait no longer takes the conversation from there.
            // The mark is a hint for a later wait: failing to clear it must not stop the undo.
            if let Err(e) = state.store.archived_unmark(&m.account_id, &m.message_ids) {
                tracing::warn!(error = %e, "the archival mark was not cleared while undoing");
            }
            for s in &m.snoozed {
                state.store.snooze_add(s)?;
            }
            state.scheduler_notify.notify_one();
            // A damaged wait is logged and left: the others are parked again all the same.
            state
                .store
                .followups_reparked(&m.account_id, &m.waits, &m.from, &m.message_ids);
        }
    }
    state.emit("counters-changed", serde_json::json!({}));
    // Nothing found where the action put it: say so instead of "undone".
    if back == 0 {
        return Err(CmdError::new(
            depesha_core::ErrorKind::NotFound,
            tr!(
                "the messages were not found where they were moved; they may have been moved again",
                "письма не нашлись там, куда их перенесли: возможно, их уже переместили снова"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::local_seen_by_rights;
    use depesha_core::acl::{FolderProps, Owner, Rights};

    #[test]
    fn letters_gone_from_a_folder_end_their_waits_and_lose_their_snoozes() {
        use depesha_core::store::{Followup, Parking, Snooze, Store};
        let store = Store::open_in_memory().unwrap();
        let snooze = Snooze {
            account_id: "a".into(),
            message_id: "s@x".into(),
            folder: "Snoozed".into(),
            return_to: "INBOX".into(),
            until: 100,
            subject: "s".into(),
        };
        store.snooze_add(&snooze).unwrap();
        let answer = Followup {
            account_id: "a".into(),
            message_id: "r@x".into(),
            subject: "Re: s".into(),
            recipients: "m@x".into(),
            sent: 1,
            ..Default::default()
        };
        let park = Parking {
            from: "INBOX".into(),
            chain: vec!["q@x".into()],
        };
        assert!(store.followup_start(&answer, Some("q@x"), Some(&park)).unwrap());
        store.followup_parked("a", "r@x", "Waiting", 5).unwrap();
        let gone = |folder: &str, mid: &str| super::left_folder(&store, "a", folder, &[mid.to_owned()]).unwrap();
        assert_eq!(gone("Waiting", "q@x"), (vec!["r@x".to_owned()], Vec::new()));
        assert_eq!(gone("Snoozed", "s@x"), (Vec::new(), vec![snooze]));
        assert!(store.snoozes_due(i64::MAX).unwrap().is_empty());
        assert_eq!(gone("Snoozed", "s@x"), (Vec::new(), Vec::new()));
    }

    #[test]
    fn a_move_reads_only_the_letters_of_the_action() {
        use std::collections::HashSet;
        // The conversation of letter 1: its unread answer (2) moves along but stays unread.
        let rows = [
            (1, 10, false, Some("a")),
            (2, 11, false, Some("reply")),
            (3, 12, true, Some("old")),
        ];
        let acted: HashSet<i64> = [1].into();
        let (seen, unseen) = super::split_acted(rows.into_iter(), Some(&acted));
        assert_eq!(seen, [10]);
        assert_eq!(unseen, ["a"]);
        // Dragging, «Not spam», a return from the trash: nothing is read.
        let (seen, unseen) = super::split_acted(rows.into_iter(), None);
        assert!(seen.is_empty() && unseen.is_empty());
    }

    #[test]
    fn an_undo_makes_the_letter_the_action_read_unread_again() {
        let moved = super::Moved {
            account_id: "a".into(),
            from: "INBOX".into(),
            to: "Archive".into(),
            message_ids: vec!["a".into(), "old".into()],
            waits: Vec::new(),
            unseen: vec!["a".into()],
            snoozed: Vec::new(),
        };
        assert_eq!(
            super::undo_runs(&moved),
            [(vec!["old".to_owned()], false), (vec!["a".to_owned()], true)]
        );
    }

    #[test]
    fn an_undo_keeps_the_snooze_time_of_a_letter_brought_back() {
        let snooze = depesha_core::store::Snooze {
            account_id: "a".into(),
            message_id: "s@x".into(),
            folder: "Snoozed".into(),
            return_to: "INBOX".into(),
            until: 1000,
            subject: "Позже".into(),
        };
        let moved = super::Moved {
            account_id: "a".into(),
            from: "Snoozed".into(),
            to: "INBOX".into(),
            message_ids: vec!["s@x".into()],
            waits: Vec::new(),
            unseen: Vec::new(),
            snoozed: vec![snooze.clone()],
        };
        // The frontend hands the move back as it got it.
        let back: super::Moved = serde_json::from_value(serde_json::to_value(&moved).unwrap()).unwrap();
        assert_eq!(back.snoozed, vec![snooze]);
        // A move from an older build has no times.
        let old = serde_json::json!({"account_id": "a", "from": "INBOX", "to": "Archive", "message_ids": []});
        assert!(serde_json::from_value::<super::Moved>(old).unwrap().snoozed.is_empty());
    }

    #[test]
    fn a_read_mark_is_kept_local_by_rights_not_by_a_refusal() {
        let props = |letters: &str, refused: Option<&str>| FolderProps {
            folder: "shared/Отдел".into(),
            display_name: String::new(),
            owner: Owner::Mine,
            rights: Some(Rights::from_letters(letters)),
            labels_on_server: None,
            permanent: Vec::new(),
            label_check: None,
            refused: refused.map(str::to_owned),
            checked: 0,
        };
        // `r` without `s`: the server cannot keep the mark, it lives here alone.
        assert!(local_seen_by_rights(Some(&props("lr", None))));
        // A refusal in a folder that does keep `\Seen` must not make it local for good.
        assert!(!local_seen_by_rights(Some(&props("lrs", Some("no-rights")))));
        // Nothing known, or no rights read: the server's value holds.
        assert!(!local_seen_by_rights(None));
        assert!(!local_seen_by_rights(Some(&FolderProps {
            rights: None,
            ..props("lrs", None)
        })));
    }
}
