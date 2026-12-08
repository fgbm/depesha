use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::blocking::off_runtime_thread;
use crate::imap::{self, Conn, FetchedHeader};

use crate::domain::Folder;
use crate::message;
use crate::query::{self, SearchQuery};
use crate::store::{ModSeqMark, NewMessage, Store};
use crate::{Error, Result};

/// UIDs per FETCH command, so a big mailbox does not land in memory at once.
const BATCH: usize = 200;

#[derive(Debug, Clone, Copy)]
pub struct SyncOptions {
    /// How many newest messages to load into a folder seen for the first time.
    pub initial_limit: usize,
    /// A pass nobody waits for: Exchange may read ahead what makes the next passes short.
    pub scheduled: bool,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            initial_limit: 500,
            scheduled: false,
        }
    }
}

/// Two reports are equal when they tell of the same changes; `fetched_flags`, what
/// the pass cost, does not count.
#[derive(Debug, Clone, Copy, Default, Eq, Serialize, Deserialize)]
pub struct FolderSync {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    /// Flags of cached messages read from the server: what the pass cost, not shown.
    #[serde(skip)]
    pub fetched_flags: usize,
}

impl PartialEq for FolderSync {
    fn eq(&self, other: &Self) -> bool {
        (self.added, self.updated, self.removed) == (other.added, other.updated, other.removed)
    }
}

impl FolderSync {
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.removed > 0
    }
}

pub async fn sync_folder_list(conn: &mut Conn, store: &Store, account_id: &str) -> Result<Vec<Folder>> {
    let folders = imap::list_folders(conn).await?;
    apply_folder_list(conn, store, account_id, &folders, STATUS_PER_PASS).await?;
    Ok(folders)
}

/// How many `STATUS` one pass over the folder list may ask: a folder list whose names all
/// changed (a switch of the interface language in Gmail) would otherwise mean hundreds of
/// round trips at once. The folders not asked stay in the cache and are asked in the next pass.
const STATUS_PER_PASS: usize = 20;

