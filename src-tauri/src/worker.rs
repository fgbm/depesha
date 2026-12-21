//! Background work for one account: an operations connection that syncs and
//! runs user actions one at a time, and a second connection waiting for changes
//! (IMAP IDLE or EWS streaming notifications). User actions go ahead of background
//! work: a full sync is a pass taken one folder at a time, and actions sent
//! meanwhile run between its folders.

use depesha_core::{best_effort, mailbox_tag, unheard};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use depesha_core::account::Account;
use depesha_core::calendar::Answer;
use depesha_core::domain::{FlagChange, FolderRole};
use depesha_core::idle_pace::{Dropped, IdlePace, POLL_WITHOUT_IDLE};
use depesha_core::imap::IdleOutcome;
use depesha_core::mail::{self, Conn};
use depesha_core::open_timing::OpenTiming;
use depesha_core::port::Move;
use depesha_core::store::{ListQuery, MessageRow, OfflineBatch, Store};
use depesha_core::sync::SyncOptions;
use depesha_core::{Error, Result};
use serde_json::json;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::error::CmdError;
use crate::state::{AccountState, AccountStatus, AppState, OpenSeqs, lock};
use crate::tr;

const FULL_SYNC_EVERY: Duration = Duration::from_secs(5 * 60);
/// Letters whose preview text one round reads (#177): a small batch keeps the mailbox's
/// queue free for the sync and for sending, between rounds.
const SNIPPET_BATCH: u32 = 50;
/// Pause after "server busy" (Exchange throttling) when the server names none; it
/// doubles while the server stays busy.
const BUSY_PAUSE: Duration = Duration::from_secs(5);
/// The longest pause after "server busy": a wrong value must not silence the mailbox.
const BUSY_PAUSE_MAX: Duration = Duration::from_secs(5 * 60);
/// A user action waits out a busy pause this short; a longer one is answered at once.
const USER_WAITS_BUSY: Duration = Duration::from_secs(5);
/// The most moves of one source and target merged into a single `UID MOVE`. A held
/// "archive" key is dozens of them; the cap only keeps one enormous backlog from
/// becoming a single request the server may refuse.
const MAX_COALESCED_MOVES: usize = 1000;
/// The most user actions taken out of the queue in one gather; the rest wait their turn.
const MAX_GATHERED: usize = 2000;
/// A move series is not run at once: the loop waits this long for more moves of the same
/// source and target, so a held key becomes a couple of requests. A lone move never waits.
const MOVE_SETTLE_STEP: Duration = Duration::from_millis(50);
/// How long a move series is gathered before it runs, at most.
const MOVE_SETTLE_MAX: Duration = Duration::from_millis(500);
/// How many quiet steps (no new move) end the gather early.
const MOVE_SETTLE_QUIET: u32 = 2;
/// A single piece of work cannot run forever: long enough for a big body download, short
/// enough that a stall the silence watchdog misses (a server that keeps dribbling bytes)
/// cannot hold the mailbox for hours.
const WORK_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The first pause after a failed connect; it doubles while the network stays down.
const NET_BACKOFF: Duration = Duration::from_secs(5);
/// The longest pause between connect attempts: often enough to notice the network back.
const NET_BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);
/// A wall-clock jump this far ahead of the monotonic clock means the machine slept.
const SLEEP_GAP: Duration = Duration::from_secs(20);
/// A user action is a reason to try the connection again once the last attempt is older
/// than this: the pause after a failed connect is not waited out in full for a user who is
/// right there, but a very fresh attempt is not repeated (it is still in flight).
const USER_RETRY_GAP: Duration = Duration::from_secs(10);

/// The answer windows of a body read somebody waits for (#71): the first byte must come within
/// 30 s, and 25 s between bytes. The connection's own pair (150 s / 60 s) is for the background,
/// where nobody sits in front of the letter. The download has no total limit, only this silence.
const OPENED_WINDOW: (Duration, Duration) = (Duration::from_secs(30), Duration::from_secs(25));

#[derive(Debug)]
pub enum Work {
    /// Every visible folder, one at a time: user actions run between them.
    SyncAll,
    SyncFolder(String),
    LoadBody {
        id: i64,
        /// The window and open sequence the load belongs to: a load whose sequence is
        /// no longer the window's newest is dropped before the server is asked (#71).
        gate: Option<(String, u64)>,
        timing: Option<OpenTiming>,
    },
    /// `validity`: the folder's UIDVALIDITY when the UIDs were read from the cache; the
    /// server refuses the action when the folder was renumbered since (`FolderChanged`).
    SetFlag {
        folder: String,
        validity: u32,
        uids: Vec<u32>,
        change: FlagChange,
    },
    /// Not repeated when its outcome is unknown: the organizer would get the answer twice.
    AnswerMeeting {
        message_id: String,
        answer: Answer,
    },
    Move {
        from: String,
        validity: u32,
        uids: Vec<u32>,
        to: String,
        /// Of `uids`, the letters the action itself is about: only they are marked read
        /// before the move. The rest of a conversation, a letter coming back from the
        /// trash or dragged to a folder keeps its flags.
        seen: Vec<u32>,
    },
    Delete {
        folder: String,
        validity: u32,
        uids: Vec<u32>,
    },
    /// Puts a message into a folder unless one with the same Message-ID is already there.
    Append {
        folder: String,
        raw: Vec<u8>,
        flags: String,
        message_id: Option<String>,
    },
    /// The copy of a sent letter in «Sent», as work of its own: the send round does not
    /// wait for it, and a failure shows in the tasks window, not as a stalled send.
    CopyToSent {
        folder: String,
        raw: Vec<u8>,
        flags: String,
        message_id: Option<String>,
    },
    LoadOlder {
        folder: String,
    },
    /// IMAP SEARCH in the folder; found messages are cached. Returns row ids.
    Search {
        folder: String,
        text: String,
    },
    /// Creates a folder and refreshes the folder list.
    /// Makes a folder, inside `parent` (as the cache names it) or at the top.
    CreateFolder {
        parent: Option<String>,
        name: String,
    },
    /// A colleague's photo from Exchange: `Body` with the picture, `None` without one.
    UserPhoto(String),
    /// Downloads one batch of messages for offline reading; queues the next batch itself.
    Prefetch,
    /// Reads the beginning of the text of the letters whose list row has none yet (#177),
    /// a batch at a time; queues the next batch itself. New mail gets its text in the
    /// sync itself, so this only catches up with what was cached before.
    Snippets,
    /// Moves messages found by Message-ID: an undo, or snoozed mail that returns.
    MoveByMessageId(Move),
    /// Reads the mailbox's quota again (the "Storage" section opened).
    Quota,
    /// How many messages the folder holds on the server (the cache keeps a window of it) and
    /// the bound that counted them.
    FolderCount(String),
    /// Empties Trash, Junk or Drafts on the server (#74).
    EmptyFolder(crate::empty::Request),
    /// Puts labels on messages, or takes them off, by their names.
    SetLabels {
        folder: String,
        validity: u32,
        uids: Vec<u32>,
        add: Vec<depesha_core::acl::Label>,
        remove: Vec<depesha_core::acl::Label>,
    },
    /// Reads a folder's rights, permanent flags and owner; the "Properties" card.
    FolderProps(String),
    /// Checks own labels on a test message in the folder (#42, frame 9).
    CheckLabels {
        folder: String,
        keyword: String,
        message_id: String,
        subject: String,
    },
    /// Takes a label's keyword off the messages of one folder (#42, frame 4Б): IMAP
    /// searches the folder, Exchange drops the category of the same name there. One folder
    /// per work, so the mailbox's queue is not held for the whole account.
    StripLabel {
        folder: String,
        keyword: String,
    },
    /// Renames an Exchange category on every item of the account (#42, frame 7): the name
    /// is the category, so the server rewrite is the rename. IMAP renames quietly, with none.
    RenameCategory {
        from: String,
        to: String,
    },
}

impl Work {
    fn log_name(&self) -> &'static str {
        match self {
            Self::SyncAll => "sync_all",
            Self::SyncFolder(_) => "sync_folder",
            Self::LoadBody { .. } => "load_body",
            Self::SetFlag { .. } => "set_flag",
            Self::AnswerMeeting { .. } => "answer_meeting",
            Self::Move { .. } => "move",
            Self::Delete { .. } => "delete",
            Self::Append { .. } => "append",
            Self::CopyToSent { .. } => "copy_to_sent",
            Self::LoadOlder { .. } => "load_older",
            Self::Search { .. } => "search",
            Self::CreateFolder { .. } => "create_folder",
            Self::UserPhoto(_) => "user_photo",
            Self::Prefetch => "prefetch",
            Self::Snippets => "snippets",
            Self::MoveByMessageId(_) => "move_by_message_id",
            Self::Quota => "quota",
            Self::FolderCount(_) => "folder_count",
            Self::EmptyFolder(_) => "empty_folder",
            Self::SetLabels { .. } => "set_labels",
            Self::FolderProps(_) => "folder_props",
            Self::CheckLabels { .. } => "check_labels",
            Self::StripLabel { .. } => "strip_label",
            Self::RenameCategory { .. } => "rename_category",
        }
    }
}

pub enum Output {
    None,
    Body(Vec<u8>),
    Count(usize),
    Ids(Vec<i64>),
    /// The start of a full sync: the folders to sync in order, name and display name.
    Folders(Vec<(String, String)>),
    /// A folder's props, as the "Properties" card shows them.
    Props(depesha_core::acl::FolderProps),
    /// The outcome of a label check on a test message (#42, frame 9).
    LabelCheck(depesha_core::acl::LabelCheck),
    /// What a folder held on the server when it was counted.
    Counted(usize, mail::Bound),
    /// How far an emptying of a folder got.
    /// How far it got, and the cache ids of the drafts it kept.
    Emptied(depesha_core::clear::Emptied, Vec<i64>),
}

type Reply = oneshot::Sender<Result<Output>>;

/// Background syncs waiting in the queue, by `sync_key`: a second one of the same folder
/// is not queued (a burst of IDLE notices, clicks through folders). The key is let go
/// when the sync starts, so changes during it bring the next one.
type Queued = Arc<PendingSyncs>;

#[derive(Default)]
struct PendingSyncs {
    keys: std::sync::Mutex<HashSet<String>>,
    inbox: PendingInbox,
}

#[derive(Default)]
struct PendingInbox {
    ready: Notify,
    name: std::sync::Mutex<Option<String>>,
}

impl PendingInbox {
    fn request(&self, folder: &str) {
        let mut name = lock(&self.name);
        if name.is_none() {
            *name = Some(folder.to_owned());
            self.ready.notify_one();
        }
    }

    async fn take(&self) -> String {
        loop {
            self.ready.notified().await;
            if let Some(name) = lock(&self.name).take() {
                return name;
            }
        }
    }
}

fn request_inbox(store: &Store, account_id: &str, tx: &mpsc::Sender<Work>, queued: &Queued) {
    match store.folder_by_role(account_id, FolderRole::Inbox) {
        Ok(Some(folder)) => queued.inbox.request(&folder),
        Ok(None) => offer(tx, queued, Work::SyncAll),
        Err(e) => tracing::warn!(account = %mailbox_tag(account_id), kind = e.kind().as_str(), "cannot find inbox"),
    }
}

fn sync_key(work: &Work) -> Option<String> {
    match work {
        Work::SyncAll => Some(String::new()),
        Work::SyncFolder(f) => Some(f.clone()),
        // One round of reading previews at a time: a burst of passes does not pile them up.
        Work::Snippets => Some("snippets".into()),
        _ => None,
    }
}

fn needs_channel(queued: &Queued, key: &str) -> bool {
    if key.eq_ignore_ascii_case("INBOX") {
        // One permit covers every arrival until the worker starts the check between folders.
        queued.inbox.request(key);
        return false;
    }
    lock(&queued.keys).insert(key.to_owned())
}

fn release(queued: &Queued, key: &str) {
    lock(&queued.keys).remove(key);
}

/// Queues background work unless the same sync already waits there.
async fn queue(tx: &mpsc::Sender<Work>, queued: &Queued, work: Work) {
    let key = sync_key(&work);
    if let Some(k) = &key
        && !needs_channel(queued, k)
    {
        return;
    }
    if tx.send(work).await.is_err()
        && let Some(k) = &key
    {
        release(queued, k);
    }
}

/// Like `queue`, without waiting for room: a full queue has enough work in it.
fn offer(tx: &mpsc::Sender<Work>, queued: &Queued, work: Work) {
    let key = sync_key(&work);
    if let Some(k) = &key
        && !needs_channel(queued, k)
    {
        return;
    }
    if tx.try_send(work).is_err()
        && let Some(k) = &key
    {
        release(queued, k);
    }
}

/// Takes the moves of one source and target waiting in `urgent` into `uids`, `seen` and `replies`:
/// a held "archive" key becomes a single `UID MOVE` for all the letters, and both folders
/// are synced once, not once per letter. Every caller keeps its own answer. Only a
/// **continuous** series is merged: the first action of another kind stops the gather and
/// waits in `deferred` in its place, so the order the user asked for is kept (a move, then
/// a flag on a letter, then a move of it must not run as one move and a stale store).
/// Returns how many moves were merged.
#[allow(
    clippy::too_many_arguments,
    reason = "the queues and the three outputs are separate borrows of the loop's locals: a struct would only bundle them for this one call"
)]
fn drain_moves(
    urgent: &mut mpsc::Receiver<(Work, Reply)>,
    deferred: &mut VecDeque<(Work, Reply)>,
    from: &str,
    validity: u32,
    to: &str,
    uids: &mut Vec<u32>,
    seen: &mut Vec<u32>,
    replies: &mut Vec<Reply>,
) -> usize {
    let mut merged = 0usize;
    let mut taken = 0usize;
    while replies.len() < MAX_COALESCED_MOVES && taken < MAX_GATHERED {
        match urgent.try_recv() {
            Ok((
                Work::Move {
                    from: f,
                    validity: v,
                    uids: u,
                    to: t,
                    seen: s,
                },
                reply,
            )) if f == from && v == validity && t == to => {
                uids.extend(u);
                seen.extend(s);
                replies.push(reply);
                merged += 1;
                taken += 1;
            }
            Ok(item) => {
                deferred.push_back(item);
                break;
            }
            Err(_) => break,
        }
    }
    merged
}

/// The same for a flag: a continuous series of `SetFlag` of one folder becomes one `STORE`
/// per change. A UID said more than once ends as the last thing said of it (Seen, then
/// Unseen, then Seen runs as Seen once), so a held "read" or "flag" key is a couple of
/// requests and not one per letter. Another kind of work stops the series and waits its
/// turn. `series` collects `(uid, change)` in the order they arrived.
fn drain_flags(
    urgent: &mut mpsc::Receiver<(Work, Reply)>,
    deferred: &mut VecDeque<(Work, Reply)>,
    folder: &str,
    validity: u32,
    series: &mut Vec<(u32, FlagChange)>,
    replies: &mut Vec<Reply>,
) -> usize {
    let mut merged = 0usize;
    let mut taken = 0usize;
    while replies.len() < MAX_COALESCED_MOVES && taken < MAX_GATHERED {
        match urgent.try_recv() {
            Ok((
                Work::SetFlag {
                    folder: f,
                    validity: v,
                    uids: u,
                    change: c,
                },
                reply,
            )) if f == folder && v == validity => {
                series.extend(u.into_iter().map(|uid| (uid, c)));
                replies.push(reply);
                merged += 1;
                taken += 1;
            }
            Ok(item) => {
                deferred.push_back(item);
                break;
            }
            Err(_) => break,
        }
    }
    merged
}

/// A flag series by change: each UID once per kind of flag, carrying the last change said
/// of that flag, grouped by change so each group is one `STORE`. Groups come in the order
/// their change first took effect, which is only cosmetic. A UID can be in two groups: Seen
/// and Flagged are different flags, and the last word on one does not cancel the other.
fn compact_flags(series: &[(u32, FlagChange)]) -> Vec<(FlagChange, Vec<u32>)> {
    type Slot = (u32, std::mem::Discriminant<FlagChange>);
    let slot = |uid: &u32, change: &FlagChange| -> Slot { (*uid, std::mem::discriminant(change)) };
    let mut last: std::collections::HashMap<Slot, FlagChange> = std::collections::HashMap::new();
    for (uid, change) in series {
        last.insert(slot(uid, change), *change);
    }
    let mut placed: HashSet<Slot> = HashSet::new();
    let mut groups: Vec<(FlagChange, Vec<u32>)> = Vec::new();
    for (uid, change) in series {
        let key = slot(uid, change);
        if !placed.insert(key) || last.get(&key) != Some(change) {
            continue;
        }
        match groups.iter_mut().find(|(g, _)| g == change) {
            Some((_, u)) => u.push(*uid),
            None => groups.push((*change, vec![*uid])),
        }
    }
    groups
}

/// The same for labels: a continuous series of `SetLabels` of one folder with the same
/// labels becomes one request for all the UIDs. Another kind of work stops the series and
/// waits its turn.
#[allow(
    clippy::too_many_arguments,
    reason = "the same borrows as `drain_moves`: the queues and the outputs of the loop, which a struct would only bundle"
)]
fn drain_labels(
    urgent: &mut mpsc::Receiver<(Work, Reply)>,
    deferred: &mut VecDeque<(Work, Reply)>,
    folder: &str,
    validity: u32,
    add: &[depesha_core::acl::Label],
    remove: &[depesha_core::acl::Label],
    uids: &mut Vec<u32>,
    replies: &mut Vec<Reply>,
) -> usize {
    let mut merged = 0usize;
    let mut taken = 0usize;
    while replies.len() < MAX_COALESCED_MOVES && taken < MAX_GATHERED {
        match urgent.try_recv() {
            Ok((
                Work::SetLabels {
                    folder: f,
                    validity: v,
                    uids: u,
                    add: a,
                    remove: r,
                },
                reply,
            )) if f == folder && v == validity && a == add && r == remove => {
                uids.extend(u);
                replies.push(reply);
                merged += 1;
                taken += 1;
            }
            Ok(item) => {
                deferred.push_back(item);
                break;
            }
            Err(_) => break,
        }
    }
    merged
}

/// A series of the same work is under way (more than one caller): let it gather a moment, so
/// a held key is a couple of requests, not one per letter. A lone one runs at once. `drain`
/// takes whatever has queued meanwhile into `replies`. The first action of another kind
/// ends the series: it waits in `deferred`, and the gather stops there so the order the
/// user asked for is kept.
async fn settle_series(
    urgent: &mut mpsc::Receiver<(Work, Reply)>,
    deferred: &mut VecDeque<(Work, Reply)>,
    replies: &mut Vec<Reply>,
    mut drain: impl FnMut(&mut mpsc::Receiver<(Work, Reply)>, &mut VecDeque<(Work, Reply)>, &mut Vec<Reply>),
) {
    if replies.len() <= 1 {
        return;
    }
    let deadline = tokio::time::Instant::now() + MOVE_SETTLE_MAX;
    let mut settled = 0u32;
    while replies.len() < MAX_COALESCED_MOVES && settled < MOVE_SETTLE_QUIET && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(MOVE_SETTLE_STEP).await;
        let before = replies.len();
        let queued = deferred.len();
        drain(urgent, deferred, replies);
        // A foreign action was set aside: the series is over, nothing behind it is merged.
        if deferred.len() > queued {
            break;
        }
        settled = if replies.len() == before { settled + 1 } else { 0 };
    }
}

/// Every caller of a merged batch gets its own answer; the work itself answers `None`.
fn answer_all(replies: Vec<Reply>, result: Result<Output>) {
    match result {
        Ok(_) => {
            for reply in replies {
                unheard(reply.send(Ok(Output::None)));
            }
        }
        Err(e) => {
            for reply in replies {
                unheard(reply.send(Err(e.clone())));
            }
        }
    }
}

#[derive(Default)]
struct MailboxPause(std::sync::Mutex<bool>);

impl MailboxPause {
    fn is_paused(&self) -> bool {
        *lock(&self.0)
    }

    fn resume(&self) {
        *lock(&self.0) = false;
    }

    fn publish(&self, status: AccountStatus, send: impl FnOnce(AccountStatus)) {
        // IDLE and operations publish concurrently. A late success must not hide a login refusal.
        let mut paused = lock(&self.0);
        if *paused {
            return;
        }
        if status.state == AccountState::Paused {
            *paused = true;
        }
        send(status);
    }
}

#[derive(Clone)]
pub struct Worker {
    /// Reading a letter's body: it goes ahead of the moves waiting in `urgent`, so
    /// opening mail does not stand in line behind a series of archives.
    reads: mpsc::Sender<(Work, Reply)>,
    /// User actions and other work somebody waits for; they go ahead of `background`.
    urgent: mpsc::Sender<(Work, Reply)>,
    /// Work nobody asked for just now (snoozed mail coming back, a Sent copy, a photo):
    /// it waits behind the user's actions and the bodies being read, ahead of `background`.
    quiet: mpsc::Sender<(Work, Reply)>,
    background: mpsc::Sender<Work>,
    queued: Queued,
    tasks: Arc<Vec<JoinHandle<()>>>,
    /// Set after errors only the user can fix; stops automatic reconnects.
    paused: Arc<MailboxPause>,
}

/// The mailbox's queue as the core's scenarios see it (`MailQueue`): background work by
/// default, which a paused mailbox refuses, or the user's own (`Queue::urgent`).
pub struct Queue {
    worker: Worker,
    store: Arc<depesha_core::store::Store>,
    account_id: String,
    background: bool,
}

impl Queue {
    /// The queue of the mailbox `account_id`; the error says it is not running.
    pub fn background(state: &AppState, account_id: &str) -> crate::error::CmdResult<Self> {
        Ok(Self {
            worker: state.worker(account_id)?,
            store: state.store.clone(),
            account_id: account_id.to_owned(),
            background: true,
        })
    }

    pub fn urgent(state: &AppState, account_id: &str) -> crate::error::CmdResult<Self> {
        Ok(Self {
            background: false,
            ..Self::background(state, account_id)?
        })
    }

    async fn run(&self, work: Work) -> Result<Output> {
        if self.background {
            self.worker.run_background(work).await
        } else {
            self.worker.run(work).await
        }
    }
}

impl depesha_core::port::MailQueue for Queue {
    async fn move_by_message_id(&mut self, m: Move) -> Result<usize> {
        match self.run(Work::MoveByMessageId(m)).await? {
            Output::Count(n) => Ok(n),
            _ => Err(Error::Protocol(
                "a move was answered with something else than a count".into(),
            )),
        }
    }

    async fn ensure_sent_folder(&mut self) -> Result<String> {
        let sent = |store: &depesha_core::store::Store, id: &str| store.folder_by_role(id, FolderRole::Sent);
        if let Some(folder) = sent(&self.store, &self.account_id)? {
            return Ok(folder);
        }
        // Not `actions::role_folder`: it asks as the user does, past the pause of the mailbox.
        match self.create_folder(crate::lang::pick("Sent", "Отправленные")).await {
            Ok(()) => sent(&self.store, &self.account_id)?.ok_or(Error::NotFound),
            Err(e) if e.append_refused() => Err(Error::CopyRefused(crate::localize::error_now(&e))),
            Err(e) => Err(e),
        }
    }

