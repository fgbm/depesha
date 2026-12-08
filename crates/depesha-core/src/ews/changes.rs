//! The sync of a folder: by its changes (`SyncFolderItems`) once there is a state to count them
//! from, by a listing of it (`FindItem`) before that. Exchange gives a state only at the end of
//! the whole folder, so a folder is gone through a few pages a pass until then.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use roxmltree::Node;

use super::ops::{self, Scanned};
use super::{Session, child, escape, parse, single, text};
use crate::blocking::off_runtime_thread;
use crate::say::Say;
use crate::store::Store;
use crate::sync::{FolderSync, SyncOptions};
use crate::{Error, Result, mailbox_tag};

/// Changes per page; Exchange takes no more.
const PAGE: usize = 512;
/// Pages a pass may take to go through a folder: its listing waits for them.
const BUILD_PAGES: usize = 8;

/// After an asking that failed for now, the next waits so many times as long as it took: a server
/// that answers only with silence costs a twentieth of the time, not a wait on every folder.
const PAUSE_TIMES: u32 = 20;
/// The clock may run on while the computer sleeps in the middle of a request.
const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);
/// A folder is listed once in so many seconds whatever its changes say.
const LIST_EVERY: i64 = 24 * 60 * 60;

const IDS_ONLY: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape>";

/// The folder a pass is about.
struct Target<'a> {
    store: &'a Store,
    account_id: &'a str,
    folder: &'a str,
    fid: String,
}

enum Change {
    Listed(Scanned),
    Read(bool),
    Gone,
}

struct Page {
    state: String,
    last: bool,
    changes: HashMap<String, Change>,
}

/// Brings the cached window of a folder in line with the server: new items, changed flags,
/// deleted items. The first sync takes the newest `initial_limit`.
pub async fn sync_folder(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    opts: SyncOptions,
) -> Result<FolderSync> {
    let t = Target {
        store,
        account_id,
        folder,
        fid: ops::folder_id(store, account_id, folder)?,
    };
    // UIDVALIDITY changes only when the cache is cleared: UIDs start again then.
    let (validity, finished) = store.folder_state(account_id, folder)?;
    let now = chrono::Utc::now().timestamp();
    let due = store.missed_due(account_id, folder, now, &Default::default())?;
    let mut report = FolderSync::default();

    let sync = store.ews_sync(account_id, folder)?;
    // A clock put back makes it late too.
    let late = opts.scheduled && !(0..LIST_EVERY).contains(&(now - sync.listed_at));
    let owed = late || store.ews_listing_due(account_id, folder)?;
    let followed = sync.ready && !owed && t.follow(s, sync.state.clone(), &mut report).await?;
    if !followed {
        let begun = store.ews_window(account_id, folder)? >= 0;
        let built = opts.scheduled && !sync.ready && begun && t.build(s, sync.state).await?;
        store.begin_flags_reconcile(account_id, folder)?;
        let joined = ops::list_folder(s, store, account_id, folder, opts, &mut report).await?;
        // Only a list taken after the state was given holds all that the state leaves out. One
        // that lost a letter between its pages must be taken again.
        let ready = joined && (built || store.ews_sync(account_id, folder)?.ready);
        store.ews_listed(account_id, folder, ready, now)?;
    }

    let due = &due[..due.len().min(ops::FETCH_BATCH)];
    let came = ops::retry_items(s, store, account_id, folder, due).await?;
    // The state is written last: new letters are those above the last UID of a finished pass,
    // and a pass broken off leaves its own to be told of by the next.
    let last = ops::last_uid(store, account_id, folder)?;
    report.added = store.count_above(account_id, folder, finished.max(ops::UID_BASE - 1))?
        + came.iter().filter(|uid| **uid <= finished).count();
    store.set_folder_state(account_id, folder, validity.max(1), last)?;
    Ok(report)
}