/// Stores the listed folders and takes out of the cache only the folders the server itself
/// says are not there. A LIST on a dying connection may end early without an error, and a
/// folder missing from it would take its letters along: so each missing one is asked with
/// `STATUS` (at most `limit` per pass), and only a `NO` that names the missing mailbox
/// deletes it. Any other answer keeps the folder; a dead connection stops the asking and its
/// error is returned (the worker tries again). A missing folder with children in the list is
/// not asked: they prove it exists (Gmail's `[Gmail]`, which no `STATUS` opens).
async fn apply_folder_list<P: imap::Probing>(
    probe: &mut P,
    store: &Store,
    account_id: &str,
    folders: &[Folder],
    limit: usize,
) -> Result<()> {
    store.upsert_folders(account_id, folders)?;
    let cached = store.cached_folder_names(account_id)?;
    let has_children = |name: &str| {
        folders.iter().any(|f| {
            f.delimiter
                .as_deref()
                .filter(|d| !d.is_empty())
                .is_some_and(|d| f.name.starts_with(&format!("{name}{d}")))
        })
    };
    let missing = cached
        .iter()
        .filter(|n| !folders.iter().any(|f| &f.name == *n) && !has_children(n));
    let mut gone = Vec::new();
    let mut failure = None;
    for name in missing.take(limit) {
        match imap::folder_gone(probe, name).await {
            Ok(true) => gone.push(name.clone()),
            Ok(false) => {}
            // The connection is not to be trusted: the rest is not asked.
            Err(e) if e.is_transient() => {
                failure = Some(e);
                break;
            }
            // An answer that says nothing of existence: the folder stays.
            Err(_) => {}
        }
    }
    store.drop_folders(account_id, &gone)?;
    match failure {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct FlagsRead {
    /// The pass learned of every expunged cached message by itself.
    expunges_known: bool,
    /// The server gave the flags of every cached letter it still has.
    complete: bool,
}

/// Flags of the cached messages. \Deleted counts as gone (servers without UIDPLUS keep them); a
/// letter the server has, but gave no flags of, keeps those it had.
async fn sync_flags(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    pass: FlagPass,
    report: &mut FolderSync,
) -> Result<FlagsRead> {
    let mut read = FlagsRead {
        expunges_known: true,
        complete: true,
    };
    if let Some((min, max)) = store.uid_range(account_id, folder)? {
        let range = format!("{min}:{max}");
        let changes = match pass {
            FlagPass::Full => None,
            FlagPass::Unchanged => Some(imap::Changes::default()),
            FlagPass::Since(modseq) => match imap::changed_since(conn, &range, modseq).await {
                Ok(changes) => Some(changes),
                // Refused in this folder: the plain way, as without CONDSTORE.
                Err(Error::Imap(async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_))) => None,
                Err(e) => return Err(e),
            },
        };
        match changes {
            Some(changes) => {
                // VANISHED came with the answer only when QRESYNC is on.
                read.expunges_known = conn.qresync && pass != FlagPass::Unchanged;
                report.fetched_flags = changes.flags.len();
                let (gone, flags): (Vec<_>, Vec<_>) = changes.flags.iter().partition(|(_, f)| f.deleted);
                let mut gone: Vec<u32> = gone.into_iter().map(|(uid, _)| uid).collect();
                if !changes.vanished.is_empty() {
                    let known = store.known_uids(account_id, folder)?;
                    gone.extend(known.into_iter().filter(|u| changes.vanished(*u)));
                }
                report.updated = off_runtime_thread(|| store.update_flags(account_id, folder, &flags))?;
                off_runtime_thread(|| store.update_keywords(account_id, folder, &changes.keywords))?;
                report.removed = off_runtime_thread(|| store.remove_uids(account_id, folder, &gone))?;
            }
            None => {
                let known = store.known_uids(account_id, folder)?;
                let mut changes = imap::fetch_flags(conn, &range).await?;
                let by_uid: HashMap<_, _> = changes.flags.iter().map(|(uid, f)| (*uid, !f.deleted)).collect();
                let missing: Vec<_> = known.iter().copied().filter(|u| !by_uid.contains_key(u)).collect();
                // An answer may leave out what is gone (RFC 3501, 6.4.8), and what is not.
                let omitted: HashSet<u32> = imap::live_uids(conn, &missing).await?.into_iter().collect();
                read.complete = omitted.is_empty();
                report.fetched_flags = changes.flags.len();
                changes.flags.retain(|(_, f)| !f.deleted);
                changes.keywords.retain(|(uid, _)| by_uid.get(uid) == Some(&true));
                report.updated = off_runtime_thread(|| store.update_flags(account_id, folder, &changes.flags))?;
                off_runtime_thread(|| store.update_keywords(account_id, folder, &changes.keywords))?;
                let gone: Vec<_> = known
                    .into_iter()
                    .filter(|u| by_uid.get(u) != Some(&true) && !omitted.contains(u))
                    .collect();
                report.removed = off_runtime_thread(|| store.remove_uids(account_id, folder, &gone))?;
            }
        }
    }
    Ok(read)
}

/// Brings one folder of the cache in line with the server: new headers,
/// changed flags, removed messages. UIDVALIDITY change drops the folder cache.
/// With CONDSTORE only flags changed since the last pass are fetched (`FlagPass`).
/// Letters an earlier pass did not get are asked for again.
pub async fn sync_folder(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    opts: SyncOptions,
) -> Result<FolderSync> {
    let mut missed = Missed::default();
    let report = sync_pass(conn, store, account_id, folder, opts, &mut missed).await;
    missed.warn(folder);
    report
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn sync_pass(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    opts: SyncOptions,
    missed: &mut Missed,
) -> Result<FolderSync> {
    let mailbox = imap::select_for_sync(conn, folder).await?;
    if let Some(enabled) = conn.enabled.take() {
        store.save_server_enable(account_id, &enabled, chrono::Utc::now().timestamp())?;
    }
    let uidvalidity = mailbox.uid_validity.unwrap_or(0);
    let (known_validity, mut last_uid) = store.folder_state(account_id, folder)?;
    if known_validity != uidvalidity {
        // An unsynced folder without cached UIDs can already hold local marks (#201).
        if known_validity != 0 || store.uid_range(account_id, folder)?.is_some() {
            store.clear_folder(account_id, folder)?;
        }
        // The new number at once: the cache never has UIDs of one UIDVALIDITY under
        // another, and actions read before the change are refused (`imap::set_flag`).
        store.set_folder_state(account_id, folder, uidvalidity, 0)?;
        last_uid = 0;
    }
    let saved = store.modseq_mark(account_id, folder)?;
    let mut mark = ModSeqMark {
        // Dovecot sends HIGHESTMODSEQ to a plain SELECT too once the mailbox keeps
        // mod-sequences; CHANGEDSINCE goes only to a server that announced CONDSTORE.
        modseq: mailbox.highest_modseq.filter(|_| conn.caps.condstore).unwrap_or(0),
        exists: mailbox.exists,
        uid_next: mailbox.uid_next.unwrap_or(0),
    };

    let mut report = FolderSync::default();
    if mailbox.exists == 0 {
        let known = store.known_uids(account_id, folder)?;
        report.removed = off_runtime_thread(|| store.remove_uids(account_id, folder, &known))?;
        store.settle_letters(account_id, folder)?;
        store.set_folder_state(account_id, folder, uidvalidity, last_uid)?;
        store.set_modseq_mark(account_id, folder, mark)?;
        return Ok(report);
    }

    // An unchanged mod-sequence says no flag changed; the same EXISTS and UIDNEXT say no
    // message came or went. Then the SELECT has told all, and the mark saved by the last
    // pass is the one this pass would write back. A folder due a full pass never takes it.
    let pass = flag_pass(saved, mark);
    if pass == FlagPass::Unchanged && saved.exists == mark.exists && saved.uid_next == mark.uid_next {
        report.added = retry_missed(conn, store, account_id, folder, missed).await?;
        return Ok(report);
    }

    // The pass reads every flag: it says so until its end, so one broken off is done again,
    // and a refusal that comes meanwhile is not cleared by it.
    if pass == FlagPass::Full {
        store.begin_flags_reconcile(account_id, folder)?;
    }

    // Flags of cached messages. \Deleted counts as gone (servers without UIDPLUS keep them).
    let read = sync_flags(conn, store, account_id, folder, pass, &mut report).await?;
    if !read.complete {
        // The next pass reads every flag again.
        mark.modseq = 0;
    }

    // New messages: everything above last_uid, or the newest N on the first run. Without
    // VANISHED the same answer tells whether anything the last pass saw was expunged.
    let from = if read.expunges_known {
        last_uid
    } else {
        last_uid.min(saved.uid_next.saturating_sub(1))
    };
    // A refused search must not pass for "nothing new": it would hide expunges too.
    let found: Vec<u32> = imap::uid_search(conn, &format!("UID {}:*", from + 1))
        .await?
        .into_iter()
        .filter(|u| *u > from)
        .collect();
    if !read.expunges_known
        && expunged_since(
            saved,
            mark.exists,
            found.iter().filter(|u| **u >= saved.uid_next).count(),
        )
    {
        report.removed += remove_expunged(conn, store, account_id, folder).await?;
    }
    let mut new_uids: Vec<u32> = found.into_iter().filter(|u| *u > last_uid).collect();
    new_uids.sort_unstable();
    if last_uid == 0 && new_uids.len() > opts.initial_limit {
        new_uids.drain(..new_uids.len() - opts.initial_limit);
    }
    report.added = fetch_headers(conn, store, account_id, folder, &new_uids, missed).await?;
    report.added += retry_missed(conn, store, account_id, folder, missed).await?;
    if store.window_start(account_id, folder)? == 0
        && let Some(&first) = new_uids.first()
    {
        store.set_window_start(account_id, folder, first)?;
    }

    let newest = new_uids.last().copied().unwrap_or(last_uid).max(last_uid);
    store.set_folder_state(account_id, folder, uidvalidity, newest)?;
    // Last: a pass broken off before here is done again from the old mod-sequence.
    store.set_modseq_mark(account_id, folder, mark)?;
    Ok(report)
}

/// How the flags of cached messages are brought up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagPass {
    /// All of them: no CONDSTORE, NOMODSEQ, no mod-sequence saved for this folder yet
    /// (the first pass in this cache, or after UIDVALIDITY changed), or the server's
    /// HIGHESTMODSEQ went back (a restored mailbox).
    Full,
    /// HIGHESTMODSEQ is the same: no flag changed.
    Unchanged,
    /// Those changed after this mod-sequence (`CHANGEDSINCE`).
    Since(u64),
}

fn flag_pass(saved: ModSeqMark, now: ModSeqMark) -> FlagPass {
    if saved.modseq == 0 || now.modseq == 0 || saved.uid_next == 0 || now.uid_next == 0 || now.modseq < saved.modseq {
        FlagPass::Full
    } else if now.modseq == saved.modseq {
        FlagPass::Unchanged
    } else {
        FlagPass::Since(saved.modseq)
    }
}

/// Whether messages the last pass found were expunged since: of its `exists`, all
/// below its `uid_next`, fewer are left. `above` counts the folder's UIDs from that
/// `uid_next` up. Mail that arrives after SELECT can only make the answer yes.
fn expunged_since(saved: ModSeqMark, exists: u32, above: usize) -> bool {
    (exists as usize).saturating_sub(above) < saved.exists as usize
}

/// Drops cached messages the server no longer has or has marked \Deleted, for a
/// server that does not say which were expunged (CONDSTORE without QRESYNC).
/// A list of UIDs is far lighter than their flags.
async fn remove_expunged(conn: &mut Conn, store: &Store, account_id: &str, folder: &str) -> Result<usize> {
    let Some((min, max)) = store.uid_range(account_id, folder)? else {
        return Ok(0);
    };
    // Checked: an empty answer would empty the cache.
    let alive: HashSet<u32> = imap::uid_search(conn, &format!("UID {min}:{max} UNDELETED"))
        .await?
        .into_iter()
        .collect();
    let gone: Vec<u32> = store
        .known_uids(account_id, folder)?
        .into_iter()
        .filter(|u| !alive.contains(u))
        .collect();
    off_runtime_thread(|| store.remove_uids(account_id, folder, &gone))
}

/// Extends the synced window `count` messages further into the past. Returns how many
/// messages the window grew by (0 when the start of the folder is reached). Messages
/// already cached by a server search are skipped, not refetched.
pub async fn load_older(conn: &mut Conn, store: &Store, account_id: &str, folder: &str, count: usize) -> Result<usize> {
    let known: HashSet<u32> = store.known_uids(account_id, folder)?.into_iter().collect();
    let mut start = store.window_start(account_id, folder)?;
    if start == 0 {
        // Caches from before the window was tracked: the oldest cached message.
        start = known.iter().copied().min().unwrap_or(0);
    }
    if start <= 1 {
        return Ok(0);
    }
    let (validity, _) = store.folder_state(account_id, folder)?;
    imap::examine_at(conn, folder, validity).await?;
    let mut uids: Vec<u32> = imap::uid_search(conn, &format!("UID 1:{}", start - 1))
        .await?
        .into_iter()
        .filter(|u| *u < start)
        .collect();
    uids.sort_unstable();
    if uids.len() > count {
        uids.drain(..uids.len() - count);
    }
    let Some(&new_start) = uids.first() else {
        store.set_window_start(account_id, folder, 1)?;
        return Ok(0);
    };
    let missing: Vec<u32> = uids.iter().copied().filter(|u| !known.contains(u)).collect();
    fetch_missing(conn, store, account_id, folder, &missing).await?;
    store.set_window_start(account_id, folder, new_start)?;
    Ok(uids.len())
}

/// The letters a pass asked for and did not get, though the server still has them.
#[derive(Default)]
struct Missed {
    uids: HashSet<u32>,
    /// Kind and tag of the last error.
    why: Option<(&'static str, &'static str)>,
}

impl Missed {
    fn note(&mut self, uids: &[u32], e: &Error) {
        self.uids.extend(uids);
        self.why = Some((e.kind().as_str(), e.tag()));
    }

    /// Never the words of the error: they may quote a letter.
    fn warn(&self, folder: &str) {
        if let Some((kind, tag)) = self.why
            && !self.uids.is_empty()
        {
            tracing::warn!(
                folder,
                count = self.uids.len(),
                kind,
                tag,
                "letters not given by the server"
            );
        }
    }
}

/// How many letters asked for alone may fail one after another: a folder that refuses them all
/// is not walked to its end.
pub(crate) const MISSED_IN_A_ROW: usize = 5;

async fn fetch_missing(conn: &mut Conn, store: &Store, account_id: &str, folder: &str, uids: &[u32]) -> Result<usize> {
    let mut missed = Missed::default();
    let added = fetch_headers(conn, store, account_id, folder, uids, &mut missed).await;
    missed.warn(folder);
    added
}

async fn fetch_headers(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    uids: &[u32],
    missed: &mut Missed,
) -> Result<usize> {
    let mut added = 0;
    // `retry_missed` asks for these.
    let left_out: HashSet<u32> = store.missed_letters(account_id, folder)?.into_iter().collect();
    let mut unread = Vec::new();
    for chunk in uids.chunks(BATCH) {
        let cached = off_runtime_thread(|| store.cached_headers(account_id, folder, chunk))?;
        let known: HashSet<_> = cached.iter().map(|(uid, _, _)| *uid).collect();
        let missing: Vec<_> = chunk
            .iter()
            .copied()
            .filter(|uid| !known.contains(uid) && !left_out.contains(uid))
            .collect();
        let pairs = if missing.is_empty() {
            Vec::new()
        } else {
            cache_headers(conn, store, account_id, folder, &missing, missed).await?
        };
        // The folder checkpoint still precedes every UID in this pass, including batches
        // committed before a disconnect. The completed pass reports all of them once.
        added += pairs.len() + cached.len();
        unread.extend(
            cached
                .into_iter()
                .filter_map(|(uid, id, preview)| (!preview).then_some((id, uid))),
        );
        read_previews(conn, store, folder, &pairs).await?;
    }
    // Last: a preview that broke the connection before would break it again, ahead of new letters.
    read_previews(conn, store, folder, &unread).await?;
    Ok(added)
}

/// Caches the letters `uids`, as many as come. One still on the server that came neither with the
/// others nor alone is left to `retry_missed`.
async fn cache_headers(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    uids: &[u32],
    missed: &mut Missed,
) -> Result<Vec<(i64, u32)>> {
    let (headers, end) = imap::fetch_headers(conn, uids).await;
    let came: HashSet<u32> = headers.iter().map(|f| f.uid).collect();
    let left: Vec<u32> = uids.iter().copied().filter(|uid| !came.contains(uid)).collect();
    let why = match end {
        Ok(()) => imap::omitted(),
        Err(e) if is_letters_fault(&e) => e,
        Err(e) if e.is_unreadable_answer() => {
            insert_headers(store, account_id, folder, headers)?;
            // Letters come in order: the answer broke at the first that did not, most likely.
            if let [broke_at, rest @ ..] = &left[..] {
                store.miss_letter(account_id, folder, *broke_at, now())?;
                store.suspect_letters(account_id, folder, rest)?;
            }
            missed.note(&left, &e);
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    let mut pairs = insert_headers(store, account_id, folder, headers)?;
    if left.is_empty() {
        return Ok(pairs);
    }
    let live = imap::live_uids(conn, &left).await?;
    if let ([_], [uid]) = (uids, &live[..]) {
        store.miss_letter(account_id, folder, *uid, now())?;
        missed.note(&live, &why);
        return Ok(pairs);
    }
    let mut in_a_row = 0;
    for uid in live {
        match ask_alone(conn, uid).await {
            Ok(Asked::Came(header)) => {
                pairs.extend(insert_headers(store, account_id, folder, vec![*header])?);
                in_a_row = 0;
            }
            Ok(Asked::Gone) => {}
            Ok(Asked::Missed(e)) => {
                store.miss_letter(account_id, folder, uid, now())?;
                missed.note(&[uid], &e);
                in_a_row += 1;
                if in_a_row == MISSED_IN_A_ROW {
                    return Err(e);
                }
            }
            Err(e) => {
                if e.is_unreadable_answer() {
                    store.miss_letter(account_id, folder, uid, now())?;
                    missed.note(&[uid], &e);
                }
                return Err(e);
            }
        }
    }
    Ok(pairs)
}

/// A refusal that may be about one letter of those asked for, as against a server that says
/// "not now" to everything.
fn is_letters_fault(e: &Error) -> bool {
    imap::refused(e) && !imap::refused_for_now(e)
}

enum Asked {
    Came(Box<FetchedHeader>),
    /// Not on the server any more.
    Gone,
    Missed(Error),
}

async fn ask_alone(conn: &mut Conn, uid: u32) -> Result<Asked> {
    let (mut headers, end) = imap::fetch_headers(conn, &[uid]).await;
    let why = match end {
        Ok(()) => imap::omitted(),
        Err(e) if is_letters_fault(&e) => e,
        Err(e) => return Err(e),
    };
    if let Some(header) = headers.pop() {
        return Ok(Asked::Came(Box::new(header)));
    }
    Ok(match imap::live_uids(conn, &[uid]).await?[..] {
        [] => Asked::Gone,
        _ => Asked::Missed(why),
    })
}

/// Asks again for the letters of the selected folder that earlier passes did not get. Returns how
/// many came. The pass has read all the rest by now, so a failure of the server ends only the
/// asking; a connection it spoiled is marked broken.
async fn retry_missed(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    missed: &mut Missed,
) -> Result<usize> {
    if conn.broken {
        return Ok(0);
    }
    let mut pairs = Vec::new();
    let due = store.missed_due(account_id, folder, now(), &missed.uids)?;
    let mut in_a_row = 0;
    for uid in due.into_iter().take(BATCH) {
        match ask_alone(conn, uid).await {
            Ok(Asked::Came(header)) => {
                pairs.extend(insert_headers(store, account_id, folder, vec![*header])?);
                store.settle_letter(account_id, folder, uid)?;
                in_a_row = 0;
            }
            Ok(Asked::Gone) => store.settle_letter(account_id, folder, uid)?,
            Ok(Asked::Missed(e)) => {
                store.miss_letter(account_id, folder, uid, now())?;
                missed.note(&[uid], &e);
                in_a_row += 1;
                if in_a_row == MISSED_IN_A_ROW {
                    break;
                }
            }
            Err(e) => {
                // A lost link counts too: the letter may be what loses it.
                store.miss_letter(account_id, folder, uid, now())?;
                missed.note(&[uid], &e);
                conn.broken |= e.link_lost();
                break;
            }
        }
    }
    read_previews(conn, store, folder, &pairs).await?;
    Ok(pairs.len())
}

fn insert_headers(
    store: &Store,
    account_id: &str,
    folder: &str,
    mut headers: Vec<FetchedHeader>,
) -> Result<Vec<(i64, u32)>> {
    let msgs: Vec<NewMessage<'_>> = headers
        .iter_mut()
        .filter(|f| !f.flags.deleted)
        .map(|f| NewMessage {
            uid: f.uid,
            summary: &f.summary,
            fallback_date: f.fallback_date,
            size: f.size,
            flags: f.flags,
            keywords: std::mem::take(&mut f.keywords),
        })
        .collect();
    let ids = off_runtime_thread(|| store.insert_messages(account_id, folder, &msgs))?;
    Ok(ids.into_iter().zip(msgs.iter().map(|m| m.uid)).collect())
}

/// Reads the beginning of the text of the letters just cached (#177). A preview is a
/// nicety: an answer that cannot be read is logged by its kind alone — never the answer
/// itself, a letter's own text may stand in it — and the sync goes on. A failure that left
/// the connection out of step marks it broken, so the worker takes a fresh one instead of
/// reading the tail of the old answer.
async fn read_previews(conn: &mut Conn, store: &Store, folder: &str, pairs: &[(i64, u32)]) -> Result<()> {
    if pairs.is_empty() || conn.broken {
        return Ok(());
    }
    let uids: Vec<u32> = pairs.iter().map(|(_, uid)| *uid).collect();
    let plans = match imap::fetch_snippet_plans(conn, &uids).await {
        Ok(plans) => plans,
        Err(e) => return note_preview_failure(conn, folder, &e),
    };
    let read: HashMap<u32, String> = match imap::fetch_snippet_parts(conn, &plans).await {
        Ok(found) => found.into_iter().collect(),
        Err(e) => return note_preview_failure(conn, folder, &e),
    };
    let id_of: HashMap<u32, i64> = pairs.iter().map(|(id, uid)| (*uid, *id)).collect();
    let texts: Vec<(i64, String)> = plans
        .iter()
        .filter_map(|p| {
            let text = p.stored(read.get(&p.uid()).map(String::as_str))?;
            id_of.get(&p.uid()).map(|id| (*id, text))
        })
        .collect();
    off_runtime_thread(|| store.save_snippets(&texts))
}

/// A preview fetch that failed: the folder and the kind of the error, and nothing of the
/// letters. A failure that may have left the connection out of step marks it broken.
fn note_preview_failure(conn: &mut Conn, folder: &str, e: &Error) -> Result<()> {
    if e.is_transient() {
        conn.broken = true;
    }
    warn_preview_failed(folder, e);
    Ok(())
}

/// The line a failed preview read leaves. The kind of the error and the folder alone: the
/// answer it came from may carry a letter's own text, which does not belong in a log.
fn warn_preview_failed(folder: &str, e: &Error) {
    tracing::warn!(folder, kind = e.kind().as_str(), "preview of new letters not read");
}

/// Searches the folder on the server (operators included, see `query`) and brings
/// found messages missing from the cache into it. Returns local row ids, newest first.
pub async fn search_server(
    conn: &mut Conn,
    store: &Store,
    account_id: &str,
    folder: &str,
    text: &str,
) -> Result<Vec<i64>> {
    let (known_validity, _) = store.folder_state(account_id, folder)?;
    let validity = imap::examine(conn, folder).await?.get();
    if known_validity != validity && (known_validity != 0 || store.uid_range(account_id, folder)?.is_some()) {
        return Err(Error::FolderChanged);
    }
    let q = SearchQuery::parse(text);
    // A label is what the user typed; the server knows it by the mailbox's keyword.
    let mut uids = imap::search_selected(
        conn,
        &query::imap_criteria_with_labels(&q, |name| store.label_keyword(account_id, name).ok().flatten()),
    )
    .await?;
    if known_validity == 0 {
        store.set_folder_state(account_id, folder, validity, 0)?;
    }
    // Old mail first is useless in a result list: keep the newest matches.
    if uids.len() > 300 {
        uids.drain(..uids.len() - 300);
    }
    let known: HashSet<u32> = store.known_uids(account_id, folder)?.into_iter().collect();
    let missing: Vec<u32> = uids.iter().copied().filter(|u| !known.contains(u)).collect();
    fetch_missing(conn, store, account_id, folder, &missing).await?;
    found_rows(store, account_id, folder, &q, &uids)
}

/// The cached rows of the UIDs the server found, newest first. A letter found by importance
/// whose headers the cache never read is high from now on; one it read keeps what it read,
/// and a substring of the server that was wrong drops out of the results.
fn found_rows(store: &Store, account_id: &str, folder: &str, q: &SearchQuery, uids: &[u32]) -> Result<Vec<i64>> {
    if q.important {
        store.set_high(account_id, folder, uids, true)?;
    }
    let mut ids = Vec::with_capacity(uids.len());
    for uid in uids.iter().rev() {
        if let Some(row) = store.find_by_uid(account_id, folder, *uid)?
            && (!q.has_attachment || row.has_attachments)
            && (!q.important || row.importance == crate::domain::Importance::High)
        {
            ids.push(row.id);
        }
    }
    Ok(ids)
}

/// Raw message from the cache, downloaded and indexed on first access.
pub async fn load_body(conn: &mut Conn, store: &Store, id: i64) -> Result<Vec<u8>> {
    if let Some(raw) = store.body(id)? {
        crate::open_timing::OpenTiming::cached(raw.len());
        return Ok(raw);
    }
    let (row, validity) = store.get_at(id)?.ok_or(Error::NotFound)?;
    imap::examine_at(conn, &row.folder, validity).await?;
    let raw = crate::open_timing::OpenTiming::fetching(imap::fetch_raw_selected(conn, row.uid)).await?;
    store.save_body(id, &raw, &message::index_text(&raw))?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::domain::{Flags, FolderRole};
    use crate::imap::Probing;
    use crate::store::NewMessage;
    use std::collections::HashMap;

    /// What the log got while `run` ran.
    fn logged(run: impl FnOnce()) -> String {
        use std::sync::{Arc, Mutex};
        #[derive(Clone, Default)]
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Sink {
            type Writer = Sink;
            fn make_writer(&'a self) -> Sink {
                self.clone()
            }
        }
        let sink = Sink::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(sink.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, run);
        String::from_utf8(sink.0.lock().unwrap().clone()).unwrap()
    }

    /// Criterion (#177): a preview read that failed is logged by its kind and its folder
    /// alone. The answer the error came from may carry a letter's own text.
    #[test]
    fn a_failed_preview_keeps_the_letter_out_of_the_log() {
        // What `async-imap` says when the parser refuses an answer: the answer itself, with
        // the letter's text in it, stands in the message.
        let answer = "Error(Error { input: [66, 79, 68, 89], code: TakeWhile1 }) during parsing of \
                      \"* 1 FETCH (UID 1 BODY[1]<0>{12}\\r\\nСекретное письмо)\"";
        let e = Error::Io(std::io::Error::other(answer));
        let line = logged(|| warn_preview_failed("INBOX", &e));
        assert!(line.contains("WARN") && line.contains("INBOX"), "{line}");
        assert!(line.contains("kind"), "{line}");
        assert!(
            !line.contains("Секретное"),
            "the letter's text is not in the log: {line}"
        );
        assert!(!line.contains("BODY[1]"), "the answer is not in the log: {line}");
    }

    #[test]
    fn letters_not_given_leave_one_line_without_their_text() {
        let answer = "Error(Error { input: [66], code: Tag }) during parsing of \"* 1 FETCH (Секретное письмо\"";
        let e = Error::Imap(async_imap::error::Error::Io(std::io::Error::other(answer)));
        let mut missed = Missed::default();
        missed.note(&[1, 2], &e);
        missed.note(&[2, 3], &e);
        let line = logged(|| missed.warn("INBOX"));
        assert_eq!(line.matches("WARN").count(), 1, "{line}");
        assert!(line.contains("INBOX") && line.contains("count=3"), "{line}");
        assert!(!line.contains("Секретное") && !line.contains("FETCH"), "{line}");
        assert_eq!(logged(|| Missed::default().warn("INBOX")), "");
    }

    fn folder(name: &str) -> Folder {
        Folder {
            name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role: (name == "INBOX").then_some(FolderRole::Inbox),
            selectable: true,
            hidden: false,
        }
    }

    /// What the server answers to `STATUS` of a folder; no entry = it exists.
    #[derive(Default)]
    struct Fake {
        answers: HashMap<&'static str, fn() -> Error>,
        asked: Vec<String>,
    }

    fn nonexistent() -> Error {
        Error::Imap(async_imap::error::Error::No(
            "[NONEXISTENT] Mailbox doesn't exist".into(),
        ))
    }

    fn cut() -> Error {
        Error::Imap(async_imap::error::Error::ConnectionLost)
    }

    impl Probing for Fake {
        async fn status(&mut self, folder: &str) -> Result<()> {
            self.asked.push(folder.to_owned());
            match self.answers.get(folder) {
                Some(make) => Err(make()),
                None => Ok(()),
            }
        }
    }

    /// A cache of the account "a" with the folders and a letter in each.
    fn cached(names: &[&str]) -> Store {
        let store = Store::open_in_memory().unwrap();
        let folders: Vec<Folder> = names.iter().map(|n| folder(n)).collect();
        store.replace_folders("a", &folders).unwrap();
        let summary = message::Summary {
            subject: "Письмо".into(),
            ..Default::default()
        };
        for n in names {
            let msg = NewMessage {
                uid: 1,
                summary: &summary,
                fallback_date: 1,
                size: 1,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            store.insert_message("a", n, &msg).unwrap();
        }
        store
    }

    fn names(store: &Store) -> Vec<String> {
        let mut n = store.cached_folder_names("a").unwrap();
        n.sort();
        n
    }

    fn listed(names: &[&str]) -> Vec<Folder> {
        names.iter().map(|n| folder(n)).collect()
    }

    #[tokio::test]
    async fn a_list_cut_short_keeps_folders_the_server_still_has() {
        let store = cached(&["INBOX", "Sent", "Work"]);
        // LIST ended after INBOX; STATUS finds the others.
        let mut p = Fake::default();
        apply_folder_list(&mut p, &store, "a", &listed(&["INBOX"]), STATUS_PER_PASS)
            .await
            .unwrap();
        assert_eq!(names(&store), ["INBOX", "Sent", "Work"]);
        assert_eq!(store.known_uids("a", "Work").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_folder_the_server_says_is_gone_loses_its_cache() {
        let store = cached(&["INBOX", "Sent", "Work"]);
        let mut p = Fake::default();
        p.answers.insert("Work", nonexistent);
        apply_folder_list(&mut p, &store, "a", &listed(&["INBOX", "Sent"]), STATUS_PER_PASS)
            .await
            .unwrap();
        assert_eq!(names(&store), ["INBOX", "Sent"]);
        assert_eq!(store.known_uids("a", "Work").unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_connection_cut_during_status_deletes_nothing() {
        let store = cached(&["INBOX", "Sent", "Work"]);
        let mut p = Fake::default();
        p.answers.insert("Sent", cut);
        let err = apply_folder_list(&mut p, &store, "a", &listed(&["INBOX"]), STATUS_PER_PASS)
            .await
            .unwrap_err();
        assert!(err.is_transient());
        assert_eq!(names(&store), ["INBOX", "Sent", "Work"]);
    }

    #[tokio::test]
    async fn a_rename_drops_the_old_name_and_adds_the_new() {
        let store = cached(&["INBOX", "Old"]);
        let mut p = Fake::default();
        p.answers.insert("Old", nonexistent);
        apply_folder_list(&mut p, &store, "a", &listed(&["INBOX", "New"]), STATUS_PER_PASS)
            .await
            .unwrap();
        assert_eq!(names(&store), ["INBOX", "New"]);
    }

    #[tokio::test]
    async fn a_no_that_is_not_about_existence_keeps_the_folder() {
        let store = cached(&["INBOX", "Shared"]);
        let mut p = Fake::default();
        p.answers.insert("Shared", || {
            Error::Imap(async_imap::error::Error::No("[NOPERM] Permission denied".into()))
        });
        apply_folder_list(&mut p, &store, "a", &listed(&["INBOX"]), STATUS_PER_PASS)
            .await
            .unwrap();
        assert_eq!(names(&store), ["INBOX", "Shared"]);
    }

    #[tokio::test]
    async fn ghosts_are_dropped_over_several_passes_when_each_asks_a_few() {
        // After a change of language Gmail's folders all get new names: most of the cache is gone.
        let store = cached(&["INBOX", "Keep", "A", "B", "C", "D", "E", "F"]);
        let mut p = Fake::default();
        for n in ["A", "B", "C", "D", "E", "F"] {
            p.answers.insert(n, nonexistent);
        }
        let list = listed(&["INBOX", "Keep"]);
        apply_folder_list(&mut p, &store, "a", &list, 3).await.unwrap();
        assert_eq!(p.asked.len(), 3);
        assert_eq!(names(&store).len(), 5);
        apply_folder_list(&mut p, &store, "a", &list, 3).await.unwrap();
        assert_eq!(names(&store), ["INBOX", "Keep"]);
    }

    #[tokio::test]
    async fn an_answer_that_does_not_say_the_folder_is_gone_keeps_it() {
        let store = cached(&["INBOX", "Odd", "Locked", "Bare"]);
        let mut p = Fake::default();
        p.answers.insert("Odd", || {
            Error::Imap(async_imap::error::Error::No("[SERVERBUG] Internal error".into()))
        });
        p.answers.insert("Locked", || {
            Error::Imap(async_imap::error::Error::No("[LOCKED] Mailbox is locked".into()))
        });
        p.answers.insert("Bare", || {
            Error::Imap(async_imap::error::Error::No("STATUS failed".into()))
        });
        apply_folder_list(&mut p, &store, "a", &listed(&["INBOX"]), STATUS_PER_PASS)
            .await
            .unwrap();
        assert_eq!(names(&store), ["Bare", "INBOX", "Locked", "Odd"]);
    }

    #[tokio::test]
    async fn a_folder_with_children_in_the_list_exists_and_is_not_asked() {
        // [Gmail] is a container no STATUS can open; its children in the list prove it.
        let store = cached(&["INBOX", "[Gmail]", "[Gmail]/Sent"]);
        let mut p = Fake::default();
        p.answers.insert("[Gmail]", nonexistent);
        apply_folder_list(
            &mut p,
            &store,
            "a",
            &listed(&["INBOX", "[Gmail]/Sent"]),
            STATUS_PER_PASS,
        )
        .await
        .unwrap();
        assert!(p.asked.is_empty());
        assert_eq!(names(&store), ["INBOX", "[Gmail]", "[Gmail]/Sent"]);
    }

    #[tokio::test]
    async fn a_full_list_asks_nothing() {
        let store = cached(&["INBOX", "Sent"]);
        let mut p = Fake::default();
        apply_folder_list(&mut p, &store, "a", &listed(&["INBOX", "Sent", "New"]), STATUS_PER_PASS)
            .await
            .unwrap();
        assert!(p.asked.is_empty());
        assert_eq!(names(&store), ["INBOX", "New", "Sent"]);
    }

    #[test]
    fn a_cached_letter_the_server_found_by_importance_is_in_the_results() {
        use crate::domain::FolderRole;
        use crate::store::NewMessage;
        let store = Store::open_in_memory().unwrap();
        store
            .replace_folders(
                "a",
                &[Folder {
                    name: "INBOX".into(),
                    display_name: "INBOX".into(),
                    delimiter: Some("/".into()),
                    role: Some(FolderRole::Inbox),
                    selectable: true,
                    hidden: false,
                }],
            )
            .unwrap();
        let summary = message::Summary {
            subject: "Старое срочное".into(),
            ..Default::default()
        };
        let msg = NewMessage {
            uid: 7,
            summary: &summary,
            fallback_date: 1,
            size: 1,
            flags: Flags::default(),
            keywords: Vec::new(),
        };
        let id = store.insert_message("a", "INBOX", &msg).unwrap();
        // Cached before the importance was read: unknown.
        store.forget_importance(id);
        assert_eq!(
            store.get(id).unwrap().unwrap().importance,
            crate::domain::Importance::Normal
        );
        let q = SearchQuery::parse("is:important");
        // The cache never read it, the server found it by its headers: it is in the results, high from now on.
        assert_eq!(found_rows(&store, "a", "INBOX", &q, &[7]).unwrap(), [id]);
        assert_eq!(
            store.get(id).unwrap().unwrap().importance,
            crate::domain::Importance::High
        );

        // A letter whose summary was read says normal: the substring of the server is not believed.
        let calm = message::Summary {
            subject: "Обычное".into(),
            ..Default::default()
        };
        let known = store
            .insert_message(
                "a",
                "INBOX",
                &NewMessage {
                    uid: 8,
                    summary: &calm,
                    fallback_date: 2,
                    size: 1,
                    flags: Flags::default(),
                    keywords: Vec::new(),
                },
            )
            .unwrap();
        assert!(found_rows(&store, "a", "INBOX", &q, &[8]).unwrap().is_empty());
        assert_eq!(
            store.get(known).unwrap().unwrap().importance,
            crate::domain::Importance::Normal
        );
        // An ordinary search leaves the cache alone.
        let ordinary = SearchQuery::parse("срочное");
        assert_eq!(found_rows(&store, "a", "INBOX", &ordinary, &[7]).unwrap(), [id]);
    }

    fn mark(modseq: u64, exists: u32, uid_next: u32) -> ModSeqMark {
        ModSeqMark {
            modseq,
            exists,
            uid_next,
        }
    }

    #[test]
    fn flags_are_fetched_in_full_without_a_usable_mod_sequence() {
        let now = mark(120, 30, 31);
        assert_eq!(flag_pass(mark(100, 30, 31), now), FlagPass::Since(100));
        assert_eq!(flag_pass(mark(120, 30, 31), now), FlagPass::Unchanged);
        // First pass, after start or a new UIDVALIDITY.
        assert_eq!(flag_pass(ModSeqMark::default(), now), FlagPass::Full);
        // NOMODSEQ or no CONDSTORE.
        assert_eq!(flag_pass(mark(100, 30, 31), mark(0, 30, 31)), FlagPass::Full);
        // The server's mod-sequences went back: a restored mailbox.
        assert_eq!(flag_pass(mark(200, 30, 31), now), FlagPass::Full);
        // No UIDNEXT: expunges could not be counted.
        assert_eq!(flag_pass(mark(100, 30, 0), now), FlagPass::Full);
        assert_eq!(flag_pass(mark(100, 30, 31), mark(120, 30, 0)), FlagPass::Full);
    }

    #[test]
    fn expunges_are_counted_from_exists_and_new_uids() {
        let saved = mark(100, 30, 31);
        assert!(!expunged_since(saved, 30, 0), "nothing happened");
        assert!(!expunged_since(saved, 32, 2), "two arrived");
        assert!(expunged_since(saved, 29, 0), "one expunged");
        assert!(expunged_since(saved, 30, 1), "one arrived, one expunged");
        // Arrived after SELECT: counted among new UIDs, not in EXISTS. Says yes, never no.
        assert!(expunged_since(saved, 30, 1));
        assert!(expunged_since(saved, 0, 5));
    }
}