    async fn create_folder(&mut self, name: &str) -> Result<()> {
        self.run(Work::CreateFolder {
            parent: None,
            name: name.to_owned(),
        })
        .await
        .map(drop)
    }

    async fn strip_label(&mut self, folder: &str, label: &str) -> Result<usize> {
        let work = Work::StripLabel {
            folder: folder.to_owned(),
            keyword: label.to_owned(),
        };
        // Any other answer is a folder with nothing to count.
        Ok(match self.run(work).await? {
            Output::Count(n) => n,
            _ => 0,
        })
    }

    async fn copy_to_sent(&mut self, folder: &str, raw: &[u8], flags: &str, message_id: Option<&str>) -> Result<()> {
        let work = Work::CopyToSent {
            folder: folder.to_owned(),
            raw: raw.to_vec(),
            flags: flags.to_owned(),
            message_id: message_id.map(str::to_owned),
        };
        self.run(work).await.map(drop)
    }

    async fn set_flag(&mut self, folder: &str, message_id: &str, change: FlagChange) -> Result<()> {
        // The UID and the UIDVALIDITY it was read under are the cache's.
        let (row, validity) = self
            .store
            .find_by_message_id(&self.account_id, folder, message_id)?
            .and_then(|r| self.store.get_at(r.id).ok().flatten())
            .ok_or(Error::NotFound)?;
        let work = Work::SetFlag {
            folder: row.folder,
            validity,
            uids: vec![row.uid],
            change,
        };
        self.run(work).await.map(drop)
    }
}

impl Worker {
    pub fn stop(&self) {
        for t in self.tasks.iter() {
            t.abort();
        }
    }

    /// Queues background work without waiting; a sync already waiting is not queued twice.
    pub fn kick(&self, work: Work) {
        offer(&self.background, &self.queued, work);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.is_paused()
    }

    /// Runs work on the operations connection and waits for the result.
    pub async fn run(&self, work: Work) -> Result<Output> {
        // A user action is a reason to try again even after a fatal error.
        self.paused.resume();
        self.call(work).await
    }

    /// Like `run`, for work nobody asked for just now (snoozed mail coming back, a
    /// colleague's photo, the copy in Sent): a paused mailbox stays paused, so a
    /// wrong password is not tried every few seconds and an AD account is not locked.
    pub async fn run_background(&self, work: Work) -> Result<Output> {
        if self.is_paused() {
            return Err(Error::Paused);
        }
        self.call_quiet(work).await
    }

    async fn call(&self, work: Work) -> Result<Output> {
        let (reply, rx) = oneshot::channel();
        // Reading a body jumps ahead of the moves waiting to run; everything else queues
        // behind them.
        let tx = if let Work::LoadBody { timing, .. } = &work {
            if let Some(timing) = timing {
                timing.queued();
            }
            &self.reads
        } else {
            &self.urgent
        };
        tx.send((work, reply)).await.map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }

    /// Work nobody waits on with their hand on the keyboard: it queues behind the user's
    /// actions and the bodies being opened, not among them.
    async fn call_quiet(&self, work: Work) -> Result<Output> {
        let (reply, rx) = oneshot::channel();
        self.quiet.send((work, reply)).await.map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }
}

/// More than this many unfinished moves are forgotten, so a mailbox that is down for good
/// does not make the set grow without end.
const MAX_UNFINISHED_MOVES: usize = 10_000;

/// A letter as a move names it.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Named {
    Uid(u32),
    MessageId(String),
}

/// `(source, target, letter)`.
type LetterMove = (String, String, Named);

/// The letters `op` moves; none when it is no move.
fn letter_moves(op: &Op<'_>) -> Vec<LetterMove> {
    let (from, to, letters): (_, _, Vec<Named>) = match op {
        Op::Work(Work::Move { from, uids, to, .. }) => (from, to, uids.iter().copied().map(Named::Uid).collect()),
        Op::Work(Work::MoveByMessageId(m)) => {
            let ids = m.message_ids.iter().cloned();
            (&m.from, &m.to, ids.map(Named::MessageId).collect())
        }
        _ => return Vec::new(),
    };
    letters.into_iter().map(|l| (from.clone(), to.clone(), l)).collect()
}

/// Whether `op` is a move some of whose letters were already tried and did not finish.
fn is_unfinished(unfinished: &HashSet<LetterMove>, op: &Op<'_>) -> bool {
    letter_moves(op).iter().any(|letter| unfinished.contains(letter))
}

/// Remembers a move that failed, forgets one that went through.
fn note_move(unfinished: &mut HashSet<LetterMove>, op: &Op<'_>, done: bool) {
    for letter in letter_moves(op) {
        if done {
            unfinished.remove(&letter);
        } else {
            unfinished.insert(letter);
        }
    }
    if unfinished.len() > MAX_UNFINISHED_MOVES {
        unfinished.clear();
    }
}

/// Errors that repeat until the user acts; retrying them may also lock an AD account.
fn needs_user(e: &Error) -> bool {
    kind_needs_user(e.kind())
}

/// The kinds of [`needs_user`], for an error already turned into a `CmdError`.
pub(crate) fn kind_needs_user(kind: depesha_core::ErrorKind) -> bool {
    use depesha_core::ErrorKind as K;
    matches!(kind, K::Auth | K::Certificate | K::NoTls | K::ImapUnavailable)
}

/// How long to send nothing after "server busy": the server's own word, within
/// bounds; otherwise `BUSY_PAUSE`, doubled for each busy answer in a row (`streak`).
fn busy_pause(back_off: Option<Duration>, streak: u32) -> Duration {
    match back_off {
        Some(d) if !d.is_zero() => d.min(BUSY_PAUSE_MAX),
        _ => BUSY_PAUSE.saturating_mul(1 << streak.min(16)).min(BUSY_PAUSE_MAX),
    }
}

/// The pause after a failed connect, doubled each time with a ceiling: with no network
/// every action would otherwise wait out its own 20 s connect before failing.
fn net_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        NET_BACKOFF
    } else {
        (current * 2).min(NET_BACKOFF_MAX)
    }
}

/// "No network" as a transient error; the wording comes from `io_text`.
fn no_network() -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::NetworkUnreachable,
        "no network",
    ))
}

/// Whether the machine slept since the last call: the wall clock ran on, the monotonic
/// one did not. Updates both marks.
fn slept_since(last_wall: &mut SystemTime, last_mono: &mut Instant) -> bool {
    let wall = SystemTime::now();
    let mono = Instant::now();
    let slept = wall.duration_since(*last_wall).unwrap_or_default() > mono.duration_since(*last_mono) + SLEEP_GAP;
    *last_wall = wall;
    *last_mono = mono;
    slept
}

/// Whether a failed connect still holds the mailbox out of touch: work gets an error at
/// once then, instead of another 20 s connect. Wall clock, not the monotonic one, so the
/// pause runs on while the machine sleeps rather than freezing until it wakes.
fn out_of_touch(until: Option<SystemTime>, now: SystemTime) -> bool {
    until.is_some_and(|t| t > now)
}

/// Whether a user action is a reason to try the connection again: yes once the last
/// attempt is older than `USER_RETRY_GAP` (or there was none). A very fresh attempt is
/// not repeated — it is probably still in flight.
fn may_retry_now(last_try: Option<SystemTime>, now: SystemTime) -> bool {
    last_try.is_none_or(|t| now.duration_since(t).unwrap_or_default() >= USER_RETRY_GAP)
}

/// Whether the network pause is let go before the work: only for the user, who is waiting.
/// Background work with a caller (a Sent copy, a photo) sits the pause out like the rest.
fn lifts_net_pause(user_waits: bool, last_try: Option<SystemTime>, now: SystemTime) -> bool {
    user_waits && may_retry_now(last_try, now)
}

// Before a login, with why the keyring gives no secret now. The rest of the keyring is lifted only here, where the
// secret is needed, and for a person who waits: background work of the other mailboxes would open the window of the
// system again. Once for one piece of work: its second login after a lost connection does not lift it.
fn keyring_for_login(no_secret: Option<Error>, may_lift: &mut bool) -> Result<()> {
    let Some(error) = no_secret else {
        return Ok(());
    };
    if !std::mem::take(may_lift) {
        return Err(error);
    }
    crate::secrets::lift_rest();
    Ok(())
}

// A login refused after this work was queued must stop it from connecting again.
async fn dispatch_quiet<F, Fut>(paused: &MailboxPause, handle: F) -> Result<Output>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Output>>,
{
    if paused.is_paused() {
        return Err(Error::Paused);
    }
    handle().await
}

pub fn spawn(state: Arc<AppState>, account: Account) -> Worker {
    let (reads, reads_rx) = mpsc::channel(64);
    let (urgent, urgent_rx) = mpsc::channel(64);
    let (quiet, quiet_rx) = mpsc::channel(64);
    let (background, background_rx) = mpsc::channel(64);
    let paused = Arc::new(MailboxPause::default());
    let queued: Queued = Arc::default();
    let schedule = SyncSchedule::new();
    let net_up = schedule.net_up.clone();
    let ops = Ops {
        state: state.clone(),
        account: account.clone(),
        conn: None,
        notify_new: false,
        pass: None,
        busy_until: None,
        busy_streak: 0,
        background: background.clone(),
        paused: paused.clone(),
        queued: queued.clone(),
        deferred: VecDeque::new(),
        no_network_until: None,
        net_backoff: Duration::ZERO,
        last_net_try: None,
        schedule,
        left_out: LeftOut::default(),
        unfinished_moves: HashSet::new(),
        last_wall: SystemTime::now(),
        last_mono: Instant::now(),
        addresses_asked: false,
    };
    let ops = tokio::spawn(ops.run(reads_rx, urgent_rx, quiet_rx, background_rx));
    let idle = tokio::spawn(idle_loop(
        state,
        account,
        background.clone(),
        paused.clone(),
        queued.clone(),
        net_up,
    ));
    let worker = Worker {
        reads,
        urgent,
        quiet,
        background,
        queued,
        tasks: Arc::new(vec![ops, idle]),
        paused,
    };
    worker.kick(Work::SyncAll);
    worker
}

struct SyncSchedule {
    full: tokio::time::Instant,
    retry: Option<SyncRetry>,
    delay: Duration,
    net_up: Arc<Notify>,
}

struct SyncRetry {
    // None covers the whole mailbox, including the inbox.
    folder: Option<String>,
    due: tokio::time::Instant,
}

impl SyncSchedule {
    fn new() -> Self {
        Self {
            full: tokio::time::Instant::now() + FULL_SYNC_EVERY,
            retry: None,
            delay: Duration::ZERO,
            net_up: Arc::default(),
        }
    }

    async fn retry_work(&self, stepping: bool) -> Work {
        let Some(retry) = self.retry.as_ref().filter(|r| !stepping || r.folder.is_some()) else {
            return std::future::pending().await;
        };
        if retry.due > tokio::time::Instant::now() {
            tokio::time::sleep_until(retry.due).await;
        }
        match &retry.folder {
            Some(folder) => Work::SyncFolder(folder.clone()),
            None => Work::SyncAll,
        }
    }

    fn failed(&mut self, work: &Work, error: &Error, now: tokio::time::Instant) {
        if needs_user(error) {
            self.retry = None;
            self.delay = Duration::ZERO;
            return;
        }
        let folder = match work {
            Work::SyncAll => None,
            Work::SyncFolder(name) if name.eq_ignore_ascii_case("INBOX") => Some(name.clone()),
            _ => return,
        };
        if matches!(error, Error::Busy { .. }) {
            return;
        }
        if !error.is_transient() {
            self.succeeded(work);
            return;
        }
        // A fresh IDLE notification during backoff must not postpone the pending check.
        let retry = self.retry.get_or_insert(SyncRetry { folder, due: now });
        if matches!(work, Work::SyncAll) {
            retry.folder = None;
        }
        if retry.due <= now {
            self.delay = net_backoff(self.delay);
            retry.due = now + self.delay;
        }
    }

    fn succeeded(&mut self, work: &Work) {
        let inbox_pending = self.retry.as_ref().is_some_and(|r| r.folder.is_some());
        let covered = match work {
            Work::SyncAll => !inbox_pending,
            Work::SyncFolder(name) => inbox_pending && name.eq_ignore_ascii_case("INBOX"),
            _ => false,
        };
        if covered {
            self.retry = None;
            self.delay = Duration::ZERO;
        }
    }
}

/// What the operations loop takes up next.
enum Next {
    User(Work, Reply),
    /// Work nobody is waiting on with their hand on the keyboard; it answers its caller.
    Quiet(Work, Reply),
    Background(Work),
    /// The next folder of the full sync under way.
    Step,
    Scheduled(Work),
    Reconnected,
    Closed,
}

impl Next {
    fn user((work, reply): (Work, Reply)) -> Self {
        if let Work::LoadBody {
            timing: Some(timing), ..
        } = &work
        {
            timing.dequeued();
        }
        Self::User(work, reply)
    }
}

/// Reads first (a body somebody is opening), then user actions in the order sent, then the
/// quiet work (snoozed mail coming back, a Sent copy, a photo), then the full sync under way
/// (`stepping`), one folder per call, and other background work last. Actions taken out of
/// `urgent` but not run yet wait in `deferred` and go before it. While a busy server asks to
/// wait (`busy_until`), only user actions are taken: they get their answer at once.
#[allow(
    clippy::too_many_arguments,
    reason = "one receiver for each priority plus the loop's state, each borrowed apart from the rest of `Ops`; a struct would only bundle them for this one call"
)]
async fn next(
    reads: &mut mpsc::Receiver<(Work, Reply)>,
    urgent: &mut mpsc::Receiver<(Work, Reply)>,
    quiet: &mut mpsc::Receiver<(Work, Reply)>,
    deferred: &mut VecDeque<(Work, Reply)>,
    background: &mut mpsc::Receiver<Work>,
    inbox: &PendingInbox,
    schedule: &mut SyncSchedule,
    stepping: bool,
    busy_until: Option<tokio::time::Instant>,
) -> Next {
    // What a previous gather took out of the queue and did not run yet.
    if let Some((work, reply)) = deferred.pop_front() {
        return Next::user((work, reply));
    }
    if let Some(until) = busy_until
        && until > tokio::time::Instant::now()
    {
        tokio::select! {
            biased;
            item = reads.recv() => return item.map_or(Next::Closed, Next::user),
            item = urgent.recv() => return item.map_or(Next::Closed, Next::user),
            _ = tokio::time::sleep_until(until) => {}
        }
    }
    tokio::select! {
        biased;
        () = schedule.net_up.notified() => Next::Reconnected,
        item = reads.recv() => item.map_or(Next::Closed, Next::user),
        item = urgent.recv() => item.map_or(Next::Closed, Next::user),
        item = quiet.recv() => item.map_or(Next::Closed, |(w, r)| Next::Quiet(w, r)),
        name = inbox.take() => Next::Background(Work::SyncFolder(name)),
        () = tokio::time::sleep_until(schedule.full), if !stepping => {
            schedule.full = tokio::time::Instant::now() + FULL_SYNC_EVERY;
            Next::Scheduled(Work::SyncAll)
        },
        work = schedule.retry_work(stepping) => Next::Scheduled(work),
        () = std::future::ready(()), if stepping => Next::Step,
        item = background.recv() => item.map_or(Next::Closed, Next::Background),
    }
}

async fn sync_or_read(
    reads: &mut mpsc::Receiver<(Work, Reply)>,
    opens: &OpenSeqs,
    retry_inbox: Option<(&PendingInbox, &str)>,
    sync: impl std::future::Future<Output = Result<Output>>,
) -> ControlFlow<(Work, Reply), Result<Output>> {
    let live_read = async {
        while let Some((work, reply)) = reads.recv().await {
            if reply.is_closed() {
                continue;
            }
            if let Work::LoadBody {
                gate: Some((window, seq)),
                ..
            } = &work
                && !crate::state::open_is_current(opens, window, *seq)
            {
                unheard(reply.send(Ok(Output::None)));
                continue;
            }
            return Some((work, reply));
        }
        None
    };
    // A finished folder may already have committed its sync checkpoint.
    tokio::select! {
        biased;
        result = sync => ControlFlow::Continue(result),
        Some(read) = live_read => {
            if let Some((inbox, name)) = retry_inbox {
                inbox.request(name);
            }
            ControlFlow::Break(read)
        }
    }
}

/// A full sync under way: the folders left. It ends after the last one, so the task in
/// the tasks window and `mark_synced` stay one per pass.
struct Pass {
    folders: VecDeque<(String, String)>,
    done: u64,
    total: u64,
    /// `sync_now` callers waiting for the end of the pass.
    waiting: Vec<Reply>,
    inbox_error: Option<Error>,
}

impl Pass {
    fn new(folders: Vec<(String, String)>, reply: Option<Reply>) -> Self {
        let has_inbox = folders.iter().any(|(name, _)| name.eq_ignore_ascii_case("INBOX"));
        Self {
            total: folders.len() as u64,
            folders: folders.into(),
            done: 0,
            waiting: reply.into_iter().collect(),
            inbox_error: (!has_inbox).then(|| Error::Protocol("LIST omitted a selectable INBOX".into())),
        }
    }

    fn advance(&mut self, refusal: Option<Error>) -> bool {
        if let Some((folder, _)) = self.folders.pop_front() {
            self.done += 1;
            if folder.eq_ignore_ascii_case("INBOX") {
                self.inbox_error = refusal;
            }
        }
        self.folders.is_empty()
    }
}

/// What the operations connection does in one go.
#[derive(Clone, Copy)]
enum Op<'a> {
    Work(&'a Work),
    /// One folder of a full sync: its own errors are logged and the pass goes on.
    PassFolder(&'a str),
}

impl Op<'_> {
    fn log_failure(self, account_id: &str, stage: &'static str, attempt: u8, reconnect_retry: bool, error: &Error) {
        let work = match self {
            Self::Work(work) => work.log_name(),
            Self::PassFolder(_) => "sync_pass_folder",
        };
        tracing::debug!(
            account = %mailbox_tag(account_id),
            work,
            stage,
            attempt,
            reconnect_retry,
            kind = error.kind().as_str(),
            tag = error.tag(),
            "operation failure detail"
        );
    }
}

#[derive(Clone, Copy)]
enum WorkOrigin {
    Foreground,
    BackgroundCall,
    Background,
    Pass { has_waiter: bool },
}

impl WorkOrigin {
    fn context(self) -> &'static str {
        match self {
            Self::Foreground | Self::Pass { has_waiter: true } => "foreground",
            Self::Background | Self::BackgroundCall | Self::Pass { has_waiter: false } => "background",
        }
    }
}

fn log_work_error(account_id: &str, work: &Work, origin: WorkOrigin, error: &Error) {
    tracing::warn!(
        account = %mailbox_tag(account_id),
        work = work.log_name(),
        context = origin.context(),
        kind = error.kind().as_str(),
        tag = error.tag(),
        "operation failed"
    );
}

/// The operations loop and what it keeps between tasks.
struct Ops {
    state: Arc<AppState>,
    account: Account,
    conn: Option<Conn>,
    notify_new: bool,
    pass: Option<Pass>,
    /// Exchange said it is busy: nothing goes to the server before this.
    busy_until: Option<tokio::time::Instant>,
    /// Busy answers in a row, for the growing pause.
    busy_streak: u32,
    /// For work the loop queues itself: the next offline batch, a retry after "busy".
    background: mpsc::Sender<Work>,
    paused: Arc<MailboxPause>,
    queued: Queued,
    /// User actions already taken from a receiver. They run before polling the queues again.
    deferred: VecDeque<(Work, Reply)>,
    /// A failed connect puts the mailbox out of touch until this: work gets an error at
    /// once instead of one 20 s connect after another. Wall clock: the pause runs on
    /// while the machine sleeps.
    no_network_until: Option<SystemTime>,
    /// The current pause after a failed connect, growing with each failure.
    net_backoff: Duration,
    /// When the operations connection last tried to connect: a user action past
    /// `USER_RETRY_GAP` tries again rather than waiting the pause out.
    last_net_try: Option<SystemTime>,
    schedule: SyncSchedule,
    left_out: LeftOut,
    /// The moves that failed and were not done since. The same move asked again (the toast's
    /// «Retry», after «no answer», the next round of a snoozed letter) is a resumed one: without
    /// MOVE it may have got as far as the COPY, and a plain repeat would copy the letter twice.
    unfinished_moves: HashSet<LetterMove>,
    /// When the loop last ran: a wall clock ahead of the monotonic one means sleep.
    last_wall: SystemTime,
    last_mono: Instant,
    /// Exchange was asked about the mailbox's own addresses, and no second ask is due in this
    /// session: what it names is in the settings, and what it does not name it will not name
    /// later either (0.8.13, ступень 4).
    addresses_asked: bool,
}