impl Target<'_> {
    /// Goes on through the folder for its state. Returns whether it came to the end.
    async fn build(&self, s: &mut Session, mut state: String) -> Result<bool> {
        for _ in 0..BUILD_PAGES {
            let Some(page) = self.page(s, &state, IDS_ONLY).await? else {
                return Ok(false);
            };
            self.keep(&page.state)?;
            if page.last {
                return Ok(true);
            }
            state = page.state;
        }
        Ok(false)
    }

    /// Takes in the changes since `state`. Returns false when the server does not tell them.
    async fn follow(&self, s: &mut Session, mut state: String, report: &mut FolderSync) -> Result<bool> {
        for _ in 0..ops::FOLDER_PAGES_MAX {
            let Some(page) = self.page(s, &state, &ops::scan_shape()).await? else {
                return Ok(false);
            };
            self.apply(s, page.changes, report).await?;
            self.keep(&page.state)?;
            if page.last {
                break;
            }
            state = page.state;
        }
        Ok(true)
    }

    fn keep(&self, state: &str) -> Result<()> {
        self.store.ews_set_sync_state(self.account_id, self.folder, state)
    }

    /// The page of changes after `state`; none when it did not come: the folder can be synced
    /// without it. A state the server does not know is forgotten.
    async fn page(&self, s: &mut Session, state: &str, shape: &str) -> Result<Option<Page>> {
        if s.no_changes_until.is_some_and(|until| Instant::now() < until) {
            return Ok(None);
        }
        let asked = Instant::now();
        match changes_since(s, &self.fid, state, shape).await {
            Ok(page) => Ok(Some(page)),
            Err(e) if dispensable(&e) => {
                if e.is_transient() {
                    let pause = (asked.elapsed() * PAUSE_TIMES).min(LONGEST_PAUSE);
                    s.no_changes_until = Some(Instant::now() + pause);
                }
                if matches!(&e, Error::Ews { code, .. } if code == "ErrorInvalidSyncStateData") {
                    self.store.ews_forget_sync(self.account_id, self.folder)?;
                }
                tracing::info!(
                    account = %mailbox_tag(self.account_id),
                    folder = self.folder,
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "ews: no changes of a folder, it is listed"
                );
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Harmless to repeat: the state is saved after it, and a pass may break off between.
    async fn apply(&self, s: &mut Session, changes: HashMap<String, Change>, report: &mut FolderSync) -> Result<()> {
        let Self {
            store,
            account_id,
            folder,
            ..
        } = *self;
        let ids: Vec<&str> = changes.keys().map(String::as_str).collect();
        let known = store.ews_uids_of(account_id, folder, &ids)?;
        let window = store.ews_window(account_id, folder)?;
        let mut cached = Vec::new();
        let mut read = Vec::new();
        let mut gone = Vec::new();
        let mut new = Vec::new();
        for (id, change) in &changes {
            match (known.get(id), change) {
                (Some(uid), Change::Listed(item)) => cached.push((*uid, item)),
                (Some(uid), Change::Read(seen)) => read.push((*uid, *seen)),
                (Some(uid), Change::Gone) => gone.push(*uid),
                (None, Change::Listed(item)) if item.is_since(window) => new.push(item),
                (None, _) => {}
            }
        }
        ops::update_items(store, account_id, folder, &cached, report)?;
        report.updated += off_runtime_thread(|| store.update_seen(account_id, folder, &read))?;
        ops::remove_items(store, account_id, folder, &gone, report)?;
        ops::add_new(s, store, account_id, folder, new).await
    }
}

/// The changes did not come, and a listing may: as against a busy server or a refused login, which
/// another request would only make worse.
fn dispensable(e: &Error) -> bool {
    let of_the_server = matches!(
        e,
        Error::Ews { .. }
            | Error::Protocol(_)
            | Error::Said(Say::EwsHttp { .. } | Say::EwsUnavailable { .. } | Say::EwsEmptyAnswer)
    );
    !e.is_busy() && (of_the_server || e.link_lost())
}

async fn changes_since(s: &mut Session, fid: &str, state: &str, shape: &str) -> Result<Page> {
    let state = if state.is_empty() {
        String::new()
    } else {
        format!("<m:SyncState>{}</m:SyncState>", escape(state))
    };
    let body = format!(
        "<m:SyncFolderItems>{shape}<m:SyncFolderId>{}</m:SyncFolderId>{state}<m:MaxChangesReturned>{PAGE}</m:MaxChangesReturned></m:SyncFolderItems>",
        ops::folder_ref(fid)
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let resp = single(&doc)?;
    let state = text(resp, "SyncState").map(str::trim).filter(|s| !s.is_empty());
    Ok(Page {
        state: state
            .ok_or_else(|| Error::Protocol("EWS: no SyncState".into()))?
            .to_owned(),
        last: !matches!(
            text(resp, "IncludesLastItemInRange").map(str::trim),
            Some("false" | "0")
        ),
        changes: child(resp, "Changes").map(read_changes).unwrap_or_default(),
    })
}

/// What became of each item, its last change on top of those before.
fn read_changes(list: Node<'_, '_>) -> HashMap<String, Change> {
    let mut changes = HashMap::new();
    for n in list.children().filter(Node::is_element) {
        let Some((id, change)) = read_change(n) else {
            continue;
        };
        match (changes.get_mut(&id), change) {
            (Some(Change::Listed(item)), Change::Read(seen)) => item.flags.seen = seen,
            (_, change) => {
                changes.insert(id, change);
            }
        }
    }
    changes
}

fn read_change(n: Node<'_, '_>) -> Option<(String, Change)> {
    match n.tag_name().name() {
        // The item comes in an element named after its kind: `Message`, `MeetingRequest`…
        "Create" | "Update" => {
            let item = ops::scanned(n.children().find(Node::is_element)?)?;
            let id = item.id.clone();
            let change = if item.letter {
                Change::Listed(item)
            } else {
                Change::Gone
            };
            Some((id, change))
        }
        "ReadFlagChange" => Some((
            ops::item_id(n)?,
            Change::Read(matches!(text(n, "IsRead")?.trim(), "true" | "1")),
        )),
        "Delete" => Some((ops::item_id(n)?, Change::Gone)),
        _ => None,
    }
}