impl Ops {
    #[allow(
        clippy::too_many_lines,
        reason = "the worker's loop and its dispatch: one arm for each kind of work, in the order the queues are served"
    )]
    async fn run(
        mut self,
        mut reads: mpsc::Receiver<(Work, Reply)>,
        mut urgent: mpsc::Receiver<(Work, Reply)>,
        mut quiet: mpsc::Receiver<(Work, Reply)>,
        mut background: mpsc::Receiver<Work>,
    ) {
        loop {
            match next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut self.deferred,
                &mut background,
                &self.queued.inbox,
                &mut self.schedule,
                self.pass.is_some(),
                self.busy_until,
            )
            .await
            {
                Next::Closed => return,
                Next::User(Work::SyncAll, reply) => self.user_sync_all(reply).await,
                Next::User(work, reply) => {
                    // A move gathers the moves of the same source and target waiting
                    // behind it: a held "archive" key is one `UID MOVE`, not dozens.
                    match work {
                        Work::Move {
                            from,
                            validity,
                            mut uids,
                            to,
                            mut seen,
                        } => {
                            let mut replies = vec![reply];
                            let queued = self.deferred.len();
                            drain_moves(
                                &mut urgent,
                                &mut self.deferred,
                                &from,
                                validity,
                                &to,
                                &mut uids,
                                &mut seen,
                                &mut replies,
                            );
                            // A foreign action was set aside: the series is over, settle not.
                            if self.deferred.len() == queued {
                                settle_series(&mut urgent, &mut self.deferred, &mut replies, |u, d, r| {
                                    drain_moves(u, d, &from, validity, &to, &mut uids, &mut seen, r);
                                })
                                .await;
                            }
                            let merged = Work::Move {
                                from,
                                validity,
                                uids,
                                to,
                                seen,
                            };
                            let result = self.user(&merged).await;
                            self.report(&merged, &result, WorkOrigin::Foreground);
                            answer_all(replies, result);
                        }
                        // A held "read" or "flag" key: one `STORE` per change for the
                        // whole series, and a UID said twice ends as the last thing said.
                        Work::SetFlag {
                            folder,
                            validity,
                            mut uids,
                            change,
                        } => {
                            let mut series: Vec<(u32, FlagChange)> = uids.drain(..).map(|uid| (uid, change)).collect();
                            let mut replies = vec![reply];
                            let queued = self.deferred.len();
                            drain_flags(
                                &mut urgent,
                                &mut self.deferred,
                                &folder,
                                validity,
                                &mut series,
                                &mut replies,
                            );
                            if self.deferred.len() == queued {
                                settle_series(&mut urgent, &mut self.deferred, &mut replies, |u, d, r| {
                                    drain_flags(u, d, &folder, validity, &mut series, r);
                                })
                                .await;
                            }
                            let mut result = Ok(Output::None);
                            for (change, uids) in compact_flags(&series) {
                                let merged = Work::SetFlag {
                                    folder: folder.clone(),
                                    validity,
                                    uids,
                                    change,
                                };
                                result = self.user(&merged).await;
                                self.report(&merged, &result, WorkOrigin::Foreground);
                                if result.is_err() {
                                    // The rest of the series is not applied either: the
                                    // caller hears why, and retries the whole thing.
                                    break;
                                }
                            }
                            answer_all(replies, result);
                        }
                        // A held label key: one request for the whole series.
                        Work::SetLabels {
                            folder,
                            validity,
                            mut uids,
                            add,
                            remove,
                        } => {
                            let mut replies = vec![reply];
                            let queued = self.deferred.len();
                            drain_labels(
                                &mut urgent,
                                &mut self.deferred,
                                &folder,
                                validity,
                                &add,
                                &remove,
                                &mut uids,
                                &mut replies,
                            );
                            if self.deferred.len() == queued {
                                settle_series(&mut urgent, &mut self.deferred, &mut replies, |u, d, r| {
                                    drain_labels(u, d, &folder, validity, &add, &remove, &mut uids, r);
                                })
                                .await;
                            }
                            let merged = Work::SetLabels {
                                folder,
                                validity,
                                uids,
                                add,
                                remove,
                            };
                            let result = self.user(&merged).await;
                            self.report(&merged, &result, WorkOrigin::Foreground);
                            answer_all(replies, result);
                        }
                        other => {
                            let result = self.user(&other).await;
                            self.report(&other, &result, WorkOrigin::Foreground);
                            unheard(reply.send(result));
                        }
                    }
                }
                // Background work with a caller: the same handling as a user action, only
                // queued below the user's own and behind the bodies being read.
                Next::Quiet(work, reply) => {
                    // The serve and the report go inside the guard, so work refused at dispatch
                    // reaches neither the server nor the mailbox's status.
                    let paused = self.paused.clone();
                    let result = dispatch_quiet(&paused, || async {
                        let result = self.serve(&work, false).await;
                        self.report(&work, &result, WorkOrigin::BackgroundCall);
                        result
                    })
                    .await;
                    unheard(reply.send(result));
                }
                Next::Step => self.step(&mut reads).await,
                Next::Background(work) => {
                    if let Some(k) = sync_key(&work) {
                        release(&self.queued, &k);
                    }
                    if !self.paused.is_paused() {
                        self.background(work, &mut reads).await;
                    }
                }
                Next::Scheduled(work) => {
                    if self.paused.is_paused() {
                        self.schedule.retry = None;
                    } else {
                        self.background(work, &mut reads).await;
                    }
                }
                Next::Reconnected => {
                    if self.no_network_until.take().is_some()
                        && let Some(retry) = &mut self.schedule.retry
                    {
                        retry.due = tokio::time::Instant::now();
                    }
                }
            }
        }
    }

    fn sync_task(&self) -> String {
        format!("sync:{}", self.account.id)
    }

    fn busy_left(&self) -> Option<Duration> {
        let left = self.busy_until?.checked_duration_since(tokio::time::Instant::now())?;
        (!left.is_zero()).then_some(left)
    }

    /// Notes a busy answer and returns how long nothing goes to the server.
    fn throttled(&mut self, e: &Error) -> Duration {
        let pause = busy_pause(e.back_off(), self.busy_streak);
        self.busy_streak += 1;
        self.busy_until = Some(tokio::time::Instant::now() + pause);
        tracing::info!(account = %mailbox_tag(&self.account.id), "server busy, pausing {pause:?}");
        pause
    }

    fn set_status(&self, status: AccountStatus) {
        self.paused
            .publish(status, |s| self.state.set_status(&self.account.id, s));
    }

    /// Background work waits out a busy server; the account shows why it stands still.
    fn show_busy(&self, wait: Duration) {
        self.set_status(AccountStatus {
            state: AccountState::Error,
            error: Some(CmdError::from(Error::Busy { wait, retrying: true })),
        });
    }

    /// Runs `op`, connecting first if needed. A dropped connection (server timeout,
    /// sleep) gets one fresh retry; a busy server keeps its connection and comes back
    /// as is: the caller decides how long to wait. `user_waits`: a person asked for it just now.
    async fn attempt(&mut self, op: Op<'_>, user_waits: bool) -> Result<Output> {
        // The machine slept: TCP connections are probably dead, and the next command
        // would wait out its whole watchdog before failing. Start fresh; the network
        // pause has run on while the machine was under, so it is let go too.
        if slept_since(&mut self.last_wall, &mut self.last_mono) {
            self.conn = None;
            self.no_network_until = None;
            self.net_backoff = Duration::ZERO;
        }
        let mut result = Err(Error::Closed);
        let mut may_lift = user_waits;
        for attempt in 0..2 {
            if self.conn.is_none() {
                // No network a moment ago: fail at once, do not try to connect again
                // (one 20 s connect per action is what makes an offline mailbox crawl).
                if out_of_touch(self.no_network_until, SystemTime::now()) {
                    let error = no_network();
                    op.log_failure(&self.account.id, "backoff", attempt, false, &error);
                    return Err(error);
                }
                if let Err(error) = keyring_for_login(self.state.no_secret_now(&self.account.id), &mut may_lift) {
                    op.log_failure(&self.account.id, "keyring", attempt, false, &error);
                    return Err(error);
                }
                self.set_status(AccountStatus {
                    state: AccountState::Connecting,
                    error: None,
                });
                self.last_net_try = Some(SystemTime::now());
                match connect(&self.state, &self.account, &self.paused).await {
                    Ok(c) => {
                        self.conn = Some(c);
                        self.net_backoff = Duration::ZERO;
                        self.no_network_until = None;
                        self.last_net_try = None;
                    }
                    Err(e) => {
                        op.log_failure(&self.account.id, "connect", attempt + 1, false, &e);
                        // A failure the user must fix (a wrong password) is not "no
                        // network", nor is a silent keyring, which rests by itself
                        // (`secrets`); a network one backs off, growing, with a ceiling.
                        if e.is_transient() && !needs_user(&e) && !matches!(e, Error::Keyring(_)) {
                            self.net_backoff = net_backoff(self.net_backoff);
                            self.no_network_until = Some(SystemTime::now() + self.net_backoff);
                        }
                        return Err(e);
                    }
                }
            }
            #[allow(clippy::expect_used, reason = "the branch above sets `conn` or returns")]
            let c = self.conn.as_mut().expect("connected above");
            let retry = attempt > 0 || is_unfinished(&self.unfinished_moves, &op);
            let limit = work_limit(&op, c, WORK_TIMEOUT);
            let Some(outcome) = within(
                limit,
                perform(
                    &self.state,
                    &self.account,
                    c,
                    op,
                    &mut self.notify_new,
                    &mut self.left_out,
                    retry,
                ),
            )
            .await
            else {
                // The work never finished: the connection is unusable, and a fresh login
                // would hang the same way, so it is dropped and not retried.
                self.conn = None;
                note_move(&mut self.unfinished_moves, &op, false);
                let error = Error::Timeout("operation");
                op.log_failure(&self.account.id, "work", attempt + 1, false, &error);
                return Err(error);
            };
            note_move(&mut self.unfinished_moves, &op, outcome.is_ok());
            // An answer the parser refused leaves the connection out of step (#177): the
            // work stands, and the next one takes a fresh connection instead of reading the
            // tail of the old answer.
            let broken = c.is_broken();
            match outcome {
                Ok(out) => {
                    self.busy_streak = 0;
                    if broken {
                        self.conn = None;
                    }
                    return Ok(out);
                }
                Err(e) => {
                    let dropped = costs_connection(&op, &e) || broken;
                    if dropped {
                        self.conn = None;
                    }
                    // A server stuck on GETQUOTAROOT would be stuck again on a fresh login, and
                    // a body read whose answer timed out would make its reader wait once more.
                    let go_again =
                        dropped && attempt == 0 && !matches!(op, Op::Work(Work::Quota)) && !no_second_attempt(&op, &e);
                    op.log_failure(&self.account.id, "work", attempt + 1, go_again, &e);
                    result = Err(e);
                    if !go_again {
                        break;
                    }
                }
            }
        }
        result
    }

    /// A person asked for it just now: a busy server's short pause is waited out; with a
    /// longer one the user hears at once how long it is, instead of a silent wait.
    async fn user(&mut self, work: &Work) -> Result<Output> {
        self.serve(work, true).await
    }

    /// Runs the work of a caller. `user_waits`: a person asked for it just now.
    async fn serve(&mut self, work: &Work, user_waits: bool) -> Result<Output> {
        // The user is waiting: a network pause is not sat out in full for them. If the
        // last connect attempt was long enough ago, try again right away.
        if lifts_net_pause(user_waits, self.last_net_try, SystemTime::now()) {
            self.no_network_until = None;
        }
        if let Some(left) = self.busy_left() {
            if left > USER_WAITS_BUSY {
                return Err(Error::Busy {
                    wait: left,
                    retrying: false,
                });
            }
            tokio::time::sleep(left).await;
        }
        let mut waited = false;
        loop {
            match self.attempt(Op::Work(work), user_waits).await {
                Err(e) if e.is_busy() => {
                    let pause = self.throttled(&e);
                    if waited || pause > USER_WAITS_BUSY {
                        return Err(Error::Busy {
                            wait: pause,
                            retrying: false,
                        });
                    }
                    waited = true;
                    tokio::time::sleep(pause).await;
                }
                result => return result,
            }
        }
    }

    /// Asks Exchange which addresses the mailbox itself has, and keeps them in the settings
    /// (0.8.13, ступень 4): the check of a signature over the original headers looks for them in
    /// the `To` and `Cc`, and the login a mailbox of the firm's own network signs in with is not
    /// the address letters to it carry. Asked once, on the first pass after the mailbox is added
    /// or upgraded; a mailbox that is not Exchange has no such addresses.
    async fn ask_addresses(&mut self) {
        if self.addresses_asked || !self.account.is_ews() || !self.account.addresses.is_empty() {
            return;
        }
        let Some(conn) = self.conn.as_mut() else { return };
        let found = match tokio::time::timeout(WORK_TIMEOUT, mail::own_addresses(conn, &self.account)).await {
            Ok(Ok(found)) => found,
            // A failed ask is asked again on the next pass when it was the network; one the
            // server refuses is not asked twice in a session.
            Ok(Err(e)) if e.is_transient() => return,
            Ok(Err(e)) => {
                tracing::debug!(
                    account = %mailbox_tag(&self.account.id),
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "the addresses of the mailbox were not read"
                );
                self.addresses_asked = true;
                return;
            }
            Err(_) => return,
        };
        self.addresses_asked = true;
        if found.is_empty() {
            // The server named none of the names the app knows: the address it knows stays the
            // only one, as it was before the addresses were asked at all.
            tracing::debug!(account = %mailbox_tag(&self.account.id), "the server named no address of the mailbox");
            return;
        }
        match self
            .state
            .patch_account(&self.account.id, |account| account.addresses = found.clone())
        {
            Ok(_) => {
                self.account.addresses = found;
                // A verdict of the check over the original headers, given while the app knew the
                // mailbox by another address, says nothing about these addresses (0.8.13,
                // ступень 4).
                self.state.signatures.forget_headers();
            }
            Err(e) => tracing::warn!(
                account = %mailbox_tag(&self.account.id),
                kind = e.kind.as_str(),
                "the addresses of the mailbox were not kept"
            ),
        }
    }

    /// "Sync now": joins the pass under way, or starts one, and answers at its end.
    async fn user_sync_all(&mut self, reply: Reply) {
        if let Some(pass) = &mut self.pass {
            pass.waiting.push(reply);
            return;
        }
        if let Some(wait) = self.busy_left() {
            offer(&self.background, &self.queued, Work::SyncAll);
            unheard(reply.send(Err(Error::Busy { wait, retrying: true })));
            return;
        }
        // The pass does not go through `serve`, so the network pause is let go here.
        if lifts_net_pause(true, self.last_net_try, SystemTime::now()) {
            self.no_network_until = None;
        }
        self.start_pass(Some(reply)).await;
    }

    /// Work with no one waiting: after "server busy" it is queued again and waits the pause out.
    async fn background(&mut self, work: Work, reads: &mut mpsc::Receiver<(Work, Reply)>) {
        if matches!(work, Work::SyncAll) {
            return self.start_pass(None).await;
        }
        let result = if let Work::SyncFolder(folder) = &work
            && folder.eq_ignore_ascii_case("INBOX")
        {
            let Some(result) = self.folder_attempt(Op::Work(&work), folder, reads, false).await else {
                return;
            };
            result
        } else {
            self.attempt(Op::Work(&work), false).await
        };
        if let Err(e) = &result
            && e.is_busy()
        {
            let pause = self.throttled(e);
            self.show_busy(pause);
            offer(&self.background, &self.queued, work);
            return;
        }
        self.report(&work, &result, WorkOrigin::Background);
    }

    async fn folder_attempt(
        &mut self,
        op: Op<'_>,
        folder: &str,
        reads: &mut mpsc::Receiver<(Work, Reply)>,
        user_waits: bool,
    ) -> Option<Result<Output>> {
        if self.account.is_ews() {
            return Some(self.attempt(op, user_waits).await);
        }
        let state = self.state.clone();
        let queued = self.queued.clone();
        let retry = matches!(op, Op::Work(_)).then_some((&queued.inbox, folder));
        match sync_or_read(reads, &state.open_seq, retry, self.attempt(op, user_waits)).await {
            ControlFlow::Continue(result) => Some(result),
            ControlFlow::Break(read) => {
                // A cancelled FETCH can still have unread replies on its socket.
                self.conn = None;
                self.deferred.push_front(read);
                emit_folder_change(&state, &self.account.id, folder);
                None
            }
        }
    }

    /// Reads the folder list; the folders themselves are synced by `step`, between user actions.
    async fn start_pass(&mut self, reply: Option<Reply>) {
        let id = self.account.id.clone();
        let key = self.sync_task();
        self.state.task(
            &key,
            crate::tasks::TaskKind::Sync,
            Some(&id),
            tr!("Syncing", "Синхронизация"),
            0,
            0,
        );
        match self.attempt(Op::Work(&Work::SyncAll), reply.is_some()).await {
            Ok(out) => {
                self.ask_addresses().await;
                // This pass covers earlier requests. An INBOX change between its folders
                // may need its own retry even after the last folder succeeds.
                self.schedule.retry = None;
                let folders = match out {
                    Output::Folders(f) => f,
                    _ => Vec::new(),
                };
                self.pass = Some(Pass::new(folders, reply));
                self.online();
                // A pass with no folders ends here.
                if self.pass.as_ref().is_some_and(|p| p.folders.is_empty()) {
                    self.finish_pass(None);
                }
            }
            Err(e) if e.is_busy() => {
                let pause = self.throttled(&e);
                self.show_busy(pause);
                self.state.task_done(&key);
                offer(&self.background, &self.queued, Work::SyncAll);
                if let Some(reply) = reply {
                    unheard(reply.send(Err(Error::Busy {
                        wait: pause,
                        retrying: true,
                    })));
                }
            }
            Err(e) => {
                let result = Err(e);
                let origin = if reply.is_some() {
                    WorkOrigin::Foreground
                } else {
                    WorkOrigin::Background
                };
                self.report(&Work::SyncAll, &result, origin);
                if let Some(reply) = reply {
                    unheard(reply.send(result));
                }
            }
        }
    }

    /// Syncs the next folder of the pass. After "server busy" the same folder is
    /// tried again once the pause is over; the folders done are not done again.
    async fn step(&mut self, reads: &mut mpsc::Receiver<(Work, Reply)>) {
        let key = self.sync_task();
        let Some(pass) = &mut self.pass else { return };
        if self.paused.is_paused() {
            // A user action ran into an error only the user can fix: background work waits.
            for reply in pass.waiting.drain(..) {
                unheard(reply.send(Err(Error::Paused)));
            }
            self.pass = None;
            self.state.task_done(&key);
            return;
        }
        let Some((folder, name)) = pass.folders.front().cloned() else {
            return self.finish_pass(None);
        };
        self.state.task(
            &key,
            crate::tasks::TaskKind::Sync,
            Some(&self.account.id),
            tr!("Syncing: {name}", "Синхронизация: {name}"),
            pass.done,
            pass.total,
        );
        let user_waits = !pass.waiting.is_empty();
        let op = Op::PassFolder(&folder);
        let Some(result) = self.folder_attempt(op, &folder, reads, user_waits).await else {
            return;
        };
        let refusal = match result {
            Ok(_) => {
                if self.schedule.retry.is_some() && folder.eq_ignore_ascii_case("INBOX") {
                    self.schedule.succeeded(&Work::SyncFolder(folder));
                }
                None
            }
            Err(e) if e.is_busy() => {
                let pause = self.throttled(&e);
                self.show_busy(pause);
                return;
            }
            Err(e) if self.conn.is_some() && !pass_stops_on(&e) && !needs_user(&e) => {
                self.busy_streak = 0;
                tracing::warn!(
                    account = %mailbox_tag(&self.account.id),
                    folder,
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "folder sync failed"
                );
                Some(e)
            }
            Err(e) => return self.finish_pass(Some(e)),
        };
        self.online();
        if self.pass.as_mut().is_some_and(|p| p.advance(refusal)) {
            self.finish_pass(None);
        }
    }

    fn finish_pass(&mut self, failure: Option<Error>) {
        let Some(pass) = self.pass.take() else { return };
        if let Some(e) = failure.or(pass.inbox_error) {
            let result = Err(e);
            let origin = WorkOrigin::Pass {
                has_waiter: !pass.waiting.is_empty(),
            };
            self.report(&Work::SyncAll, &result, origin);
            return answer_all(pass.waiting, result);
        }
        let id = &self.account.id;
        self.state.task_done(&self.sync_task());
        self.schedule.succeeded(&Work::SyncAll);
        self.state.mark_synced(id);
        // Fresh headers: download their text for offline reading.
        self.notify_new = true;
        offer(&self.background, &self.queued, Work::Prefetch);
        // The previews of what the cache holds without one (#177).
        offer(&self.background, &self.queued, Work::Snippets);
        // The quota after the folders, as work of its own: a server stuck on it cannot
        // hold up or fail the sync.
        offer(&self.background, &self.queued, Work::Quota);
        answer_all(pass.waiting, Ok(Output::None));
    }

    fn online(&self) {
        if self
            .state
            .status(&self.account.id)
            .is_none_or(|s| s.state != AccountState::Online)
        {
            self.set_status(AccountStatus {
                state: AccountState::Online,
                error: None,
            });
        }
    }

    /// The outcome of work in the account's status and the tasks window.
    fn report(&mut self, work: &Work, result: &Result<Output>, origin: WorkOrigin) {
        match result {
            Err(error) => self.schedule.failed(work, error, tokio::time::Instant::now()),
            Ok(_) if matches!(work, Work::SyncFolder(_)) => self.schedule.succeeded(work),
            Ok(_) => {}
        }
        let state = &self.state;
        let account = &self.account;
        match result {
            Ok(out) => {
                // The next offline batch; mail that came between full syncs (IDLE, the
                // copy in Sent) is downloaded at once, not at the next pass.
                if let (Work::Prefetch | Work::SyncFolder(_), Output::Count(n)) = (work, out)
                    && *n > 0
                {
                    offer(&self.background, &self.queued, Work::Prefetch);
                }
                // The next round of previews, as long as the last one found letters to read (#177).
                if let (Work::Snippets, Output::Count(n)) = (work, out)
                    && *n > 0
                {
                    offer(&self.background, &self.queued, Work::Snippets);
                }
                self.online();
            }
            // The quota is a number in the settings: not reading it is no account error, and
            // the next work logs in again if its connection was dropped.
            Err(e) if matches!(work, Work::Quota) => {
                tracing::warn!(
                    account = %mailbox_tag(&account.id),
                    work = work.log_name(),
                    context = origin.context(),
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "quota not read"
                );
            }
            Err(e) => {
                log_work_error(&account.id, work, origin, e);
                match work {
                    Work::SyncAll => state.task_failed(&self.sync_task(), CmdError::from(e.clone())),
                    Work::Prefetch => state.task_failed(&format!("prefetch:{}", account.id), CmdError::from(e.clone())),
                    _ => {}
                }
                let fatal = needs_user(e);
                // Errors of a single message action go to the caller, not to the account status;
                // a message the offline download could not take shows in its task.
                let individual = matches!(origin, WorkOrigin::Foreground | WorkOrigin::BackgroundCall);
                if fatal || (!individual && !matches!(work, Work::Prefetch)) || self.conn.is_none() {
                    self.set_status(AccountStatus {
                        state: if fatal {
                            AccountState::Paused
                        } else {
                            AccountState::Error
                        },
                        error: Some(CmdError::from(e.clone())),
                    });
                } else if matches!(work, Work::Prefetch) && mail::letter_refused(e) {
                    self.online();
                }
            }
        }
    }
}

async fn connect(state: &AppState, account: &Account, paused: &MailboxPause) -> Result<Conn> {
    let conn = connect_again_if_cut(&account.id, paused, || state.connect(account)).await?;
    if let Conn::Imap(c) = &conn {
        crate::server::keep_login(state, &account.id, c);
    }
    Ok(conn)
}

/// Yandex greets a new connection and says BYE at once; the next one lands on another
/// backend and works. Only a close by the server earns the second try.
async fn connect_again_if_cut<F, Fut>(account_id: &str, paused: &MailboxPause, mut dial: F) -> Result<Conn>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Conn>>,
{
    let mut retried = false;
    loop {
        if paused.is_paused() {
            return Err(Error::Paused);
        }
        match dial().await {
            Err(e) if !retried && depesha_core::idle_pace::DropCause::of(&e).by_peer() => {
                tracing::debug!(
                    account = %mailbox_tag(account_id),
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "connect cut short by the server, trying once more"
                );
                retried = true;
            }
            other => return other,
        }
    }
}

/// The quota once per full sync, after its folders: often enough for a warning, not on
/// every change IDLE reports. A refusal is only logged; a timeout drops the connection.
async fn refresh_quota(state: &AppState, account_id: &str, conn: &mut Conn) -> Result<()> {
    let read = match conn {
        Conn::Imap(c) => crate::server::refresh_quota(state, account_id, c).await,
        // EWS reports no limit, only the occupied space; it is counted over the folders.
        Conn::Ews(s) => crate::server::refresh_ews_quota(state, account_id, s).await,
    };
    match read {
        Err(e) if e.is_transient() => Err(e),
        Err(e) => {
            tracing::warn!(
                account = %mailbox_tag(account_id),
                kind = e.kind().as_str(),
                tag = e.tag(),
                "quota not read"
            );
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// Whether an error of one folder ends the pass over the folders (the connection is to be
/// made anew): a dead link, a busy server. A folder that answers `NO [UNAVAILABLE]` every
/// time is that folder's own trouble: it is logged and the pass goes on.
fn pass_stops_on(e: &Error) -> bool {
    e.is_transient() && !e.is_unavailable_no()
}

/// Whether the next work takes a fresh connection after `e`: a busy server keeps the one it has.
fn drops_connection(e: &Error) -> bool {
    e.is_transient() && !e.is_busy()
}

fn costs_connection(op: &Op<'_>, e: &Error) -> bool {
    let refused = match op {
        Op::Work(Work::Prefetch) => mail::letter_refused(e),
        Op::PassFolder(_) => e.is_unavailable_no(),
        _ => false,
    };
    drops_connection(e) && !refused
}

/// Whether a failed `\Seen` store before a move ends the move: only a dead link does, and
/// the move is run again on a fresh one. An answer of `NO` leaves the move to go without the flag.
fn move_stops_on_seen(e: &Error) -> bool {
    e.link_lost()
}

/// Whether `e` ends the work here instead of the worker's one fresh retry: a body read whose
/// answer timed out would sit out the same window again on a new connection, with the letters
/// opened meanwhile behind it (#71). A meeting answer the server may have sent is not sent
/// again either. Every other trouble, and every other kind of work, keeps the retry.
fn no_second_attempt(op: &Op<'_>, e: &Error) -> bool {
    match op {
        Op::Work(Work::LoadBody { .. }) => e.is_answer_timeout(),
        Op::Work(Work::AnswerMeeting { .. }) => matches!(e, Error::Unconfirmed(_)),
        _ => false,
    }
}

/// The longest one try of `op` may run, or none when the work has no total deadline: a body read
/// somebody waits for is bounded by its answer windows and by the next letter opened (#71), and
/// a big letter still streaming must not lose the megabytes it has already downloaded. Every
/// other work, Exchange's own body read included, keeps `WORK_TIMEOUT`.
fn work_limit(op: &Op<'_>, conn: &Conn, limit: Duration) -> Option<Duration> {
    match (op, conn) {
        (Op::Work(Work::LoadBody { .. }), Conn::Imap(_)) => None,
        _ => Some(limit),
    }
}

/// One try of a piece of work, inside `limit` when it has one: what the work answered, or
/// `None` when the limit cut it short — `attempt` then drops the connection and gives up.
async fn within(
    limit: Option<Duration>,
    work: impl std::future::Future<Output = Result<Output>>,
) -> Option<Result<Output>> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, work).await.ok(),
        None => Some(work.await),
    }
}

/// The cached letter an answer is for, with its folder's UIDVALIDITY. Looked up when the work
/// runs: the worker does one thing after another, so a move of the letter queued during the undo
/// delay is over by now and the cache holds its new place.
fn cached_invitation(
    store: &depesha_core::store::Store,
    account_id: &str,
    message_id: &str,
) -> Result<(MessageRow, u32)> {
    let (row_id, _) = crate::meeting_answers::find_invitation(store, account_id, message_id)?.ok_or(Error::NotFound)?;
    store.get_at(row_id)?.ok_or(Error::NotFound)
}

#[allow(
    clippy::too_many_lines,
    reason = "one match with an arm for each kind of work: the arms are independent and read best side by side"
)]
async fn perform(
    state: &AppState,
    account: &Account,
    conn: &mut Conn,
    op: Op<'_>,
    notify_new: &mut bool,
    left_out: &mut LeftOut,
    retry: bool,
) -> Result<Output> {
    let store = &state.store;
    let id = account.id.as_str();
    let work = match op {
        Op::Work(work) => work,
        Op::PassFolder(folder) => {
            let opts = SyncOptions {
                scheduled: true,
                ..Default::default()
            };
            sync_one(state, account, conn, folder, opts, *notify_new).await?;
            return Ok(Output::None);
        }
    };
    match work {
        Work::SyncAll => {
            let folders = mail::sync_folder_list(conn, store, id).await?;
            state.emit("folders-changed", json!({ "account_id": id }));
            let mut order: Vec<_> = folders.iter().filter(|f| f.selectable && !f.hidden).collect();
            order.sort_by_key(|f| match f.role {
                Some(FolderRole::Inbox) => 0,
                Some(_) => 1,
                None => 2,
            });
            Ok(Output::Folders(
                order
                    .into_iter()
                    .map(|f| (f.name.clone(), f.display_name.clone()))
                    .collect(),
            ))
        }
        Work::Prefetch => prefetch(state, conn, id, left_out).await,
        Work::Snippets => read_snippets(state, conn, id).await,
        Work::Quota => {
            refresh_quota(state, id, conn).await?;
            Ok(Output::None)
        }
        Work::SyncFolder(folder) => Ok(Output::Count(
            sync_one(state, account, conn, folder, SyncOptions::default(), *notify_new).await?,
        )),
        Work::LoadBody {
            id: msg_id,
            gate,
            timing,
        } => {
            let gate = gate.as_ref().map(|(window, seq)| (window.as_str(), *seq));
            load_body_gated(
                conn,
                store,
                *msg_id,
                gate,
                &state.open_seq,
                OPENED_WINDOW,
                timing.as_ref(),
            )
            .await
        }
        Work::SetFlag {
            folder,
            validity,
            uids,
            change,
        } => {
            mail::set_flag(conn, store, id, folder, *validity, uids, *change).await?;
            Ok(Output::None)
        }
        Work::AnswerMeeting { message_id, answer } => {
            let (row, validity) = cached_invitation(store, id, message_id)?;
            let answered = mail::answer_meeting(conn, store, id, &row.folder, validity, row.uid, *answer).await;
            if matches!(answered, Err(Error::NotFound)) {
                tell_taken(state, id, conn, &row.folder);
            }
            answered?;
            // On record before the rest, which a quit may cut short and which may fail: an answer
            // taken for unsent would be sent again.
            if let Err(e) = store.meeting_answer_sent(id, message_id, *answer, chrono::Utc::now().timestamp()) {
                tracing::warn!("meeting answers: {e}");
            }
            best_effort(
                "put the answered invitation back",
                mail::put_back_invitation(conn, store, id, &row.folder, row.uid).await,
            );
            Ok(Output::None)
        }
        Work::SetLabels {
            folder,
            validity,
            uids,
            add,
            remove,
        } => {
            mail::set_labels(
                conn,
                store,
                id,
                folder,
                *validity,
                uids,
                mail::LabelChange { add, remove },
            )
            .await?;
            // The keywords changed on the server: the folder's own sync brings them back.
            Ok(Output::None)
        }
        Work::FolderCount(folder) => {
            let (total, bound) = mail::folder_count(conn, store, id, folder).await?;
            Ok(Output::Counted(total, bound))
        }
        Work::EmptyFolder(req) => crate::empty::perform(state, account, conn, req).await,
        Work::FolderProps(folder) => {
            let props = mail::folder_props(conn, store, id, folder).await?;
            Ok(Output::Props(props))
        }
        Work::CheckLabels {
            folder,
            keyword,
            message_id,
            subject,
        } => {
            let check = mail::check_labels(conn, folder, keyword, message_id, subject).await?;
            Ok(Output::LabelCheck(check))
        }
        Work::StripLabel { folder, keyword } => {
            // No event per folder: `label_strip::run` sends one when the whole walk is done.
            let n = mail::strip_label(conn, store, id, folder, keyword).await?;
            Ok(Output::Count(n))
        }
        Work::RenameCategory { from, to } => {
            let key = format!("labels:{id}");
            state.task(
                &key,
                crate::tasks::TaskKind::Labels,
                Some(id),
                tr!(
                    "Renaming the category on all letters",
                    "Переименование категории во всех письмах"
                ),
                0,
                0,
            );
            match mail::rename_category(conn, store, id, from, to).await {
                Ok(n) => {
                    state.task_done(&key);
                    state.emit("mail-changed", json!({ "account_id": id }));
                    Ok(Output::Count(n))
                }
                Err(e) => {
                    state.task_failed(&key, CmdError::from(e.clone()));
                    Err(e)
                }
            }
        }
        Work::Move {
            from,
            validity,
            uids,
            to,
            seen,
        } => {
            // A move cut short without MOVE would copy the letters a second time on the
            // retry: finish it by looking at what already reached the target. With MOVE
            // the move is atomic, and a repeated one finds the originals gone.
            let resume = retry && matches!(conn, Conn::Imap(c) if !c.caps.move_);
            // Dealt with, so read: one store for the whole series, then one move. A flag
            // queued between the moves would split the series into one request per letter.
            // A folder that cannot store flags still moves.
            if !seen.is_empty()
                && let Err(e) = mail::set_flag(conn, store, id, from, *validity, seen, FlagChange::Seen(true)).await
            {
                // A dead link is the move's failure too: it is run again on a fresh one.
                if move_stops_on_seen(&e) {
                    return Err(e);
                }
                tracing::debug!(
                    account = %mailbox_tag(id),
                    folder = %from,
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "seen before move"
                );
            }
            let pairs = if resume {
                mail::resume_move(conn, store, id, from, *validity, uids, to).await?
            } else {
                mail::move_messages(conn, store, id, from, *validity, uids, to).await?
            };
            // The labels the folder keeps here rather than on the server follow the letters now,
            // before a sync sees them gone from `from` and forgets them with the UIDs.
            store.move_local_labels(id, from, to, &pairs)?;
            tell_taken(state, id, conn, from);
            sync_after(state, account, conn, work.log_name(), &[from, to]).await;
            Ok(Output::None)
        }
        Work::Delete { folder, validity, uids } => {
            mail::delete_permanently(conn, store, id, folder, *validity, uids).await?;
            tell_taken(state, id, conn, folder);
            sync_after(state, account, conn, work.log_name(), &[folder]).await;
            Ok(Output::None)
        }
        Work::Append {
            folder,
            raw,
            flags,
            message_id,
        } => {
            mail::append_unless_exists(conn, store, id, folder, raw, flags, message_id.as_deref()).await?;
            sync_after(state, account, conn, work.log_name(), &[folder]).await;
            Ok(Output::None)
        }
        // The copy of a sent letter in «Sent», on its own: the send round does not wait for
        // it, and a failure is a task, not a stalled send.
        Work::CopyToSent {
            folder,
            raw,
            flags,
            message_id,
        } => {
            let key = format!("sent-copy:{id}");
            state.task(
                &key,
                crate::tasks::TaskKind::Send,
                Some(id),
                tr!("Saving the copy in «Sent»", "Сохранение копии в «Отправленные»"),
                0,
                0,
            );
            match mail::append_unless_exists(conn, store, id, folder, raw, flags, message_id.as_deref()).await {
                Ok(()) => {
                    sync_after(state, account, conn, work.log_name(), &[folder]).await;
                    state.task_done(&key);
                    Ok(Output::None)
                }
                Err(e) if e.append_refused() => {
                    // A refusal that waiting will not mend is counted by the outbox, which shows
                    // one task when the copy is put on hold; a red task per try is only noise.
                    state.task_done(&key);
                    Err(Error::CopyRefused(crate::localize::error_now(&e)))
                }
                Err(e) => {
                    state.task_failed(&key, CmdError::from(e.clone()));
                    Err(e)
                }
            }
        }
        Work::Search { folder, text } => Ok(Output::Ids(mail::search_server(conn, store, id, folder, text).await?)),
        Work::UserPhoto(email) => Ok(match mail::user_photo(conn, email).await? {
            Some(bytes) => Output::Body(bytes),
            None => Output::None,
        }),
        Work::CreateFolder { parent, name } => {
            mail::create_folder(conn, store, id, parent.as_deref(), name).await?;
            mail::sync_folder_list(conn, store, id).await?;
            state.emit("folders-changed", json!({ "account_id": id }));
            Ok(Output::None)
        }
        Work::MoveByMessageId(moves) => {
            let Move { from, to, .. } = moves;
            let (n, pairs) = mail::move_by_message_id(conn, store, id, moves, retry).await?;
            store.move_local_labels(id, from, to, &pairs)?;
            tell_taken(state, id, conn, from);
            sync_after(state, account, conn, work.log_name(), &[from, to]).await;
            Ok(Output::Count(n))
        }
        Work::LoadOlder { folder } => {
            let n = mail::load_older(conn, store, id, folder, 200).await?;
            if n > 0 {
                state.emit("mail-changed", json!({ "account_id": id, "folder": folder }));
            }
            Ok(Output::Count(n))
        }
    }
}

/// Reads a body for one open (`gate`), and lets the read go as soon as that open is no
/// longer the newest of its window (#71): a stalled answer for a letter nobody waits for
/// must not hold the mailbox, nor the letters opened after it.
async fn load_body_gated(
    conn: &mut Conn,
    store: &Store,
    msg_id: i64,
    gate: Option<(&str, u64)>,
    opens: &OpenSeqs,
    answer_window: (Duration, Duration),
    timing: Option<&OpenTiming>,
) -> Result<Output> {
    // Installed before the first command and held for whatever ends the read: a body, an error,
    // or an open that moved on. Dropping it gives the connection its own pair back.
    let _window = conn.interactive_with(answer_window.0, answer_window.1);
    {
        let read = mail::load_body(conn, store, msg_id);
        let load = async {
            match timing {
                Some(timing) => timing.scope(read).await,
                None => read.await,
            }
        };
        let Some((window, seq)) = gate else {
            return Ok(Output::Body(load.await?));
        };
        // Subscribe before checking the gate to catch an open in between.
        let mut opened = opens.subscribe();
        if !crate::state::open_is_current(opens, window, seq) {
            return Ok(Output::None);
        }
        tokio::pin!(load);
        tokio::select! {
            body = &mut load => return Ok(Output::Body(body?)),
            () = stale_open(&mut opened, opens, window, seq) => {}
        }
    }
    // The read was dropped in the middle of an answer: the rest of it is still in the
    // connection's buffer, so the connection goes with the letter it was for.
    conn.note_broken();
    Ok(Output::None)
}

/// Waits until the open `(window, seq)` is no longer the newest of its window. An open of
/// another window changes the signal and brings the loop back here, where the gate decides;
/// the wakeup alone decides nothing.
async fn stale_open(opened: &mut watch::Receiver<u64>, opens: &OpenSeqs, window: &str, seq: u64) {
    while crate::state::open_is_current(opens, window, seq) {
        if opened.changed().await.is_err() {
            // The recorder is gone, so no open can make this one stale: wait for nothing
            // rather than drop a read nobody has moved past.
            std::future::pending::<()>().await;
        }
    }
}

/// One batch of reading the list previews (#177): the newest letters of every folder that
/// have no text yet, a small batch at a time, so the sync and sending run between rounds.
/// `Count` is how many were read; 0 when every letter the list shows has one.
async fn read_snippets(state: &AppState, conn: &mut Conn, account_id: &str) -> Result<Output> {
    // The backfill reads the server in the background, as the offline download does: a
    // mailbox whose offline reading is switched off or paused is not asked for previews
    // either. New letters get theirs in the sync itself.
    if state.settings().offline_since().is_none() || state.prefetch_paused(account_id) {
        return Ok(Output::Count(0));
    }
    let store = &state.store;
    let mut left = SNIPPET_BATCH as usize;
    let mut read = 0usize;
    for info in store.folders(Some(account_id))? {
        // Trash and spam are shown only in their own folders, and their rows are not read first.
        if !info.folder.selectable || matches!(info.folder.role, Some(FolderRole::Trash) | Some(FolderRole::Junk)) {
            continue;
        }
        let missing = store.snippets_missing(account_id, &info.folder.name, left as u32)?;
        if missing.is_empty() {
            continue;
        }
        let uids: Vec<u32> = missing.iter().map(|(_, uid)| *uid).collect();
        // A preview is a nicety: a failed read costs the preview, not the round. The kind
        // alone reaches the log — a letter's own text may stand in the answer.
        let texts = match mail::read_snippets(conn, store, account_id, &info.folder.name, &uids).await {
            Ok(texts) => texts,
            Err(e) => {
                if e.is_transient() {
                    conn.note_broken();
                }
                tracing::warn!(folder = %info.folder.name, kind = e.kind().as_str(), "previews not read");
                break;
            }
        };
        let id_of: std::collections::HashMap<u32, i64> = missing.into_iter().map(|(id, uid)| (uid, id)).collect();
        let items: Vec<(i64, String)> = texts
            .into_iter()
            .filter_map(|(uid, text)| id_of.get(&uid).map(|id| (*id, text)))
            .collect();
        read += items.len();
        store.save_snippets(&items)?;
        left = left.saturating_sub(uids.len());
        if left == 0 {
            break;
        }
    }
    Ok(Output::Count(read))
}

/// How long the offline download does without a letter that did not come: a letter the server
/// cannot give would lead every batch. Doubles each time the letter does not come.
const LEFT_OUT_FOR: Duration = Duration::from_secs(60 * 60);
const LEFT_OUT_MAX: Duration = Duration::from_secs(24 * 60 * 60);

/// The letters the offline download does without for now; they load when opened.
#[derive(Default)]
struct LeftOut(HashMap<i64, LeftOutLetter>);

struct LeftOutLetter {
    until: Instant,
    tries: u32,
    // Times the server did not answer: any letter of the batch may be why.
    unanswered: u32,
}

impl LeftOut {
    fn add(&mut self, ids: &[i64], now: Instant) {
        for id in ids {
            let letter = self.0.entry(*id).or_insert(LeftOutLetter {
                until: now,
                tries: 0,
                unanswered: 0,
            });
            letter.until = now + LEFT_OUT_FOR.saturating_mul(1 << letter.tries.min(5)).min(LEFT_OUT_MAX);
            letter.tries += 1;
            letter.unanswered += 1;
        }
    }

    /// The letters were not asked for after all.
    fn undo(&mut self, ids: &[i64], now: Instant) {
        for id in ids {
            if let Some(letter) = self.0.get_mut(id) {
                letter.until = now;
                letter.tries -= 1;
                letter.unanswered = letter.unanswered.saturating_sub(1);
            }
        }
    }

    fn answered(&mut self, ids: &[i64]) {
        for id in ids {
            if let Some(letter) = self.0.get_mut(id) {
                letter.unanswered = 0;
            }
        }
    }

    fn remove(&mut self, ids: &[i64]) {
        for id in ids {
            self.0.remove(id);
        }
    }

    /// A letter of a batch the server did not answer goes alone: the others came to no harm.
    fn narrow(&self, batch: &mut OfflineBatch) {
        let unanswered = |id| self.0.get(id).is_some_and(|letter| letter.unanswered > 0);
        let together = batch.messages.iter().take_while(|(id, ..)| !unanswered(id)).count();
        if together.max(1) < batch.messages.len() {
            batch.messages.truncate(together.max(1));
            batch.has_more = true;
        }
    }

    fn at(&self, now: Instant) -> HashSet<i64> {
        let waiting = self.0.iter().filter(|(_, letter)| now < letter.until);
        waiting.map(|(id, _)| *id).collect()
    }
}

/// Whether the letters of a batch may be what ended it, as against the link, a busy server or the
/// login.
fn letters_fault(e: &Error) -> bool {
    let of_the_account = e.is_transient() || needs_user(e);
    e.is_answer_timeout() || e.is_unreadable_answer() || !of_the_account
}

/// One batch of the offline download. `Count` is what the next batch may still
/// find: 0 when everything is downloaded, paused or switched off.
async fn prefetch(state: &AppState, conn: &mut Conn, account_id: &str, left_out: &mut LeftOut) -> Result<Output> {
    let key = format!("prefetch:{account_id}");
    let settings = state.settings();
    let since = match settings.offline_since() {
        Some(since) if !state.prefetch_paused(account_id) => since,
        _ => {
            state.task_done(&key);
            return Ok(Output::Count(0));
        }
    };
    let files = settings.offline_attachments;
    let store = &state.store;
    let mut batch = store.offline_batch(account_id, since, files, &left_out.at(Instant::now()))?;
    left_out.narrow(&mut batch);
    if batch.messages.is_empty() {
        state.task_done(&key);
        return Ok(Output::Count(0));
    }
    let label = || tr!("Downloading mail for offline reading", "Скачивание писем для офлайна");
    let (done, total) = store.offline_progress(account_id, since, files)?;
    state.task(
        &key,
        crate::tasks::TaskKind::Prefetch,
        Some(account_id),
        label(),
        done,
        total,
    );

    let mut by_folder: Vec<(String, Vec<(i64, u32)>)> = Vec::new();
    for (id, folder, uid, _) in &batch.messages {
        match by_folder.iter_mut().find(|(f, _)| f == folder) {
            Some((_, list)) => list.push((*id, *uid)),
            None => by_folder.push((folder.clone(), vec![(*id, *uid)])),
        }
    }
    let saved = download(conn, store, &by_folder, left_out).await;
    // The cache got text to search in, even from a batch that failed in the end.
    state.emit("offline-progress", json!({ "account_id": account_id }));
    let saved = saved?;
    if !batch.has_more {
        state.task_done(&key);
    } else {
        // Counted once a batch: what it saved is added, not counted again.
        let done = (done + saved as u64).min(total);
        state.task(
            &key,
            crate::tasks::TaskKind::Prefetch,
            Some(account_id),
            label(),
            done,
            total,
        );
    }
    Ok(Output::Count(usize::from(batch.has_more)))
}

async fn download(
    conn: &mut Conn,
    store: &Store,
    by_folder: &[(String, Vec<(i64, u32)>)],
    left_out: &mut LeftOut,
) -> Result<usize> {
    let mut saved = 0;
    let mut refusal = None;
    for (folder, messages) in by_folder {
        let ids: Vec<i64> = messages.iter().map(|(id, _)| *id).collect();
        // Before the fetch: one that stalls is dropped in the middle.
        left_out.add(&ids, Instant::now());
        match mail::prefetch_bodies(conn, store, folder, messages).await {
            Ok(got) => {
                left_out.remove(&got.saved);
                left_out.answered(&ids);
                left_out.undo(&got.unasked, Instant::now());
                saved += got.saved.len();
                refusal = got.refusal.or(refusal);
            }
            Err(e) if mail::letter_refused(&e) => {
                left_out.answered(&ids);
                refusal = Some(e);
            }
            Err(e) => {
                if !letters_fault(&e) {
                    left_out.undo(&ids, Instant::now());
                }
                return Err(e);
            }
        }
    }
    refusal.map_or(Ok(saved), Err)
}

/// Syncs the folders an action has changed on the server. The action is done: a sync that fails
/// is not its failure (the caller would report it, or do it twice), so the folder is only queued
/// to be synced again.
pub(crate) async fn sync_after(
    state: &AppState,
    account: &Account,
    conn: &mut Conn,
    action: &'static str,
    folders: &[&String],
) {
    for &folder in folders {
        if !conn.is_broken() {
            match sync_one(state, account, conn, folder, SyncOptions::default(), false).await {
                Ok(_) => continue,
                Err(e) => note_failed_sync(&account.id, conn, action, folder, &e),
            }
        }
        if let Ok(worker) = state.worker(&account.id) {
            worker.kick(Work::SyncFolder(folder.clone()));
        }
    }
}

fn note_failed_sync(account_id: &str, conn: &mut Conn, action: &'static str, folder: &str, e: &Error) {
    tracing::warn!(
        account = %mailbox_tag(account_id),
        folder,
        action,
        kind = e.kind().as_str(),
        tag = e.tag(),
        "a sync after an action failed"
    );
    if drops_connection(e) {
        conn.note_broken();
    }
}

/// Returns how many messages came new.
pub(crate) async fn sync_one(
    state: &AppState,
    account: &Account,
    conn: &mut Conn,
    folder: &str,
    opts: SyncOptions,
    notify: bool,
) -> Result<usize> {
    let id = account.id.as_str();
    let (_, before) = state.store.folder_state(id, folder)?;
    let missed = state.store.missed_letters(id, folder)?;
    let report = mail::sync_folder(conn, &state.store, id, folder, opts).await?;
    state.tray.checked();
    if report.changed() {
        emit_folder_change(state, id, folder);
    }
    if notify && report.added > 0 && folder.eq_ignore_ascii_case("INBOX") && before > 0 {
        let fresh = fresh_letters(
            &state.store,
            id,
            folder,
            before,
            &missed,
            chrono::Utc::now().timestamp(),
        )?;
        // Extensions with mail rules see new mail before the notification.
        state.emit(
            "mail-arrived",
            json!({ "ids": fresh.iter().map(|m| m.id).collect::<Vec<_>>() }),
        );
        notify_new_mail(state, &fresh);
    }
    Ok(report.added)
}

/// How old a letter that came late may be to be told of as new.
const LATE_LETTER_SECS: i64 = 24 * 60 * 60;

/// The newest unread letters a pass has brought: those above `before`, the last UID of the pass
/// before it, and those of `missed`, which did not come then. A missed letter may be old mail
/// that was being loaded, so only a recent one is news.
fn fresh_letters(
    store: &Store,
    account_id: &str,
    folder: &str,
    before: u32,
    missed: &[u32],
    now: i64,
) -> Result<Vec<MessageRow>> {
    let mut fresh = store.list(&ListQuery {
        account_id: Some(account_id.to_owned()),
        folder: Some(folder.to_owned()),
        unread_only: true,
        limit: 20,
        ..Default::default()
    })?;
    fresh.retain(|m| m.uid > before || (missed.contains(&m.uid) && m.date > now - LATE_LETTER_SECS));
    Ok(fresh)
}

fn emit_folder_change(state: &AppState, account_id: &str, folder: &str) {
    state.emit("mail-changed", json!({ "account_id": account_id, "folder": folder }));
    // A letter in Sent can resolve a follow-up and change a plugin's counter.
    state.emit("counters-changed", json!({}));
}

// On Exchange the letters an action takes out of a folder leave the cache with it, so the sync
// after it may find nothing changed.
fn tell_taken(state: &AppState, account_id: &str, conn: &Conn, folder: &str) {
    if matches!(conn, Conn::Ews(_)) {
        emit_folder_change(state, account_id, folder);
    }
}

/// New letters from people (and, with «notify about all», newsletters) are told; letters
/// of all mailboxes arriving together make one notification.
fn notify_new_mail(state: &AppState, fresh: &[MessageRow]) {
    let letters = fresh.iter().map(crate::desktop_notify::Letter::new).collect();
    state.notifier.arrived(&state.app, letters);
}

/// Second connection that waits for changes in INBOX and asks the operations loop to sync.
async fn idle_loop(
    state: Arc<AppState>,
    account: Account,
    tx: mpsc::Sender<Work>,
    paused: Arc<MailboxPause>,
    queued: Queued,
    net_up: Arc<Notify>,
) {
    let mut backoff = Duration::from_secs(5);
    let mut pace = IdlePace::new();
    loop {
        if paused.is_paused() {
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        }
        if pace.polling() && !account.is_ews() {
            mail::poll_inbox(&mut pace, POLL_WITHOUT_IDLE, || {
                if paused.is_paused() {
                    return false;
                }
                request_inbox(&state.store, &account.id, &tx, &queued);
                true
            })
            .await;
            continue;
        }
        let mut conn = match connect(&state, &account, &paused).await {
            Ok(c) => {
                // This connection is on the network: the operations connection need not
                // sit out the rest of its pause after a failed connect.
                net_up.notify_one();
                c
            }
            Err(Error::Paused) => continue,
            Err(e) => {
                tracing::debug!(
                    account = %mailbox_tag(&account.id),
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "idle connect failed"
                );
                // A wrong password retried every few minutes locks an AD account: wait for the user.
                if needs_user(&e) {
                    paused.publish(
                        AccountStatus {
                            state: AccountState::Paused,
                            error: Some(CmdError::from(e)),
                        },
                        |s| state.set_status(&account.id, s),
                    );
                    continue;
                }
                if !account.is_ews() {
                    pace.probe_connect_failed();
                }
                // A busy Exchange named its pause: the subscription waits it out too.
                let wait = if e.is_busy() {
                    backoff.max(busy_pause(e.back_off(), 0))
                } else {
                    backoff
                };
                tokio::time::sleep(wait).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
                continue;
            }
        };
        backoff = Duration::from_secs(5);
        let connected = Instant::now();
        loop {
            tokio::select! {
                r = mail::wait_for_changes(conn, &state.store, &account.id, POLL_WITHOUT_IDLE, &mut pace, connected) => match r {
                    Ok((c, outcome)) => {
                        conn = c;
                        if matches!(outcome, IdleOutcome::Changed) {
                            request_inbox(&state.store, &account.id, &tx, &queued);
                        }
                    }
                    Err(d) => {
                        // A link that breaks at once (a proxy cutting long answers) must not spin;
                        // a busy Exchange gets the pause it asked for. The pace learns from a
                        // server or proxy that cuts an idle link every N seconds, and keeps the
                        // log to a line per power of two of a series.
                        let wait = match &d.dropped {
                            Some(p) => {
                                log_idle_drop(&account.id, &d, p);
                                p.pause
                            }
                            None => {
                                tracing::debug!(
                                    account = %mailbox_tag(&account.id),
                                    kind = d.error.kind().as_str(),
                                    tag = d.error.tag(),
                                    "idle dropped"
                                );
                                busy_pause(d.error.back_off(), 0)
                            }
                        };
                        if !pace.polling() || account.is_ews() {
                            tokio::time::sleep(wait).await;
                        }
                        break;
                    }
                },
                _ = resumed_from_sleep() => {
                    tracing::info!(account = %mailbox_tag(&account.id), "resumed from sleep, reconnecting");
                    queue(&tx, &queued, Work::SyncAll).await;
                    break;
                }
            }
        }
    }
}

/// The line for a dropped subscription: the cause the server gave and both times (since the
/// last write and since the connect) say who cuts, so the first of a series and every
/// power of two after it are `warn`, the rest `debug`.
fn log_idle_drop(account: &str, d: &depesha_core::mail::IdleDrop, p: &Dropped) {
    let renew = match d.renew {
        Some(r) => format!("renewing IDLE every {}s", r.as_secs()),
        None => String::new(),
    };
    let note = match (p.by_age, p.shortened) {
        _ if p.restored => {
            "the shortened renewal died at its own renewal: back to the longest renewal, no more shortening"
        }
        _ if p.at_renewal => "the server closed the link at our renewal, not a cut of an idle link",
        (true, _) => "the connection is cut by its age, not by idleness: renewal kept",
        (_, Some(_)) => "cut after the same idle time twice: renewal shortened",
        _ => "",
    };
    // The server's own words of the break stay out of the line, as everywhere else in the log:
    // the cause's tag, the kind and the variant tell what cut the link.
    if p.log {
        tracing::warn!(
            account = %mailbox_tag(account),
            cause = d.cause.tag(),
            since_wait = d.since_wait.as_secs(),
            since_connect = d.since_connect.as_secs(),
            drops = p.drops,
            renew,
            pause = p.pause.as_secs(),
            kind = d.error.kind().as_str(),
            tag = d.error.tag(),
            note,
            "idle dropped"
        );
    } else {
        tracing::debug!(
            account = %mailbox_tag(account),
            cause = d.cause.tag(),
            since_wait = d.since_wait.as_secs(),
            since_connect = d.since_connect.as_secs(),
            drops = p.drops,
            renew,
            pause = p.pause.as_secs(),
            kind = d.error.kind().as_str(),
            tag = d.error.tag(),
            note,
            "idle dropped"
        );
    }
    if p.to_poll {
        tracing::warn!(
            account = %mailbox_tag(account),
            "idle keeps dropping and no renewal holds it: the inbox is checked every {}s instead",
            POLL_WITHOUT_IDLE.as_secs()
        );
    }
}

/// Completes when the wall clock jumps ahead of the monotonic one: the machine slept
/// and TCP connections are probably dead.
async fn resumed_from_sleep() {
    loop {
        let wall = SystemTime::now();
        let mono = Instant::now();
        tokio::time::sleep(Duration::from_secs(15)).await;
        let wall_elapsed = wall.elapsed().unwrap_or_default();
        if wall_elapsed > mono.elapsed() + Duration::from_secs(20) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn operation_failure_details_distinguish_connect_from_work_without_logging_ids() {
        let account = "private-user@example.org";
        let private = "PRIVATE-CONTENT";
        let body = Work::LoadBody {
            id: 4_738_291_368,
            gate: Some((private.into(), 1_549_238_547)),
            timing: None,
        };
        let failure = Error::Bye(private.to_owned());
        let log = crate::log_sink::logged(|| {
            Op::Work(&body).log_failure(account, "work", 1, true, &failure);
            Op::Work(&body).log_failure(account, "connect", 2, false, &failure);
            Op::PassFolder(private).log_failure(account, "backoff", 0, false, &failure);
        });
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 3, "{log}");
        for (line, name, stage, attempt, retry) in [
            (lines[0], "load_body", "work", 1, true),
            (lines[1], "load_body", "connect", 2, false),
            (lines[2], "sync_pass_folder", "backoff", 0, false),
        ] {
            assert!(
                line.contains("DEBUG") && line.contains(&format!("work=\"{name}\"")),
                "{line}"
            );
            assert!(line.contains(&format!("stage=\"{stage}\"")), "{line}");
            assert!(line.contains(&format!("attempt={attempt}")), "{line}");
            assert!(line.contains(&format!("reconnect_retry={retry}")), "{line}");
        }
        for sensitive in [account, private, "4738291368", "1549238547"] {
            assert!(!log.contains(sensitive), "{log}");
        }
    }

    #[test]
    fn operation_failure_names_the_work_and_origin_without_disclosing_its_data() {
        let account = "private-user@example.org";
        let secret = "PRIVATE-CONTENT";
        let failure = Error::Bye(secret.to_owned());
        let search = Work::Search {
            folder: secret.to_owned(),
            text: secret.to_owned(),
        };
        let folder = Work::SyncFolder(secret.to_owned());
        for (work, origin, name, context) in [
            (&search, WorkOrigin::Foreground, "search", "foreground"),
            (&folder, WorkOrigin::Background, "sync_folder", "background"),
            (&Work::Prefetch, WorkOrigin::Background, "prefetch", "background"),
            (
                &Work::UserPhoto(secret.to_owned()),
                WorkOrigin::BackgroundCall,
                "user_photo",
                "background",
            ),
            (
                &Work::SyncAll,
                WorkOrigin::Pass { has_waiter: false },
                "sync_all",
                "background",
            ),
            (
                &Work::SyncAll,
                WorkOrigin::Pass { has_waiter: true },
                "sync_all",
                "foreground",
            ),
        ] {
            let log = crate::log_sink::logged(|| log_work_error(account, work, origin, &failure));
            assert!(log.contains(&format!("work=\"{name}\"")), "{log}");
            assert!(log.contains(&format!("context=\"{context}\"")), "{log}");
            assert!(log.contains("WARN") && log.contains("tag=\"bye\""), "{log}");
            assert!(!log.contains(account) && !log.contains(secret), "{log}");
        }
    }

    /// A merged batch answers each caller with the error as it was (#142): before, the copy
    /// each got was "an unexpected answer", and a refusal for lack of rights looked like any error.
    #[test]
    fn every_caller_of_a_merged_move_gets_the_kind_of_the_error() {
        let refusal = || {
            Error::Imap(async_imap::error::Error::No(
                "code: Some(NOPERM), info: Some(\"no rights\")".into(),
            ))
        };
        let (txs, mut rxs): (Vec<_>, Vec<_>) = (0..3).map(|_| oneshot::channel()).unzip();
        answer_all(txs, Err(refusal()));
        for rx in &mut rxs {
            let got = rx.try_recv().unwrap();
            let e = got.err().expect("the error reaches the caller");
            assert_eq!(e.kind(), depesha_core::ErrorKind::NoRights);
            assert!(e.no_rights());
            assert_eq!(e.to_string(), refusal().to_string());
        }
    }

    use super::*;

    fn no(text: &str) -> Error {
        Error::Imap(async_imap::error::Error::No(text.into()))
    }

    /// One folder that answers `NO [UNAVAILABLE]` each time does not stop the pass at the
    /// folders after it (#114 review); a dead link still does.
    #[test]
    fn a_folder_that_is_unavailable_does_not_stop_the_pass() {
        let unavailable = no("code: None, info: Some(\"[UNAVAILABLE] backend error\")");
        assert!(unavailable.is_transient(), "a single action is still run again");
        assert!(!pass_stops_on(&unavailable));
        assert!(!costs_connection(&Op::PassFolder("INBOX"), &unavailable));
        assert!(costs_connection(&Op::PassFolder("INBOX"), &Error::Closed));
        assert!(pass_stops_on(&Error::Closed));
        assert!(pass_stops_on(&Error::Timeout("answer")));
        assert!(pass_stops_on(&Error::Imap(async_imap::error::Error::ConnectionLost)));
    }

    fn pass_for(folders: &[&str]) -> Pass {
        Pass::new(folders.iter().map(|&name| (name.into(), name.into())).collect(), None)
    }

    #[test]
    fn a_pass_without_a_selectable_inbox_cannot_succeed() {
        let mut pass = pass_for(&["Archive", "Sent"]);
        assert!(!pass.advance(None));
        assert!(pass.advance(None));
        assert_eq!(pass.done, pass.total);
        assert!(matches!(pass.inbox_error, Some(Error::Protocol(_))));
        assert!(matches!(pass_for(&[]).inbox_error, Some(Error::Protocol(_))));
    }

    #[test]
    fn a_pass_keeps_an_inbox_refusal_while_visiting_the_remaining_folders() {
        for folder in ["Inbox", "INBOX"] {
            let mut pass = pass_for(&[folder, "Sent"]);
            assert!(!pass.advance(Some(no("[UNAVAILABLE] backend error"))));
            assert_eq!(pass.folders.front().unwrap().0, "Sent");
            assert!(pass.advance(None));
            assert_eq!(pass.done, pass.total);
            assert!(pass.inbox_error.is_some_and(|e| e.is_unavailable_no()));
        }
        let mut pass = pass_for(&["INBOX", "Archive"]);
        assert!(!pass.advance(None));
        assert!(pass.advance(Some(no("[UNAVAILABLE] backend error"))));
        assert!(pass.inbox_error.is_none());
    }

    /// A refusal to store the flag before a move does not stop the move; a dead link does.
    #[test]
    fn only_a_dead_link_stops_a_move_at_its_seen_flag() {
        assert!(!move_stops_on_seen(&no(
            "code: None, info: Some(\"[UNAVAILABLE] backend error\")"
        )));
        assert!(!move_stops_on_seen(&no(
            "code: Some(NOPERM), info: Some(\"no rights\")"
        )));
        assert!(move_stops_on_seen(&Error::Closed));
        assert!(move_stops_on_seen(&Error::Timeout("answer")));
        assert!(move_stops_on_seen(&Error::Imap(
            async_imap::error::Error::ConnectionLost
        )));
    }

    #[test]
    fn a_failed_move_asked_again_is_a_resumed_one() {
        let (work, _) = mv("INBOX", "Archive", 7);
        let mut unfinished = HashSet::new();
        assert!(
            !is_unfinished(&unfinished, &Op::Work(&work)),
            "the first try is a plain move"
        );
        note_move(&mut unfinished, &Op::Work(&work), false);
        let (again, _) = mv("INBOX", "Archive", 7);
        assert!(is_unfinished(&unfinished, &Op::Work(&again)));
        let (other, _) = mv("INBOX", "Trash", 7);
        assert!(
            !is_unfinished(&unfinished, &Op::Work(&other)),
            "another target is another move"
        );
        note_move(&mut unfinished, &Op::Work(&again), true);
        assert!(
            !is_unfinished(&unfinished, &Op::Work(&again)),
            "a move that went through is done"
        );
    }

    #[test]
    fn a_failed_move_by_message_id_asked_again_is_a_resumed_one() {
        let back = |id: &str, to: &str| {
            Work::MoveByMessageId(Move {
                from: "Snoozed".into(),
                message_ids: vec![id.into()],
                to: to.into(),
                unseen: true,
            })
        };
        let mut unfinished = HashSet::new();
        let work = back("<1@x>", "INBOX");
        assert!(!is_unfinished(&unfinished, &Op::Work(&work)), "the first try");
        note_move(&mut unfinished, &Op::Work(&work), false);
        assert!(is_unfinished(&unfinished, &Op::Work(&work)), "the next round");
        for other in [back("<2@x>", "INBOX"), back("<1@x>", "Work")] {
            assert!(!is_unfinished(&unfinished, &Op::Work(&other)), "{other:?}");
        }
        note_move(&mut unfinished, &Op::Work(&work), true);
        assert!(!is_unfinished(&unfinished, &Op::Work(&work)), "done");
    }

    #[tokio::test]
    async fn a_waiting_sync_is_not_queued_twice() {
        let (tx, mut rx) = mpsc::channel(8);
        let queued: Queued = Arc::default();
        for _ in 0..5 {
            queue(&tx, &queued, Work::SyncFolder("Archive".into())).await;
        }
        queue(&tx, &queued, Work::SyncFolder("Sent".into())).await;
        queue(&tx, &queued, Work::SyncAll).await;
        queue(&tx, &queued, Work::SyncAll).await;
        let mut got = Vec::new();
        while let Ok(w) = rx.try_recv() {
            got.push(sync_key(&w).unwrap());
        }
        assert_eq!(got, ["Archive", "Sent", ""]);

        // Started: changes during the sync bring the next one.
        release(&queued, "Archive");
        queue(&tx, &queued, Work::SyncFolder("Archive".into())).await;
        assert!(matches!(rx.try_recv(), Ok(Work::SyncFolder(f)) if f == "Archive"));

        // Retries the loop queues itself keep the same guarantee.
        offer(&tx, &queued, Work::SyncFolder("Archive".into()));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_listener_checks_the_spelling_in_the_folder_list() {
        let store = Store::open_in_memory().unwrap();
        let folders = [depesha_core::domain::Folder {
            name: "Inbox".into(),
            display_name: "New mail".into(),
            delimiter: Some("/".into()),
            role: Some(FolderRole::Inbox),
            selectable: true,
            hidden: false,
        }];
        store.replace_folders("account", &folders).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let queued = Queued::default();
        request_inbox(&store, "account", &tx, &queued);
        assert_eq!(
            tokio::time::timeout(BUDGET, queued.inbox.take()).await.unwrap(),
            "Inbox"
        );
        assert!(rx.try_recv().is_err());

        request_inbox(&store, "new-account", &tx, &queued);
        assert!(matches!(rx.try_recv(), Ok(Work::SyncAll)));
    }

    #[tokio::test]
    async fn repeated_inbox_checks_run_once_between_user_actions_and_the_next_folder() {
        let queued = Queued::default();
        let (_reads_tx, mut reads) = mpsc::channel(1);
        let (urgent_tx, mut urgent) = mpsc::channel(1);
        let (_quiet_tx, mut quiet) = mpsc::channel(1);
        let (background_tx, mut background) = mpsc::channel(1);
        let mut deferred = VecDeque::new();
        let mut tick = SyncSchedule::new();
        for _ in 0..15 {
            offer(&background_tx, &queued, Work::SyncFolder("Inbox".into()));
        }
        urgent_tx.send(load(42)).await.unwrap();
        for priority in 0..3 {
            let item = next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut deferred,
                &mut background,
                &queued.inbox,
                &mut tick,
                true,
                None,
            )
            .await;
            match priority {
                0 => assert_eq!(loaded(item), Some(42)),
                1 => assert!(matches!(item, Next::Background(Work::SyncFolder(f)) if f == "Inbox")),
                _ => assert!(matches!(item, Next::Step)),
            }
        }
    }

    #[test]
    fn a_letter_left_out_of_the_offline_download_is_asked_for_ever_more_seldom() {
        const HOUR: Duration = Duration::from_secs(60 * 60);
        let mut now = Instant::now();
        let mut left_out = LeftOut::default();
        for hours in [1, 2, 4, 8, 16, 24, 24] {
            left_out.add(&[1], now);
            now += HOUR * hours;
            assert!(left_out.at(now - Duration::from_secs(1)).contains(&1), "{hours}");
            assert!(left_out.at(now).is_empty(), "{hours}");
        }
        left_out.remove(&[1]);
        for hours in [1, 2] {
            left_out.add(&[1], now);
            left_out.undo(&[1], now);
            assert!(left_out.at(now).is_empty(), "{hours}");
            left_out.add(&[1], now);
            now += HOUR * hours;
            assert!(left_out.at(now - Duration::from_secs(1)).contains(&1), "{hours}");
            assert!(left_out.at(now).is_empty(), "{hours}");
        }
    }

    #[test]
    fn letters_that_did_not_come_together_are_asked_for_one_at_a_time() {
        let mut left_out = LeftOut::default();
        left_out.add(&[2, 3, 4, 5], Instant::now());
        left_out.undo(&[4], Instant::now());
        left_out.answered(&[5]);
        let narrowed = |ids: &[i64]| {
            let mut batch = OfflineBatch {
                messages: ids.iter().map(|id| (*id, "INBOX".into(), 1, 1)).collect(),
                has_more: false,
            };
            left_out.narrow(&mut batch);
            let ids: Vec<i64> = batch.messages.iter().map(|m| m.0).collect();
            (ids, batch.has_more)
        };
        assert_eq!(narrowed(&[1, 4, 5]), (vec![1, 4, 5], false));
        assert_eq!(narrowed(&[1, 2, 3, 4]), (vec![1], true));
        assert_eq!(narrowed(&[2, 3, 4]), (vec![2], true));
        assert_eq!(narrowed(&[3]), (vec![3], false));
    }

    #[test]
    fn a_lost_link_does_not_put_an_unanswered_letter_back_with_the_others() {
        let mut left_out = LeftOut::default();
        let alone = |left_out: &LeftOut| {
            let mut batch = OfflineBatch {
                messages: [1, 2, 3].map(|id| (id, "INBOX".into(), 1, 1)).into(),
                has_more: false,
            };
            left_out.narrow(&mut batch);
            batch.messages.len() == 1
        };
        left_out.add(&[1, 2, 3], Instant::now());
        left_out.undo(&[1, 2, 3], Instant::now());
        assert!(!alone(&left_out));
        left_out.add(&[1], Instant::now());
        left_out.add(&[1], Instant::now());
        left_out.undo(&[1], Instant::now());
        assert!(alone(&left_out));
    }

    #[test]
    fn a_trouble_of_the_link_leaves_no_letter_out_of_the_offline_download() {
        let silent = std::io::Error::from(std::io::ErrorKind::TimedOut);
        assert!(letters_fault(&Error::Imap(async_imap::error::Error::Io(silent))));
        assert!(letters_fault(&Error::FolderChanged));
        assert!(!letters_fault(&Error::Closed));
        assert!(!letters_fault(&Error::Bye("later".into())));
        assert!(!letters_fault(&Error::Auth("no".into())));
        let busy = Error::Ews {
            code: "ErrorServerBusy".into(),
            message: String::new(),
            back_off: None,
        };
        assert!(!letters_fault(&busy));
    }

    #[test]
    fn a_letter_refused_to_the_offline_download_does_not_cost_the_connection() {
        let unavailable = no("code: None, info: Some(\"[UNAVAILABLE] later\")");
        assert!(!costs_connection(&Op::Work(&Work::Prefetch), &unavailable));
        assert!(costs_connection(&Op::Work(&Work::SyncAll), &unavailable));
        assert!(costs_connection(&Op::Work(&Work::Prefetch), &Error::Closed));
        assert!(costs_connection(&Op::Work(&Work::Prefetch), &Error::Timeout("answer")));
    }

    #[test]
    fn a_letter_that_came_late_is_new_mail() {
        const DAY: i64 = 24 * 60 * 60;
        let now = 100 * DAY;
        let store = Store::open_in_memory().unwrap();
        let inbox = Folder {
            name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: None,
            role: Some(FolderRole::Inbox),
            selectable: true,
            hidden: false,
        };
        store.replace_folders("a", &[inbox]).unwrap();
        let cache = |uid: u32, date: i64, seen: bool| {
            let summary = Summary {
                date: Some(date),
                ..Default::default()
            };
            let letter = NewMessage {
                uid,
                summary: &summary,
                fallback_date: 0,
                size: 1,
                flags: Flags {
                    seen,
                    ..Default::default()
                },
                keywords: Vec::new(),
            };
            store.insert_message("a", "INBOX", &letter).unwrap();
        };
        cache(3, now - DAY / 2, false);
        cache(4, now - DAY / 2, true);
        cache(5, now - 2 * DAY, false);
        cache(6, now - DAY / 2, false);
        cache(11, now - 9 * DAY, false);
        // 7 has still not come, 6 was there before the pass.
        let fresh = fresh_letters(&store, "a", "INBOX", 10, &[3, 4, 5, 7], now).unwrap();
        assert_eq!(fresh.iter().map(|m| m.uid).collect::<Vec<_>>(), [3, 11]);
    }

    fn load(id: i64) -> (Work, Reply) {
        (
            Work::LoadBody {
                id,
                gate: None,
                timing: None,
            },
            oneshot::channel().0,
        )
    }

    fn loaded(next: Next) -> Option<i64> {
        match next {
            Next::User(Work::LoadBody { id, .. }, _) => Some(id),
            _ => None,
        }
    }

    #[tokio::test]
    async fn opening_a_letter_interrupts_an_incomplete_sync() {
        let (reads, mut waiting) = mpsc::channel(3);
        let opens = OpenSeqs::default();
        crate::state::note_open(&opens, "main", 2);
        let (started, syncing) = oneshot::channel();
        let (release, finish) = oneshot::channel::<()>();
        let sync = async move {
            started.send(()).unwrap();
            finish.await.unwrap();
            Ok(Output::None)
        };
        let (stale_reply, stale) = oneshot::channel();
        let (live_reply, _live) = oneshot::channel();
        let enqueue = async {
            syncing.await.unwrap();
            reads.send(load(0)).await.unwrap();
            reads
                .send((
                    Work::LoadBody {
                        timing: None,
                        id: 1,
                        gate: Some(("main".into(), 1)),
                    },
                    stale_reply,
                ))
                .await
                .unwrap();
            reads
                .send((
                    Work::LoadBody {
                        timing: None,
                        id: 2,
                        gate: Some(("main".into(), 2)),
                    },
                    live_reply,
                ))
                .await
                .unwrap();
        };

        let inbox = PendingInbox::default();
        let (outcome, ()) = tokio::time::timeout(BUDGET, async {
            tokio::join!(
                sync_or_read(&mut waiting, &opens, Some((&inbox, "Inbox")), sync),
                enqueue
            )
        })
        .await
        .expect("the live open must be served before the folder is released");

        assert!(matches!(outcome, ControlFlow::Break((Work::LoadBody { id: 2, .. }, _))));
        assert!(release.is_closed(), "the incomplete sync future was dropped");
        assert_eq!(tokio::time::timeout(BUDGET, inbox.take()).await.unwrap(), "Inbox");
        assert!(matches!(stale.await, Ok(Ok(Output::None))));
    }

    #[tokio::test]
    async fn a_completed_folder_keeps_its_result_when_a_read_is_ready() {
        let (reads, mut waiting) = mpsc::channel(1);
        let (reply, _answer) = oneshot::channel();
        reads
            .send((
                Work::LoadBody {
                    id: 1,
                    gate: None,
                    timing: None,
                },
                reply,
            ))
            .await
            .unwrap();

        let outcome = sync_or_read(
            &mut waiting,
            &OpenSeqs::default(),
            None,
            std::future::ready(Ok(Output::None)),
        )
        .await;

        assert!(matches!(outcome, ControlFlow::Continue(Ok(Output::None))));
        assert!(matches!(waiting.try_recv(), Ok((Work::LoadBody { id: 1, .. }, _))));
    }

    #[tokio::test]
    async fn a_missed_inbox_check_wakes_the_queue_and_backs_off_until_it_succeeds() {
        let mut schedule = SyncSchedule::new();
        let inbox = Work::SyncFolder("Inbox".into());
        let now = tokio::time::Instant::now();
        schedule.failed(&inbox, &Error::Closed, now);
        let due = now + NET_BACKOFF;
        schedule.failed(&inbox, &no_network(), now + Duration::from_secs(1));
        assert_eq!(schedule.retry.as_ref().unwrap().due, due);
        schedule.retry.as_mut().unwrap().due = now;
        let (_tx, mut urgent) = mpsc::channel(1);
        let (_bg, mut background) = mpsc::channel(1);
        let next = pick(&mut urgent, &mut background, &mut schedule, false, None);
        let work = tokio::time::timeout(Duration::from_secs(1), next).await.unwrap();
        assert!(matches!(work, Next::Scheduled(Work::SyncFolder(f)) if f == "Inbox"));
        schedule.failed(&inbox, &Error::Closed, due);
        assert_eq!(schedule.retry.as_ref().unwrap().due, due + NET_BACKOFF * 2);
        schedule.succeeded(&Work::Quota);
        assert!(schedule.retry.is_some());
        schedule.succeeded(&inbox);
        assert!(schedule.retry.is_none());
    }

    #[test]
    fn sync_retry_never_replays_an_action_or_forgets_a_failed_full_pass() {
        let mut schedule = SyncSchedule::new();
        let now = tokio::time::Instant::now();
        schedule.failed(&mv("INBOX", "Trash", 1).0, &Error::Closed, now);
        schedule.failed(&Work::SyncAll, &Error::Auth("denied".into()), now);
        assert!(schedule.retry.is_none());
        let inbox = Work::SyncFolder("INBOX".into());
        schedule.failed(&inbox, &Error::Closed, now);
        schedule.failed(&Work::SyncAll, &Error::Closed, now);
        schedule.succeeded(&inbox);
        assert!(schedule.retry.as_ref().unwrap().folder.is_none());
        schedule.succeeded(&Work::SyncAll);
        assert!(schedule.retry.is_none());
    }

    #[tokio::test]
    async fn a_new_inbox_check_outlives_the_pass_that_has_already_read_the_inbox() {
        let mut schedule = SyncSchedule::new();
        let now = tokio::time::Instant::now();
        let inbox = Work::SyncFolder("INBOX".into());
        schedule.failed(&inbox, &Error::Closed, now);
        schedule.succeeded(&Work::SyncAll);
        let retry = schedule.retry.as_mut().expect("a later folder cannot clear the retry");
        retry.due = now;
        let (_tx, mut urgent) = mpsc::channel(1);
        let (_bg, mut background) = mpsc::channel(1);
        let work = pick(&mut urgent, &mut background, &mut schedule, true, None).await;
        assert!(matches!(work, Next::Scheduled(Work::SyncFolder(f)) if f == "INBOX"));
    }

    /// `next` with nothing waiting to read and nothing deferred, as most tests need.
    async fn pick(
        urgent: &mut mpsc::Receiver<(Work, Reply)>,
        background: &mut mpsc::Receiver<Work>,
        tick: &mut SyncSchedule,
        stepping: bool,
        busy_until: Option<tokio::time::Instant>,
    ) -> Next {
        // Kept alive for the call: a dropped sender would read as closed.
        let (_reads_tx, mut reads) = mpsc::channel(1);
        let (_quiet_tx, mut quiet) = mpsc::channel(1);
        let mut deferred = VecDeque::new();
        next(
            &mut reads,
            urgent,
            &mut quiet,
            &mut deferred,
            background,
            &PendingInbox::default(),
            tick,
            stepping,
            busy_until,
        )
        .await
    }

    fn mv(from: &str, to: &str, uid: u32) -> (Work, Reply) {
        (
            Work::Move {
                from: from.into(),
                validity: 1,
                uids: vec![uid],
                to: to.into(),
                seen: Vec::new(),
            },
            oneshot::channel().0,
        )
    }

    #[tokio::test]
    async fn user_actions_go_between_the_folders_of_a_full_sync() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let (background_tx, mut background) = mpsc::channel(8);
        let mut tick = SyncSchedule::new();
        background_tx.send(Work::SyncFolder("INBOX".into())).await.unwrap();

        // A pass under way goes on folder by folder; other background work waits for its end.
        assert!(matches!(
            pick(&mut urgent, &mut background, &mut tick, true, None).await,
            Next::Step
        ));

        // Actions sent meanwhile run before the next folder, in the order sent.
        urgent_tx.send(load(1)).await.unwrap();
        urgent_tx.send(load(2)).await.unwrap();
        assert_eq!(
            loaded(pick(&mut urgent, &mut background, &mut tick, true, None).await),
            Some(1)
        );
        assert_eq!(
            loaded(pick(&mut urgent, &mut background, &mut tick, true, None).await),
            Some(2)
        );
        assert!(matches!(
            pick(&mut urgent, &mut background, &mut tick, true, None).await,
            Next::Step
        ));

        // Without a pass, background work comes after user actions too.
        urgent_tx.send(load(3)).await.unwrap();
        assert_eq!(
            loaded(pick(&mut urgent, &mut background, &mut tick, false, None).await),
            Some(3)
        );
        assert!(matches!(
            pick(&mut urgent, &mut background, &mut tick, false, None).await,
            Next::Background(Work::SyncFolder(f)) if f == "INBOX"
        ));
    }

    #[tokio::test]
    async fn quiet_work_runs_between_the_folders_of_a_full_sync() {
        let (_reads_tx, mut reads) = mpsc::channel(8);
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let (quiet_tx, mut quiet) = mpsc::channel(8);
        let (_background_tx, mut background) = mpsc::channel(8);
        let mut deferred = VecDeque::new();
        let mut tick = SyncSchedule::new();

        // A pass under way serves the quiet work between its folders, so a Sent copy or a
        // snooze coming back is not held up by the whole sync.
        quiet_tx.send((Work::Quota, oneshot::channel().0)).await.unwrap();
        assert!(matches!(
            next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut deferred,
                &mut background,
                &PendingInbox::default(),
                &mut tick,
                true,
                None
            )
            .await,
            Next::Quiet(Work::Quota, _)
        ));

        // The user's action still goes ahead of it.
        urgent_tx.send(load(4)).await.unwrap();
        assert_eq!(
            loaded(
                next(
                    &mut reads,
                    &mut urgent,
                    &mut quiet,
                    &mut deferred,
                    &mut background,
                    &PendingInbox::default(),
                    &mut tick,
                    true,
                    None
                )
                .await
            ),
            Some(4)
        );

        // Neither waiting: the next folder.
        assert!(matches!(
            next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut deferred,
                &mut background,
                &PendingInbox::default(),
                &mut tick,
                true,
                None
            )
            .await,
            Next::Step
        ));
    }

    #[tokio::test]
    async fn a_busy_server_holds_background_work_but_not_the_users_answer() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let (background_tx, mut background) = mpsc::channel(8);
        let mut tick = SyncSchedule::new();
        background_tx.send(Work::Prefetch).await.unwrap();
        let pause = Duration::from_millis(300);

        // Background work and the pass wait the pause out…
        let start = tokio::time::Instant::now();
        let until = Some(start + pause);
        assert!(matches!(
            pick(&mut urgent, &mut background, &mut tick, false, until).await,
            Next::Background(Work::Prefetch)
        ));
        assert!(start.elapsed() >= pause);
        let start = tokio::time::Instant::now();
        let until = Some(start + pause);
        assert!(matches!(
            pick(&mut urgent, &mut background, &mut tick, true, until).await,
            Next::Step
        ));
        assert!(start.elapsed() >= pause);

        // …a user action is taken at once, to be answered with the time left.
        urgent_tx.send(load(7)).await.unwrap();
        let start = tokio::time::Instant::now();
        let until = Some(start + Duration::from_secs(60));
        assert_eq!(
            loaded(pick(&mut urgent, &mut background, &mut tick, true, until).await),
            Some(7)
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn moves_of_one_source_and_target_are_one_uid_move() {
        // A held "archive" key: 50 moves of one folder into one folder, one request.
        let (urgent_tx, mut urgent) = mpsc::channel(64);
        for uid in 10..60 {
            urgent_tx.send(mv("INBOX", "Archive", uid)).await.unwrap();
        }
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::Move {
            from,
            validity,
            mut uids,
            to,
            ..
        } = first.0
        else {
            panic!("not a move");
        };
        let mut replies = vec![first.1];
        let merged = drain_moves(
            &mut urgent,
            &mut deferred,
            &from,
            validity,
            &to,
            &mut uids,
            &mut Vec::new(),
            &mut replies,
        );
        assert_eq!(merged, 49, "the rest of the series is merged in");
        assert_eq!(replies.len(), 50, "every caller keeps its answer");
        assert_eq!(from, "INBOX");
        assert_eq!(to, "Archive");
        assert_eq!(validity, 1);
        assert_eq!(uids.len(), 50);
        assert_eq!(uids[0], 10);
        assert_eq!(uids[49], 59);
        assert!(deferred.is_empty());
    }

    /// Merged moves keep what each said to read: the letters of the action, not the rest.
    #[tokio::test]
    async fn merged_moves_read_only_what_they_asked_for() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let both = |uids: Vec<u32>, seen: Vec<u32>| {
            (
                Work::Move {
                    from: "INBOX".into(),
                    validity: 1,
                    uids,
                    to: "Archive".into(),
                    seen,
                },
                oneshot::channel().0,
            )
        };
        urgent_tx.send(both(vec![2, 3], vec![3])).await.unwrap();
        let (mut uids, mut seen, mut replies) = (vec![1, 4], vec![1], vec![oneshot::channel().0]);
        let mut deferred = VecDeque::new();
        drain_moves(
            &mut urgent,
            &mut deferred,
            "INBOX",
            1,
            "Archive",
            &mut uids,
            &mut seen,
            &mut replies,
        );
        assert_eq!(uids, [1, 4, 2, 3]);
        assert_eq!(seen, [1, 3], "the unread answer of the conversation is not read");
    }

    #[tokio::test]
    async fn a_move_to_another_folder_stops_the_series() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        urgent_tx.send(mv("INBOX", "Archive", 1)).await.unwrap();
        urgent_tx.send(mv("INBOX", "Trash", 2)).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 3)).await.unwrap();
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::Move {
            from,
            validity,
            mut uids,
            to,
            ..
        } = first.0
        else {
            panic!("not a move");
        };
        let mut replies = vec![first.1];
        drain_moves(
            &mut urgent,
            &mut deferred,
            &from,
            validity,
            &to,
            &mut uids,
            &mut Vec::new(),
            &mut replies,
        );
        // Only a continuous series is merged: the other target stops the gather, waits its
        // turn, and the later move of the same source and target keeps its place behind it.
        assert_eq!(replies.len(), 1);
        assert_eq!(uids, [1]);
        assert_eq!(deferred.len(), 1, "the move to another folder waits its turn");
        assert!(matches!(deferred[0].0, Work::Move { ref to, .. } if to == "Trash"));
        assert!(matches!(urgent.try_recv(), Ok((Work::Move { ref to, .. }, _)) if to == "Archive"));
    }

    /// The first review scenario: Move(1), SetFlag(2), Move(2). The flag stops the gather,
    /// so the second move runs after it — the store must not find uid 2 already gone.
    #[tokio::test]
    async fn a_move_series_stops_at_a_flag_of_the_same_folder() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        urgent_tx.send(mv("INBOX", "Archive", 1)).await.unwrap();
        urgent_tx.send(flag("INBOX", 2, FlagChange::Seen(true))).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 2)).await.unwrap();
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::Move {
            from,
            validity,
            mut uids,
            to,
            ..
        } = first.0
        else {
            panic!("not a move");
        };
        let mut replies = vec![first.1];
        drain_moves(
            &mut urgent,
            &mut deferred,
            &from,
            validity,
            &to,
            &mut uids,
            &mut Vec::new(),
            &mut replies,
        );
        assert_eq!(uids, [1], "the flag stops the move series");
        assert_eq!(deferred.len(), 1);
        assert!(matches!(deferred[0].0, Work::SetFlag { ref uids, .. } if uids == &[2]));
        assert!(matches!(urgent.try_recv(), Ok((Work::Move { uids, .. }, _)) if uids == vec![2]));
    }

    /// Two moves, then a foreign action, then another move: the foreign action closes the
    /// series, so the later move is not merged ahead of it.
    #[tokio::test]
    async fn a_foreign_action_closes_the_move_series() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        urgent_tx.send(mv("INBOX", "Archive", 1)).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 2)).await.unwrap();
        urgent_tx.send(flag("INBOX", 3, FlagChange::Seen(true))).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 4)).await.unwrap();
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::Move {
            from,
            validity,
            mut uids,
            to,
            ..
        } = first.0
        else {
            panic!("not a move");
        };
        let mut replies = vec![first.1];
        let queued = deferred.len();
        drain_moves(
            &mut urgent,
            &mut deferred,
            &from,
            validity,
            &to,
            &mut uids,
            &mut Vec::new(),
            &mut replies,
        );
        assert_eq!(uids, [1, 2]);
        // The caller settles only while the series stayed open; here it did not.
        assert!(deferred.len() > queued, "the flag closes the series");
        assert!(matches!(urgent.try_recv(), Ok((Work::Move { uids, .. }, _)) if uids == vec![4]));
    }

    /// A foreign action arriving while the series settles also closes it: the move behind
    /// it keeps its place.
    #[tokio::test]
    async fn settle_series_stops_at_a_foreign_action() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        urgent_tx.send(mv("INBOX", "Archive", 1)).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 2)).await.unwrap();
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::Move {
            from,
            validity,
            mut uids,
            to,
            ..
        } = first.0
        else {
            panic!("not a move");
        };
        let mut replies = vec![first.1];
        drain_moves(
            &mut urgent,
            &mut deferred,
            &from,
            validity,
            &to,
            &mut uids,
            &mut Vec::new(),
            &mut replies,
        );
        assert_eq!(uids, [1, 2]);
        urgent_tx.send(flag("INBOX", 3, FlagChange::Seen(true))).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 4)).await.unwrap();
        settle_series(&mut urgent, &mut deferred, &mut replies, |u, d, r| {
            drain_moves(u, d, &from, validity, &to, &mut uids, &mut Vec::new(), r);
        })
        .await;
        assert_eq!(uids, [1, 2], "the foreign action ends the series");
        assert!(matches!(deferred[0].0, Work::SetFlag { .. }));
        assert!(matches!(urgent.try_recv(), Ok((Work::Move { uids, .. }, _)) if uids == vec![4]));
    }

    fn flag(folder: &str, uid: u32, change: FlagChange) -> (Work, Reply) {
        (
            Work::SetFlag {
                folder: folder.into(),
                validity: 1,
                uids: vec![uid],
                change,
            },
            oneshot::channel().0,
        )
    }

    #[tokio::test]
    async fn flags_of_one_folder_become_one_store_per_change() {
        // A held "read" key: 50 stores of one folder become one request.
        let (urgent_tx, mut urgent) = mpsc::channel(64);
        for uid in 10..60 {
            urgent_tx
                .send(flag("INBOX", uid, FlagChange::Seen(true)))
                .await
                .unwrap();
        }
        // A different flag of the same folder is part of the series too.
        urgent_tx
            .send(flag("INBOX", 99, FlagChange::Flagged(true)))
            .await
            .unwrap();
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::SetFlag {
            folder,
            validity,
            uids,
            change,
        } = first.0
        else {
            panic!("not a flag");
        };
        let mut series: Vec<(u32, FlagChange)> = uids.into_iter().map(|uid| (uid, change)).collect();
        let mut replies = vec![first.1];
        let merged = drain_flags(&mut urgent, &mut deferred, &folder, validity, &mut series, &mut replies);
        assert_eq!(merged, 50);
        assert_eq!(replies.len(), 51);
        assert!(deferred.is_empty());
        let groups = compact_flags(&series);
        assert_eq!(groups.len(), 2, "one store per change");
        assert_eq!(groups[0].0, FlagChange::Seen(true));
        assert_eq!(groups[0].1.len(), 50);
        assert_eq!(groups[1].0, FlagChange::Flagged(true));
        assert_eq!(groups[1].1, [99]);
    }

    /// The second review scenario: Seen(1), Unseen(1), Seen(1). The last word on a UID
    /// wins, so the letter ends read, in a single store.
    #[tokio::test]
    async fn the_last_flag_of_a_uid_wins() {
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        urgent_tx.send(flag("INBOX", 1, FlagChange::Seen(true))).await.unwrap();
        urgent_tx.send(flag("INBOX", 1, FlagChange::Seen(false))).await.unwrap();
        urgent_tx.send(flag("INBOX", 1, FlagChange::Seen(true))).await.unwrap();
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::SetFlag {
            folder,
            validity,
            uids,
            change,
        } = first.0
        else {
            panic!("not a flag");
        };
        let mut series: Vec<(u32, FlagChange)> = uids.into_iter().map(|uid| (uid, change)).collect();
        let mut replies = vec![first.1];
        drain_flags(&mut urgent, &mut deferred, &folder, validity, &mut series, &mut replies);
        assert_eq!(replies.len(), 3, "every caller keeps its answer");
        assert_eq!(compact_flags(&series), [(FlagChange::Seen(true), vec![1])]);
    }

    #[test]
    fn late_results_cannot_hide_a_paused_mailbox() {
        let pause = MailboxPause::default();
        let mut published = Vec::new();
        for state in [
            AccountState::Paused,
            AccountState::Online,
            AccountState::Connecting,
            AccountState::Error,
        ] {
            pause.publish(AccountStatus { state, error: None }, |s| published.push(s.state));
        }
        assert!(pause.is_paused());
        assert_eq!(published, [AccountState::Paused]);
        pause.resume();
        pause.publish(
            AccountStatus {
                state: AccountState::Connecting,
                error: None,
            },
            |s| published.push(s.state),
        );
        assert_eq!(published, [AccountState::Paused, AccountState::Connecting]);
    }

    #[tokio::test]
    async fn quiet_work_enqueued_before_a_pause_is_not_run() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let handle = || {
            attempts.fetch_add(1, Ordering::Relaxed);
            async { Ok(Output::None) }
        };
        let paused = MailboxPause(std::sync::Mutex::new(true));

        let refused = dispatch_quiet(&paused, handle).await;
        assert_eq!(attempts.load(Ordering::Relaxed), 0, "no connect and no report");
        assert!(
            matches!(refused, Err(Error::Paused)),
            "the caller of the queued work hears that the mailbox is paused"
        );
        assert!(paused.is_paused(), "the pause stays");

        // A mailbox that is not paused runs the same work as before.
        paused.resume();
        assert!(matches!(dispatch_quiet(&paused, handle).await, Ok(Output::None)));
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    /// A mailbox paused by an error only the user can fix is not asked again by a folder
    /// opening by itself, and such a sync does not take the user's place in the queue.
    #[tokio::test]
    async fn background_work_leaves_a_paused_mailbox_paused() {
        let (reads, _reads_rx) = mpsc::channel(8);
        let (urgent, mut urgent_rx) = mpsc::channel(8);
        let (quiet, mut quiet_rx) = mpsc::channel(8);
        let (background, _background_rx) = mpsc::channel(8);
        let worker = Worker {
            reads,
            urgent,
            quiet,
            background,
            queued: Queued::default(),
            tasks: Arc::new(Vec::new()),
            paused: Arc::new(MailboxPause(std::sync::Mutex::new(true))),
        };

        let refused = worker.run_background(Work::SyncAll).await;
        assert!(
            matches!(refused, Err(Error::Paused)),
            "the paused mailbox refuses the work"
        );
        assert!(worker.is_paused(), "and stays paused");
        assert!(
            urgent_rx.try_recv().is_err(),
            "nothing is queued among the user's actions"
        );

        let (result, ()) = tokio::join!(worker.run(Work::SyncAll), async {
            let (work, reply) = tokio::time::timeout(Duration::from_secs(1), urgent_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(work, Work::SyncAll));
            assert!(!worker.is_paused());
            assert!(reply.send(Ok(Output::None)).is_ok());
        });
        result.unwrap();

        let run = async {
            let mut call = std::pin::pin!(worker.run_background(Work::Quota));
            tokio::select! {
                _ = &mut call => panic!("nothing answers the quiet work here"),
                item = quiet_rx.recv() => item,
            }
        };
        let got = tokio::time::timeout(Duration::from_secs(1), run).await;
        assert!(
            matches!(got, Ok(Some((Work::Quota, _)))),
            "the work goes to the quiet line"
        );
        assert!(urgent_rx.try_recv().is_err(), "no urgent work is queued");
    }

    // The rest is one for the app, so it is one test: another would lift what this one checks.
    #[test]
    fn only_a_login_a_person_waits_for_lifts_the_rest_of_the_keyring_and_once() {
        use crate::secrets::{fail, resting};
        let no_secret = || resting().map(|e| Error::Keyring(e.message));
        fail();
        assert!(matches!(
            keyring_for_login(no_secret(), &mut false),
            Err(Error::Keyring(_))
        ));
        assert!(resting().is_some(), "background work waits");
        // An access token in hand needs no secret: the other mailboxes keep their rest.
        let mut may_lift = true;
        assert!(keyring_for_login(None, &mut may_lift).is_ok());
        assert!(may_lift && resting().is_some());
        assert!(keyring_for_login(no_secret(), &mut may_lift).is_ok());
        assert!(resting().is_none(), "the login asks the system");
        fail();
        assert!(
            keyring_for_login(no_secret(), &mut may_lift).is_err(),
            "the second login of the same work"
        );
        assert!(resting().is_some());
    }

    #[test]
    fn quiet_work_does_not_lift_the_network_pause() {
        let now = SystemTime::now();
        let long_ago = Some(now - USER_RETRY_GAP * 2);
        assert!(lifts_net_pause(true, long_ago, now));
        assert!(!lifts_net_pause(false, long_ago, now));
        assert!(!lifts_net_pause(false, None, now));
    }

    /// Seen and Flagged on one UID are two flags: the last word on one does not cancel the other.
    #[test]
    fn two_flags_of_a_uid_are_both_kept() {
        let series = [(1, FlagChange::Seen(true)), (1, FlagChange::Flagged(true))];
        assert_eq!(
            compact_flags(&series),
            [(FlagChange::Seen(true), vec![1]), (FlagChange::Flagged(true), vec![1])]
        );
    }

    #[tokio::test]
    async fn labels_of_one_folder_and_set_are_one_request() {
        let label = depesha_core::acl::Label {
            name: "Работа".into(),
            keyword: "depesha-rabota".into(),
            color: String::new(),
            stripping: false,
        };
        let (urgent_tx, mut urgent) = mpsc::channel(64);
        for uid in 10..40 {
            urgent_tx
                .send((
                    Work::SetLabels {
                        folder: "INBOX".into(),
                        validity: 1,
                        uids: vec![uid],
                        add: vec![label.clone()],
                        remove: Vec::new(),
                    },
                    oneshot::channel().0,
                ))
                .await
                .unwrap();
        }
        let mut deferred = VecDeque::new();
        let first = urgent.recv().await.unwrap();
        let Work::SetLabels {
            folder,
            validity,
            mut uids,
            add,
            remove,
        } = first.0
        else {
            panic!("not labels");
        };
        let mut replies = vec![first.1];
        let merged = drain_labels(
            &mut urgent,
            &mut deferred,
            &folder,
            validity,
            &add,
            &remove,
            &mut uids,
            &mut replies,
        );
        assert_eq!(merged, 29);
        assert_eq!(uids.len(), 30);
        assert_eq!(replies.len(), 30);
        assert!(deferred.is_empty());
    }

    #[tokio::test]
    async fn a_body_read_goes_before_queued_moves() {
        let (reads_tx, mut reads) = mpsc::channel(8);
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let (_quiet_tx, mut quiet) = mpsc::channel(8);
        let (_background_tx, mut background) = mpsc::channel(8);
        let mut deferred = VecDeque::new();
        let mut tick = SyncSchedule::new();
        for uid in 0..3 {
            urgent_tx.send(mv("INBOX", "Archive", uid)).await.unwrap();
        }
        reads_tx.send(load(42)).await.unwrap();
        // Opening a letter jumps ahead of the archives waiting to run.
        assert_eq!(
            loaded(
                next(
                    &mut reads,
                    &mut urgent,
                    &mut quiet,
                    &mut deferred,
                    &mut background,
                    &PendingInbox::default(),
                    &mut tick,
                    false,
                    None
                )
                .await
            ),
            Some(42)
        );
        // The moves are taken in the order they were sent.
        assert!(matches!(
            next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut deferred,
                &mut background,
                &PendingInbox::default(),
                &mut tick,
                false,
                None
            )
            .await,
            Next::User(Work::Move { .. }, _)
        ));
    }

    #[tokio::test]
    async fn deferred_actions_run_before_the_queue() {
        let (reads_tx, mut reads) = mpsc::channel(8);
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let (_quiet_tx, mut quiet) = mpsc::channel(8);
        let (_background_tx, mut background) = mpsc::channel(8);
        let mut tick = SyncSchedule::new();
        // A body read taken out while gathering a batch runs before anything else.
        let mut deferred = VecDeque::new();
        deferred.push_back(load(7));
        reads_tx.send(load(8)).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 1)).await.unwrap();
        assert_eq!(
            loaded(
                next(
                    &mut reads,
                    &mut urgent,
                    &mut quiet,
                    &mut deferred,
                    &mut background,
                    &PendingInbox::default(),
                    &mut tick,
                    false,
                    None
                )
                .await
            ),
            Some(7)
        );
    }

    #[tokio::test]
    async fn quiet_work_waits_behind_the_users_actions() {
        let (reads_tx, mut reads) = mpsc::channel(8);
        let (urgent_tx, mut urgent) = mpsc::channel(8);
        let (quiet_tx, mut quiet) = mpsc::channel(8);
        let (_background_tx, mut background) = mpsc::channel(8);
        let mut deferred = VecDeque::new();
        let mut tick = SyncSchedule::new();
        quiet_tx.send((Work::Quota, oneshot::channel().0)).await.unwrap();
        urgent_tx.send(mv("INBOX", "Archive", 1)).await.unwrap();
        // The user's move goes first; the quiet work after it.
        assert!(matches!(
            next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut deferred,
                &mut background,
                &PendingInbox::default(),
                &mut tick,
                false,
                None
            )
            .await,
            Next::User(Work::Move { .. }, _)
        ));
        assert!(matches!(
            next(
                &mut reads,
                &mut urgent,
                &mut quiet,
                &mut deferred,
                &mut background,
                &PendingInbox::default(),
                &mut tick,
                false,
                None
            )
            .await,
            Next::Quiet(Work::Quota, _)
        ));
        // And a body somebody is opening goes before the quiet work too.
        reads_tx.send(load(5)).await.unwrap();
        quiet_tx.send((Work::Quota, oneshot::channel().0)).await.unwrap();
        assert_eq!(
            loaded(
                next(
                    &mut reads,
                    &mut urgent,
                    &mut quiet,
                    &mut deferred,
                    &mut background,
                    &PendingInbox::default(),
                    &mut tick,
                    false,
                    None
                )
                .await
            ),
            Some(5)
        );
    }

    #[test]
    fn busy_pause_follows_the_server_within_bounds() {
        // The server's word, however short…
        assert_eq!(busy_pause(Some(Duration::from_millis(2000)), 0), Duration::from_secs(2));
        assert_eq!(busy_pause(Some(Duration::from_secs(30)), 3), Duration::from_secs(30));
        // …but never hours.
        assert_eq!(busy_pause(Some(Duration::from_secs(3600)), 0), BUSY_PAUSE_MAX);
        // No word, or zero: never an instant retry, longer while the server stays busy.
        assert_eq!(busy_pause(None, 0), BUSY_PAUSE);
        assert_eq!(busy_pause(Some(Duration::ZERO), 0), BUSY_PAUSE);
        assert_eq!(busy_pause(None, 1), BUSY_PAUSE * 2);
        assert_eq!(busy_pause(None, 2), BUSY_PAUSE * 4);
        assert_eq!(busy_pause(None, 40), BUSY_PAUSE_MAX);
    }

    #[test]
    fn a_failed_connect_backs_off_with_a_ceiling() {
        let mut pause = Duration::ZERO;
        pause = net_backoff(pause);
        assert_eq!(pause, NET_BACKOFF);
        pause = net_backoff(pause);
        assert_eq!(pause, NET_BACKOFF * 2);
        for _ in 0..20 {
            pause = net_backoff(pause);
        }
        assert_eq!(pause, NET_BACKOFF_MAX);
        // 30 actions in the pause wait no time at all: not 30 × the 20 s connect.
        assert!(NET_BACKOFF_MAX < Duration::from_secs(30) * 30);
    }

    #[test]
    fn work_is_refused_at_once_while_the_network_is_down() {
        let now = SystemTime::now();
        assert!(out_of_touch(Some(now + Duration::from_secs(5)), now));
        // The pause over, or never set: connecting is tried again.
        assert!(!out_of_touch(Some(now), now));
        assert!(!out_of_touch(None, now));
    }

    #[test]
    fn a_user_action_tries_again_after_the_pause() {
        let now = SystemTime::now();
        // Never tried, or long ago: a waiting user is a reason to connect.
        assert!(may_retry_now(None, now));
        assert!(may_retry_now(Some(now - USER_RETRY_GAP), now));
        // A very fresh attempt is not repeated: it is probably still in flight.
        assert!(!may_retry_now(Some(now), now));
        assert!(!may_retry_now(Some(now - Duration::from_secs(1)), now));
    }

    #[test]
    fn a_wall_clock_jump_is_sleep() {
        let mut wall = SystemTime::now();
        let mut mono = Instant::now();
        assert!(!slept_since(&mut wall, &mut mono));
        // The machine slept: the wall clock is a minute ahead, the monotonic one is not.
        wall -= Duration::from_secs(60);
        assert!(slept_since(&mut wall, &mut mono));
        // Right after, no.
        assert!(!slept_since(&mut wall, &mut mono));
    }

    /// A dropped subscription is one line: its fields say what cut the link, and whether it is
    /// `warn` or `debug` follows the pace. Both lists are the same list.
    #[test]
    fn the_line_of_a_dropped_idle_names_its_fields_and_its_level() {
        use crate::log_sink::logged;
        use depesha_core::idle_pace::DropCause;

        let bye = "BYE <user@example.org> autologout";
        let d = depesha_core::mail::IdleDrop {
            error: Error::Bye(bye.into()),
            cause: DropCause::Bye(bye.into()),
            since_wait: Duration::from_secs(1740),
            since_connect: Duration::from_secs(1800),
            renew: Some(Duration::from_secs(1740)),
            dropped: None,
        };
        let mut p = Dropped {
            pause: Duration::from_secs(240),
            drops: 4,
            log: true,
            probe: false,
            shortened: None,
            by_age: false,
            at_renewal: false,
            to_poll: false,
            restored: false,
        };
        let loud = logged(|| log_idle_drop("a@b.ru-1", &d, &p));
        for word in ["example.org", "user@", "autologout"] {
            assert!(!loud.contains(word), "{word} in {loud}");
        }
        for field in [
            "since_wait=1740",
            "since_connect=1800",
            "drops=4",
            "renew=\"renewing IDLE every 1740s\"",
            "pause=240",
            "kind=\"network\"",
            "tag=\"bye\"",
        ] {
            assert!(loud.contains(field), "{field} in {loud}");
        }
        assert!(loud.contains("cause=\"bye\"") && loud.contains("WARN"), "{loud}");
        p.log = false;
        let quiet = logged(|| log_idle_drop("a@b.ru-1", &d, &p));
        assert!(quiet.contains("DEBUG") && !quiet.contains("WARN"), "{quiet}");
        assert!(quiet.contains("tag=\"bye\"") && quiet.contains("drops=4"), "{quiet}");
    }

    use depesha_core::account::{Account, Credentials};
    use depesha_core::domain::{Flags, Folder};
    use depesha_core::message::Summary;
    use depesha_core::store::NewMessage;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    /// How long a read of the fake server may take before it is a stall: the body of a letter
    /// is a few dozen bytes, and the test says nothing about downloading slowly.
    const BUDGET: Duration = Duration::from_secs(2);
    /// The connection's own pair of windows (150 s / 60 s): a test that is not about the
    /// shorter one of an open letter uses it, so nothing fires while the test runs.
    const OWN_WINDOW: (Duration, Duration) = (Duration::from_secs(150), Duration::from_secs(60));
    /// The window an open letter is read with in a test: 30 s / 25 s in production cannot be waited for.
    const SHORT: Duration = Duration::from_millis(300);
    /// A body that keeps coming: pieces of `CHUNK` bytes, `CHUNK_GAP` apart — well inside the
    /// silence window, and the whole answer longer than `SHORT`.
    const CHUNK: usize = 8;
    const CHUNK_GAP: Duration = Duration::from_millis(50);
    const LONG_BODY: usize = 160;
    const BODY_TEST_UIDVALIDITY: u32 = 1;

    const A_RAW: &[u8] = b"Subject: A\r\nMessage-ID: <a@x.test>\r\n\r\nletter a\r\n";
    const B_RAW: &[u8] = b"Subject: B\r\nMessage-ID: <b@x.test>\r\n\r\nletter b\r\n";
    /// The letter whose FETCH the fake server refuses.
    const REFUSED: u32 = 98;
    /// The letter whose FETCH makes the fake server hang up.
    const HANGS_UP: u32 = 99;
    /// The folder the fake server does not open.
    const LOCKED: &str = "Locked";

    /// A plain IMAP server for the body reads: it answers the greeting and the login, and the
    /// FETCH of `stall` on the first connection stops after the literal header, as a network
    /// that went away in the middle of an answer does.
    struct Fake {
        port: u16,
        /// Says which uid a FETCH began for, so a test waits on the server, not on a clock.
        fetching: mpsc::UnboundedReceiver<u32>,
        /// Connections taken so far: a connection dropped as broken is not used again.
        connections: Arc<AtomicUsize>,
    }

    async fn fake_imap(stall: u32) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let (fetching, started) = mpsc::unbounded_channel();
        let counted = connections.clone();
        let bodies: Arc<Vec<(u32, Vec<u8>)>> = Arc::new(vec![(1, A_RAW.to_vec()), (2, B_RAW.to_vec())]);
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let first = counted.fetch_add(1, Ordering::SeqCst) == 0;
                tokio::spawn(answer_imap(sock, first, stall, bodies.clone(), fetching.clone()));
            }
        });
        Fake {
            port,
            fetching: started,
            connections,
        }
    }

    /// Answers one connection; on the first one the FETCH of `stall` is cut short.
    async fn answer_imap(
        sock: TcpStream,
        first: bool,
        stall: u32,
        bodies: Arc<Vec<(u32, Vec<u8>)>>,
        fetching: mpsc::UnboundedSender<u32>,
    ) {
        let (r, mut w) = sock.into_split();
        let mut lines = BufReader::new(r).lines();
        if w.write_all(b"* OK [CAPABILITY IMAP4rev1] ready\r\n").await.is_err() {
            return;
        }
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.split_whitespace();
            let tag = parts.next().unwrap_or("*").to_owned();
            let command = parts.next().unwrap_or("").to_ascii_uppercase();
            let reply = match command.as_str() {
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n"),
                "EXAMINE" if line.contains(LOCKED) => format!("{tag} NO locked\r\n"),
                "EXAMINE" => format!(
                    "* 2 EXISTS\r\n* OK [UIDVALIDITY {BODY_TEST_UIDVALIDITY}] current\r\n{tag} OK [READ-ONLY] done\r\n"
                ),
                "UID" => {
                    // `UID FETCH <set> (UID BODY.PEEK[])`; the set is a uid or a range.
                    parts.next();
                    let set = parts.next().unwrap_or("0");
                    let (from, to) = set.split_once(':').unwrap_or((set, set));
                    let mut end = "OK done";
                    for uid in from.parse().unwrap_or(0)..=to.parse().unwrap_or(0) {
                        unheard(fetching.send(uid));
                        if uid == HANGS_UP {
                            return;
                        }
                        if uid == REFUSED {
                            end = "NO cannot read it";
                        }
                        // A letter the server does not have is simply missing from its answer.
                        let Some((_, body)) = bodies.iter().find(|(u, _)| *u == uid) else {
                            continue;
                        };
                        let head = format!("* {uid} FETCH (UID {uid} BODY[] {{{}}}\r\n", body.len());
                        if w.write_all(head.as_bytes()).await.is_err() {
                            return;
                        }
                        if first && uid == stall {
                            // The answer stops here: the socket stays open and says nothing.
                            std::future::pending::<()>().await;
                        }
                        if w.write_all(body).await.is_err() || w.write_all(b")\r\n").await.is_err() {
                            return;
                        }
                    }
                    format!("{tag} {end}\r\n")
                }
                _ => format!("* 2 EXISTS\r\n{tag} OK done\r\n"),
            };
            if w.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    /// A plain IMAP server whose letter 1 keeps coming: the answer of its FETCH arrives in
    /// `CHUNK`-sized pieces, `CHUNK_GAP` apart, so a read of it outlasts a short overall limit
    /// while never falling silent. Answers with the port it listens on.
    async fn fake_imap_streaming() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let raw = long_raw();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(stream_imap(sock, raw.clone()));
            }
        });
        port
    }

    /// Answers one connection, sending the body of letter 1 piece by piece.
    async fn stream_imap(sock: TcpStream, raw: Vec<u8>) {
        let (r, mut w) = sock.into_split();
        let mut lines = BufReader::new(r).lines();
        if w.write_all(b"* OK [CAPABILITY IMAP4rev1] ready\r\n").await.is_err() {
            return;
        }
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.split_whitespace();
            let tag = parts.next().unwrap_or("*").to_owned();
            let command = parts.next().unwrap_or("").to_ascii_uppercase();
            match command.as_str() {
                "CAPABILITY" => {
                    if w.write_all(format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n").as_bytes())
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                "UID" => {
                    // `UID FETCH <set> (UID BODY.PEEK[])`: only letter 1 has a body here.
                    parts.next();
                    let uid: u32 = parts.next().unwrap_or("0").parse().unwrap_or(0);
                    let head = if uid == 1 {
                        format!("* 1 FETCH (UID 1 BODY[] {{{}}}\r\n", raw.len())
                    } else {
                        format!("{tag} OK done\r\n")
                    };
                    if w.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    for piece in raw.chunks(CHUNK) {
                        if w.write_all(piece).await.is_err() {
                            return;
                        }
                        tokio::time::sleep(CHUNK_GAP).await;
                    }
                    if w.write_all(format!(")\r\n{tag} OK done\r\n").as_bytes()).await.is_err() {
                        return;
                    }
                }
                "EXAMINE" => {
                    let reply = format!(
                        "* 2 EXISTS\r\n* OK [UIDVALIDITY {BODY_TEST_UIDVALIDITY}] current\r\n{tag} OK [READ-ONLY] done\r\n"
                    );
                    if w.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
                _ => {
                    if w.write_all(format!("{tag} OK done\r\n").as_bytes()).await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    /// The body the streaming server sends: long enough that the answer outlasts a short overall
    /// limit, short enough to arrive inside the test's own budget.
    fn long_raw() -> Vec<u8> {
        let mut raw = b"Subject: Long\r\nMessage-ID: <long@x.test>\r\n\r\n".to_vec();
        raw.resize(raw.len() + LONG_BODY, b'.');
        raw
    }

    /// A cache of the mailbox "a" with its INBOX, and a letter of it that is not downloaded.
    fn two_letters() -> (Store, i64, i64) {
        let (store, ids) = cache_of(&[("INBOX", 1), ("INBOX", 2)]);
        (store, ids[0], ids[1])
    }

    /// A cache of the mailbox "a" with these letters, by folder and UID; none is downloaded.
    fn cache_of(letters: &[(&str, u32)]) -> (Store, Vec<i64>) {
        let store = Store::open_in_memory().unwrap();
        let mut names: Vec<&str> = letters.iter().map(|(folder, _)| *folder).collect();
        names.dedup();
        let folders: Vec<Folder> = names
            .iter()
            .map(|name| Folder {
                name: (*name).into(),
                display_name: (*name).into(),
                delimiter: Some("/".into()),
                role: (*name == "INBOX").then_some(FolderRole::Inbox),
                selectable: true,
                hidden: false,
            })
            .collect();
        store.replace_folders("a", &folders).unwrap();
        let cached = |&(folder, uid): &(&str, u32)| {
            store.set_folder_state("a", folder, BODY_TEST_UIDVALIDITY, 2).unwrap();
            let summary = Summary::default();
            let msg = NewMessage {
                uid,
                summary: &summary,
                fallback_date: 1,
                size: 1,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            store.insert_message("a", folder, &msg).unwrap()
        };
        let ids = letters.iter().map(cached).collect();
        (store, ids)
    }

    /// Downloads the letters, one of each folder, from the fake server. Says what came of it, which
    /// letters came, and which are left out of the next batch.
    async fn downloaded(letters: &[(&str, u32)]) -> (Result<usize>, Vec<bool>, Vec<bool>) {
        let account = account_at(fake_imap(0).await.port);
        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        let (store, ids) = cache_of(letters);
        let by_folder: Vec<(String, Vec<(i64, u32)>)> = letters
            .iter()
            .zip(&ids)
            .map(|(&(folder, uid), id)| (folder.to_owned(), vec![(*id, uid)]))
            .collect();
        let mut left_out = LeftOut::default();
        let result = download(&mut conn, &store, &by_folder, &mut left_out).await;
        let out = left_out.at(Instant::now());
        let came = ids.iter().map(|id| store.body(*id).unwrap().is_some()).collect();
        (result, came, ids.iter().map(|id| out.contains(id)).collect())
    }

    #[tokio::test]
    async fn a_letter_that_came_is_not_left_out_of_the_offline_download() {
        let (result, came, out) = downloaded(&[("INBOX", 1), ("Sent", 2), ("Archive", 50)]).await;
        assert!(matches!(result, Ok(2)), "{result:?}");
        assert_eq!(came, [true, true, false]);
        assert_eq!(out, [false, false, true]);
    }

    #[tokio::test]
    async fn a_refusal_in_one_folder_does_not_stop_the_offline_download_of_the_others() {
        for refused in [("INBOX", REFUSED), (LOCKED, 1)] {
            let (result, came, out) = downloaded(&[refused, ("Archive", 2)]).await;
            assert!(
                result.as_ref().is_err_and(mail::letter_refused),
                "{refused:?}: {result:?}"
            );
            assert_eq!(came, [false, true], "{refused:?}");
            assert_eq!(out, [true, false], "{refused:?}");
        }
    }

    #[tokio::test]
    async fn a_lost_link_stops_the_offline_download() {
        let (result, came, out) = downloaded(&[("INBOX", HANGS_UP), ("Archive", 2)]).await;
        assert!(result.as_ref().is_err_and(|e| !mail::letter_refused(e)), "{result:?}");
        assert_eq!(came, [false, false]);
        assert_eq!(out, [false, false]);
    }

    #[tokio::test]
    async fn a_stalled_batch_keeps_the_letters_that_came_before_it_stalled() {
        let account = account_at(fake_imap(2).await.port);
        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        let (store, a, b) = two_letters();
        let letters = [("INBOX".to_owned(), vec![(a, 1), (b, 2)])];
        let mut left_out = LeftOut::default();
        let cut = within(Some(SHORT), async {
            download(&mut conn, &store, &letters, &mut left_out)
                .await
                .map(Output::Count)
        });
        assert!(cut.await.is_none());
        let came = [a, b].map(|id| store.body(id).unwrap().is_some());
        assert_eq!(came, [true, false]);
        assert!(left_out.at(Instant::now()).contains(&b));
    }

    /// The mailbox the fake server stands for.
    fn account_at(port: u16) -> Account {
        serde_json::from_str(&format!(
            r#"{{"id":"a","display_name":"A","email":"a@x.test","username":"u",
                "imap":{{"host":"127.0.0.1","port":{port},"security":"plain"}},
                "smtp":{{"host":"127.0.0.1","port":{port},"security":"plain"}}}}"#
        ))
        .unwrap()
    }

    /// Greets the connections as `cut` says, then hangs up with `* BYE`; the rest get the
    /// greeting, `login` as the answer to LOGIN, and OK to everything else. Gives the port
    /// and the count of connections.
    async fn fake_cutting_imap(cut: fn(usize) -> bool, login: &'static str) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let n = counted.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(answer_cutting(sock, cut(n), login));
            }
        });
        (port, connections)
    }

    async fn answer_cutting(sock: TcpStream, cut: bool, login: &'static str) {
        let (r, mut w) = sock.into_split();
        let greeting: &[u8] = if cut {
            b"* OK [CAPABILITY IMAP4rev1] ready\r\n* BYE problems with connection\r\n"
        } else {
            b"* OK [CAPABILITY IMAP4rev1] ready\r\n"
        };
        if w.write_all(greeting).await.is_err() || cut {
            return;
        }
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut parts = line.split_whitespace();
            let tag = parts.next().unwrap_or("*").to_owned();
            let reply = match parts.next().unwrap_or("").to_ascii_uppercase().as_str() {
                "CAPABILITY" => format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n"),
                "LOGIN" => format!("{tag} {login}\r\n"),
                _ => format!("{tag} OK done\r\n"),
            };
            if w.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    async fn dialed(port: u16) -> Result<Conn> {
        let account = account_at(port);
        let creds = Credentials::new("u", "p");
        connect_again_if_cut(&account.id, &MailboxPause::default(), || {
            mail::connect(&account, &creds)
        })
        .await
    }

    #[tokio::test]
    async fn a_connection_cut_during_the_greeting_is_made_again_once() {
        let (port, connections) = fake_cutting_imap(|n| n == 0, "OK logged in").await;
        assert!(dialed(port).await.is_ok());
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_server_that_always_cuts_is_tried_twice_only() {
        let (port, connections) = fake_cutting_imap(|_| true, "OK logged in").await;
        assert!(dialed(port).await.is_err());
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_refused_login_is_not_tried_again() {
        let (port, connections) = fake_cutting_imap(|_| false, "NO [AUTHENTICATIONFAILED] invalid credentials").await;
        assert!(dialed(port).await.is_err());
        assert_eq!(connections.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refused_idle_login_stops_both_the_retry_and_the_next_dial() {
        let paused = MailboxPause::default();
        let attempts = AtomicUsize::new(0);
        let denied = Notify::new();
        let dial = || async {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                denied.notified().await;
            }
            Err(Error::Closed)
        };
        let (result, ()) = tokio::join!(
            biased;
            connect_again_if_cut("a", &paused, dial),
            async {
                paused.publish(
                    AccountStatus {
                        state: AccountState::Paused,
                        error: Some(CmdError::from(Error::Auth("invalid credentials".into()))),
                    },
                    |_| {},
                );
                denied.notify_one();
            }
        );
        assert!(matches!(result, Err(Error::Paused)));
        assert!(matches!(
            connect_again_if_cut("a", &paused, dial).await,
            Err(Error::Paused)
        ));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn queued_open_reports_wait_and_streamed_fetch_separately() {
        let (reads, mut reads_rx) = mpsc::channel(1);
        let (urgent, mut urgent_rx) = mpsc::channel(1);
        let (quiet, mut quiet_rx) = mpsc::channel(1);
        let (background, mut background_rx) = mpsc::channel(1);
        let worker = Worker {
            reads,
            urgent,
            quiet,
            background,
            queued: Queued::default(),
            tasks: Arc::default(),
            paused: Arc::default(),
        };
        let (store, id, _) = two_letters();
        let account = account_at(fake_imap_streaming().await);
        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        let timing = OpenTiming::default();
        let request = Work::LoadBody {
            id,
            gate: None,
            timing: Some(timing.clone()),
        };
        let mut caller = std::pin::pin!(worker.call(request));
        tokio::select! {
            biased;
            _ = &mut caller => panic!("read answered before dequeue"),
            () = std::future::ready(()) => {}
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let Next::User(
            Work::LoadBody {
                id,
                gate: None,
                timing: Some(dequeued),
            },
            reply,
        ) = next(
            &mut reads_rx,
            &mut urgent_rx,
            &mut quiet_rx,
            &mut VecDeque::new(),
            &mut background_rx,
            &worker.queued.inbox,
            &mut SyncSchedule::new(),
            false,
            None,
        )
        .await
        else {
            panic!("expected the queued open")
        };
        let queue_ms = timing.sample().queue_ms.expect("Worker::call timed the queue");
        assert!(queue_ms >= 20);
        assert_eq!(dequeued.sample().open_id, timing.sample().open_id);
        let result = load_body_gated(
            &mut conn,
            &store,
            id,
            None,
            &OpenSeqs::default(),
            OPENED_WINDOW,
            Some(&dequeued),
        )
        .await;
        unheard(reply.send(result));
        assert!(matches!(caller.await, Ok(Output::Body(raw)) if raw == long_raw()));
        let sample = timing.sample();
        assert_eq!(sample.queue_ms, Some(queue_ms));
        assert_eq!(sample.fetch_attempts, 1);
        assert!(
            u128::from(sample.fetch_ms.unwrap()) >= CHUNK_GAP.as_millis() * long_raw().len().div_ceil(CHUNK) as u128
        );
        let log = crate::log_sink::logged(|| timing.finish(None));
        assert_eq!(log.lines().count(), 1);
        assert!(log.contains(&format!("open={} ", sample.open_id)));
        assert!(log.contains(r#"outcome="ok""#));
    }

    /// The user opens B while the server is stuck in the middle of A's answer: the read of A
    /// is let go at once, and its connection with it, so B is read on a fresh one (#71).
    #[tokio::test]
    async fn a_newer_open_cancels_a_stalled_body_read() {
        let (store, a, b) = two_letters();
        let mut fake = fake_imap(1).await;
        let account = account_at(fake.port);
        let creds = Credentials::new("u", "p");
        let opens = OpenSeqs::default();

        let mut conn = mail::connect(&account, &creds).await.unwrap();
        crate::state::note_open(&opens, "main", 1);
        // Boxed, not pinned in place: the test drops the read itself, and the borrow of the
        // connection with it, to take a fresh one as `attempt` does.
        let mut read = Box::pin(load_body_gated(
            &mut conn,
            &store,
            a,
            Some(("main", 1)),
            &opens,
            OWN_WINDOW,
            None,
        ));
        tokio::select! {
            started = fake.fetching.recv() => {
                assert_eq!(started, Some(1), "the server was asked for the letter that is open");
            }
            _ = &mut read => panic!("the read of A cannot end: the server has not finished the answer"),
        }

        // The user opens B. Nothing is asked of the server for it: the open alone ends A.
        crate::state::note_open(&opens, "main", 2);
        let given_up = tokio::time::timeout(BUDGET, &mut read).await;
        let given_up = given_up.expect("the read of A is let go once the window moved on");
        assert!(matches!(given_up, Ok(Output::None)), "a read let go answers no body");
        drop(read);
        assert!(
            conn.is_broken(),
            "a read dropped mid-answer leaves the connection out of step"
        );

        // What `attempt` does with a broken connection: B's read makes a fresh one.
        let mut conn = mail::connect(&account, &creds).await.unwrap();
        let body = tokio::time::timeout(
            BUDGET,
            load_body_gated(&mut conn, &store, b, Some(("main", 2)), &opens, OWN_WINDOW, None),
        )
        .await
        .expect("B is read on a connection of its own");
        match body {
            Ok(Output::Body(raw)) => assert_eq!(raw, B_RAW, "B's body is what came back"),
            Ok(_) => panic!("a body read answered with no body"),
            Err(e) => panic!("B is not read: {e}"),
        }
        assert_eq!(
            fake.connections.load(Ordering::SeqCst),
            2,
            "the stalled connection was used again"
        );
    }

    /// A letter opened in another window is no reason to drop this window's read: only its own
    /// newer open is (the signal wakes the read, and the gate decides).
    #[tokio::test]
    async fn an_open_of_another_window_does_not_cancel_the_read() {
        let (store, a, _) = two_letters();
        let mut fake = fake_imap(1).await;
        let account = account_at(fake.port);
        let opens = OpenSeqs::default();

        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        crate::state::note_open(&opens, "main", 1);
        let mut read = Box::pin(load_body_gated(
            &mut conn,
            &store,
            a,
            Some(("main", 1)),
            &opens,
            OWN_WINDOW,
            None,
        ));
        tokio::select! {
            started = fake.fetching.recv() => {
                assert_eq!(started, Some(1), "the server was asked for the letter that is open");
            }
            _ = &mut read => panic!("the read of A cannot end: the server has not finished the answer"),
        }

        crate::state::note_open(&opens, "message-7", 1);
        let early = tokio::time::timeout(Duration::from_millis(200), &mut read).await;
        assert!(early.is_err(), "another window's open let the read of this one go");

        // Its own window moving on still lets it go at once.
        crate::state::note_open(&opens, "main", 2);
        let out = tokio::time::timeout(BUDGET, &mut read).await;
        assert!(
            matches!(out, Ok(Ok(Output::None))),
            "its own newer open did not end the read"
        );
    }

    /// The letter somebody opened, whose server stopped answering, fails inside the operator's
    /// window instead of a background one: the worker holds the window over the whole gated
    /// read, so the answer of the FETCH is watched with it (#71).
    #[tokio::test]
    async fn a_silent_answer_of_an_open_letter_fails_in_the_operator_window() {
        let (store, a, _) = two_letters();
        let fake = fake_imap(1).await;
        let account = account_at(fake.port);
        let opens = OpenSeqs::default();
        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        crate::state::note_open(&opens, "main", 1);

        let read = tokio::time::timeout(
            BUDGET,
            load_body_gated(&mut conn, &store, a, Some(("main", 1)), &opens, (SHORT, SHORT), None),
        )
        .await
        .expect("an answer that fell silent is given up on inside the window of the open letter");
        let e = match read {
            Err(e) => e,
            Ok(_) => panic!("a server that stopped mid-answer answered the read of A"),
        };
        assert!(e.is_answer_timeout(), "the read failed with the wrong error: {e:?}");
    }

    /// The worker's one fresh retry is not spent on a body read whose answer timed out: the
    /// letter is somebody waiting, and a second window would hold the mailbox for them again.
    #[test]
    fn an_answer_timeout_of_a_body_read_is_not_retried() {
        let read = || Work::LoadBody {
            timing: None,
            id: 1,
            gate: Some(("main".into(), 1)),
        };
        let timed_out = || {
            Error::Imap(async_imap::error::Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the server stopped answering",
            )))
        };
        assert!(timed_out().is_answer_timeout());
        assert!(no_second_attempt(&Op::Work(&read()), &timed_out()));

        // A lost link is a fresh connection's business: the read is tried again on one.
        let lost = Error::Imap(async_imap::error::Error::ConnectionLost);
        assert!(
            !no_second_attempt(&Op::Work(&read()), &lost),
            "a lost link keeps its retry"
        );
        // And no other work cares: a folder sync waits out the same window once more.
        let sync = Work::SyncFolder("INBOX".into());
        assert!(!no_second_attempt(&Op::Work(&sync), &timed_out()));
    }

    #[test]
    fn an_answer_finds_the_letter_where_the_cache_holds_it_now() {
        let store = Store::open_in_memory().unwrap();
        let folders: Vec<_> = [("INBOX", FolderRole::Inbox), ("Archive", FolderRole::Archive)]
            .iter()
            .map(|(name, role)| Folder {
                name: (*name).into(),
                display_name: (*name).into(),
                delimiter: Some("/".into()),
                role: Some(*role),
                selectable: true,
                hidden: false,
            })
            .collect();
        store.replace_folders("a", &folders).unwrap();
        let summary = Summary {
            message_id: Some("m@x".into()),
            ..Default::default()
        };
        let put = |folder: &str, uid: u32| {
            store.set_folder_state("a", folder, 7, 1).unwrap();
            let msg = NewMessage {
                uid,
                summary: &summary,
                fallback_date: 1,
                size: 1,
                flags: Flags::default(),
                keywords: Vec::new(),
            };
            store.insert_message("a", folder, &msg).unwrap();
        };
        put("INBOX", 3);
        let (row, validity) = cached_invitation(&store, "a", "<m@x>").unwrap();
        assert_eq!((row.folder.as_str(), row.uid, validity), ("INBOX", 3, 7));
        // A move: the old copy is gone, the letter has a new UID in the new folder.
        store.remove_uids("a", "INBOX", &[3]).unwrap();
        put("Archive", 40);
        let (row, _) = cached_invitation(&store, "a", "m@x").unwrap();
        assert_eq!((row.folder.as_str(), row.uid), ("Archive", 40));
        // A copy in the inbox comes before the one of another folder.
        put("INBOX", 4);
        let (row, _) = cached_invitation(&store, "a", "m@x").unwrap();
        assert_eq!((row.folder.as_str(), row.uid), ("INBOX", 4));
        store.remove_uids("a", "INBOX", &[4]).unwrap();
        store.remove_uids("a", "Archive", &[40]).unwrap();
        assert!(matches!(cached_invitation(&store, "a", "m@x"), Err(Error::NotFound)));
    }

    /// An answer to an invitation that the server may have sent is never sent again by the
    /// worker's fresh retry: the organizer would get two.
    #[test]
    fn an_unconfirmed_meeting_answer_is_not_retried() {
        let answer = Work::AnswerMeeting {
            message_id: "m@x".into(),
            answer: Answer::Accepted,
        };
        let unconfirmed = Error::Unconfirmed(Box::new(Error::Closed));
        assert!(no_second_attempt(&Op::Work(&answer), &unconfirmed));
        // Before the request went out, nothing was sent: the retry stays.
        assert!(!no_second_attempt(&Op::Work(&answer), &Error::Closed));
        // The same error of another work is not the worker's business here.
        let sync = Work::SyncFolder("INBOX".into());
        assert!(!no_second_attempt(&Op::Work(&sync), &unconfirmed));
    }

    /// A letter whose body keeps coming finishes with no overall limit at all: the read of an
    /// open letter is bounded by its silence windows and by the next open (#71), never by
    /// `WORK_TIMEOUT` — a download outlasting a whole piece of work is still a download, and the
    /// bytes already in are not thrown away.
    #[tokio::test]
    async fn a_body_still_streaming_is_not_cut_by_the_overall_limit() {
        let (store, a, _) = two_letters();
        let port = fake_imap_streaming().await;
        let account = account_at(port);
        let opens = OpenSeqs::default();
        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        crate::state::note_open(&opens, "main", 1);

        let read = Work::LoadBody {
            timing: None,
            id: a,
            gate: Some(("main".into(), 1)),
        };
        // An overall limit far shorter than the download, as `attempt` has `WORK_TIMEOUT`.
        let limit = work_limit(&Op::Work(&read), &conn, SHORT);
        let out = tokio::time::timeout(
            BUDGET * 2,
            within(
                limit,
                load_body_gated(&mut conn, &store, a, Some(("main", 1)), &opens, (SHORT, SHORT), None),
            ),
        )
        .await
        .expect("an answer that keeps coming ends the read");
        let out = out.expect("the body still streaming was cut by the overall limit");
        assert_eq!(limit, None, "an IMAP body read somebody waits for has no overall limit");
        match out {
            Ok(Output::Body(raw)) => assert_eq!(raw, long_raw(), "every piece of the body is kept"),
            Ok(_) => panic!("a body read answered with no body"),
            Err(e) => panic!("the body was not read: {e}"),
        }
    }

    /// `attempt` drops the connection of work that succeeded only when it is marked broken.
    #[tokio::test]
    async fn a_link_lost_in_the_sync_after_an_action_drops_the_connection() {
        let account = account_at(fake_imap(0).await.port);
        let unreadable = Error::Imap(async_imap::error::Error::Io(std::io::Error::other("unreadable")));
        for (e, dropped) in [
            (Error::Closed, true),
            (Error::Timeout("answer"), true),
            (unreadable, true),
            (no("code: None, info: None"), false),
        ] {
            let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
            note_failed_sync("a", &mut conn, "move", "INBOX", &e);
            assert_eq!(conn.is_broken(), dropped, "{e:?}");
        }
    }

    /// The control: work that keeps the overall limit is cut by the same short one, so the test
    /// above does not pass because the limit stopped working. The streaming read stands in for
    /// any work that outlasts its limit; a folder sync carries the limit, an open letter does not.
    #[tokio::test]
    async fn the_overall_limit_still_cuts_work_that_keeps_it() {
        let (store, a, _) = two_letters();
        let port = fake_imap_streaming().await;
        let account = account_at(port);
        let opens = OpenSeqs::default();
        let mut conn = mail::connect(&account, &Credentials::new("u", "p")).await.unwrap();
        crate::state::note_open(&opens, "main", 1);

        let sync = Work::SyncFolder("INBOX".into());
        let limit = work_limit(&Op::Work(&sync), &conn, SHORT);
        assert_eq!(limit, Some(SHORT), "a folder sync keeps the overall limit");
        let cut = tokio::time::timeout(
            BUDGET,
            within(
                limit,
                load_body_gated(&mut conn, &store, a, Some(("main", 1)), &opens, (SHORT, SHORT), None),
            ),
        )
        .await
        .expect("the short limit answers at once");
        assert!(cut.is_none(), "the overall limit did not cut work that outlasts it");
    }
}
