use crate::best_effort;
use crate::calendar::Answer;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, TimeZone, Utc};
use roxmltree::Node;

use super::{Failure, Session, child, children, desc, escape, parse, responses, single, text};
use crate::avatar::Receiver;
use crate::blocking::off_runtime_thread;
use crate::domain::{Addr, Importance};
use crate::domain::{FlagChange, Flags, Folder, FolderRole, is_non_mail};
use crate::imap::IdleOutcome;
use crate::message::{self, Summary};
use crate::query::SearchQuery;
use crate::say::Say;
use crate::store::{NewMessage, Store};
use crate::sync::{FolderSync, SyncOptions};
use crate::{Error, Result};

/// The inbox gets the IMAP name, so code that looks for `INBOX` works for EWS too.
pub const INBOX: &str = "INBOX";
const DELIMITER: &str = "/";
/// New mail gets UIDs counting up from here, older mail (load older, search) counting down.
pub(super) const UID_BASE: u32 = 1 << 31;
/// Items per FindItem page: ids and flags only, so a page is small.
const PAGE: usize = 500;
/// Items per GetItem with headers.
pub(super) const FETCH_BATCH: usize = 50;
/// Message-IDs per FindItem when looking items up by Message-ID.
const FIND_BATCH: usize = 20;
/// Items written to the cache in one commit, as IMAP's fetches are.
const WRITE_BATCH: usize = 200;
/// Folder pages one deep `FindFolder` walk may take. A server that keeps answering
/// `IncludesLastItemInRange="false"` while ignoring `Offset` would spin forever, and
/// there is no read timeout to stop it: this bounds the walk instead. 100 pages of
/// 1000 folders is far past any real mailbox.
pub(super) const FOLDER_PAGES_MAX: usize = 100;

const PR_TRANSPORT_HEADERS: &str = "0x007D";
const PR_MESSAGE_FLAGS: &str = "0x0E07";
const PR_LAST_VERB: &str = "0x1081";
/// `PidTagLastVerbExecutionTime`: when the last verb was done.
const PR_LAST_VERB_TIME: &str = "0x1082";
const PR_FLAG_STATUS: &str = "0x1090";
/// `PR_MESSAGE_SIZE_EXTENDED`: the bytes a folder and its contents take. The mailbox's
/// occupied space is the sum over every folder.
const PR_MESSAGE_SIZE_EXTENDED: &str = "0x0E08";

const MSGFLAG_READ: i64 = 0x1;
const MSGFLAG_UNSENT: i64 = 0x8;
const VERB_REPLIED: i64 = 102;
const VERB_REPLIED_ALL: i64 = 103;
/// `NOTEIVERB_FORWARD` (MS-OXOMSG 2.2.1.4).
const VERB_FORWARDED: i64 = 104;
const FLAG_FLAGGED: i64 = 2;

fn ext(tag: &str, kind: &str) -> String {
    format!(r#"<t:ExtendedFieldURI PropertyTag="{tag}" PropertyType="{kind}"/>"#)
}

fn field(uri: &str) -> String {
    format!(r#"<t:FieldURI FieldURI="{uri}"/>"#)
}

fn item_ids(ids: &[String]) -> String {
    ids.iter()
        .map(|id| format!(r#"<t:ItemId Id="{}"/>"#, escape(id)))
        .collect()
}

pub(super) fn folder_ref(id: &str) -> String {
    format!(r#"<t:FolderId Id="{}"/>"#, escape(id))
}

fn parse_time(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s.trim()).ok().map(|d| d.timestamp())
}

fn iso(t: i64) -> String {
    Utc.timestamp_opt(t, 0)
        .single()
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// Extended MAPI properties of an item by tag number.
fn ext_props(item: Node<'_, '_>) -> HashMap<u32, String> {
    children(item, "ExtendedProperty")
        .filter_map(|p| {
            let tag = child(p, "ExtendedFieldURI")?.attribute("PropertyTag")?;
            let tag = u32::from_str_radix(tag.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()?;
            Some((tag, text(p, "Value").unwrap_or_default().to_owned()))
        })
        .collect()
}

#[allow(
    clippy::expect_used,
    reason = "called only with the `PR_*` constants above; `tags_parse` runs them all"
)]
fn tag(t: &str) -> u32 {
    u32::from_str_radix(t.trim_start_matches("0x"), 16).expect("constant tag")
}

fn flags_of(props: &HashMap<u32, String>) -> Flags {
    let int = |t: &str| props.get(&tag(t)).and_then(|v| v.trim().parse::<i64>().ok());
    let msg = int(PR_MESSAGE_FLAGS).unwrap_or(MSGFLAG_READ);
    Flags {
        seen: msg & MSGFLAG_READ != 0,
        draft: msg & MSGFLAG_UNSENT != 0,
        flagged: int(PR_FLAG_STATUS) == Some(FLAG_FLAGGED),
        answered: matches!(int(PR_LAST_VERB), Some(VERB_REPLIED | VERB_REPLIED_ALL)),
        deleted: false,
        // Exchange keeps the last verb only: a forward after a reply is a forward.
        forwarded: int(PR_LAST_VERB) == Some(VERB_FORWARDED),
        answered_all: int(PR_LAST_VERB) == Some(VERB_REPLIED_ALL),
    }
}

/// The folder's rights for the Exchange flavour, from its `EffectiveRights` element
/// ([MS-OXWSCORE]): a `Folder` in GetFolder carries `Read`, `CreateContents`,
/// `CreateHierarchy`, `Delete` and `Modify` as children. A missing element is unknown.
pub fn effective_rights(folder: Node<'_, '_>) -> Option<crate::acl::Rights> {
    let er = child(folder, "EffectiveRights")?;
    let on = |name: &str| {
        text(er, name)
            .map(|v| v.trim() == "true" || v.trim() == "1")
            .unwrap_or(false)
    };
    Some(crate::acl::Rights::from_effective(
        on("Read"),
        on("CreateContents"),
        on("CreateHierarchy"),
        on("Delete"),
        on("Modify"),
    ))
}

/// A folder's rights from Exchange's `EffectiveRights` ([MS-OXWSCORE]): a GetFolder with
/// the `AllProperties` shape carries them. `None` when the server did not send the element.
pub async fn folder_rights(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
) -> Result<Option<crate::acl::Rights>> {
    let id = folder_id(store, account_id, folder)?;
    let body = format!(
        "<m:GetFolder><m:FolderShape><t:BaseShape>AllProperties</t:BaseShape></m:FolderShape><m:FolderIds>{}</m:FolderIds></m:GetFolder>",
        folder_ref(&id)
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let resp = single(&doc)?;
    let Some(folder_node) = child(resp, "Folders").and_then(|f| f.children().find(Node::is_element)) else {
        return Ok(None);
    };
    Ok(effective_rights(folder_node))
}

/// The categories of an item, from its `Categories` child. Exchange keeps them on the
/// server; Depesha shows them as labels (#42, Exchange frame).
pub fn categories_of(item: Node<'_, '_>) -> Vec<String> {
    child(item, "Categories")
        .map(|c| {
            children(c, "String")
                .filter_map(|s| s.text())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The `Updates` that sets an item's categories to exactly `names`; empty clears them.
pub fn categories_set(names: &[String]) -> String {
    let list: String = names
        .iter()
        .map(|n| format!("<t:String>{}</t:String>", escape(n)))
        .collect();
    format!(
        "<t:SetItemField>{}<t:Item><t:Categories>{list}</t:Categories></t:Item></t:SetItemField>",
        field("item:Categories")
    )
}

/// Item elements of a FindItem/GetItem answer: `Message`, `MeetingRequest`, `PostItem`...
fn items<'a, 'i>(n: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    match child(n, "RootFolder")
        .and_then(|r| child(r, "Items"))
        .or_else(|| child(n, "Items"))
    {
        Some(list) => list.children().filter(Node::is_element).collect(),
        None => Vec::new(),
    }
}

pub(super) fn item_id(item: Node<'_, '_>) -> Option<String> {
    child(item, "ItemId")?.attribute("Id").map(str::to_owned)
}

/// The ChangeKey of an item, as a GetItem answer carries it on its `ItemId`.
pub fn change_key_of(item: Node<'_, '_>) -> Option<String> {
    child(item, "ItemId")?.attribute("ChangeKey").map(str::to_owned)
}

/// An `<t:ItemId>` for an update: with the ChangeKey the read gave, so Exchange refuses
/// the update instead of overwriting a change another client made meanwhile.
pub fn item_ref(id: &str, change_key: Option<&str>) -> String {
    match change_key {
        Some(key) => format!(r#"<t:ItemId Id="{}" ChangeKey="{}"/>"#, escape(id), escape(key)),
        None => format!(r#"<t:ItemId Id="{}"/>"#, escape(id)),
    }
}

/// The `UpdateItem` body of a set of `<t:ItemChange>`s. `conflict` is the
/// `ConflictResolution` ([MS-OXWSCORE]): `AutoResolve` lets the server merge a change
/// made meanwhile, `AlwaysOverwrite` writes over it.
pub fn update_item(changes: &str, conflict: &str) -> String {
    format!(
        r#"<m:UpdateItem MessageDisposition="SaveOnly" ConflictResolution="{conflict}" SuppressReadReceipts="true"><m:ItemChanges>{changes}</m:ItemChanges></m:UpdateItem>"#
    )
}

// Folders

/// A folder as the deep `FindFolder` of [`folder_tree`] lists it.
#[derive(Debug)]
pub struct RawFolder {
    pub id: String,
    /// The EWS id of the folder it is in.
    pub parent: String,
    pub name: String,
    /// The `FolderClass`, such as `IPF.Note`; empty when the server gives none.
    pub class: String,
}

/// The mailbox's mail folders with IMAP-like names, and the EWS id of each.
pub async fn list_folders(s: &mut Session) -> Result<Vec<(Folder, String)>> {
    const WELL_KNOWN: [&str; 7] = [
        "msgfolderroot",
        "inbox",
        "sentitems",
        "drafts",
        "deleteditems",
        "junkemail",
        "outbox",
    ];
    let ids = distinguished(s, &WELL_KNOWN).await?;
    let known: HashMap<&str, String> = ids.iter().map(|(name, id)| (name.as_str(), id.clone())).collect();
    let root = known
        .get("msgfolderroot")
        .cloned()
        .ok_or(Error::Said(Say::EwsNoFolderRoot))?;
    let raw = folder_tree(s, &root).await?;
    let folders = build_folders(&raw, &root, &known);
    require_inbox(&folders)?;
    Ok(folders)
}

/// The EWS ids of the well-known folders `names` by name, read in one `GetFolder`; a name the
/// server does not answer is left out.
pub async fn distinguished(s: &mut Session, names: &[&str]) -> Result<HashMap<String, String>> {
    let body = format!(
        "<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds>{}</m:FolderIds></m:GetFolder>",
        names
            .iter()
            .map(|id| format!(r#"<t:DistinguishedFolderId Id="{}"/>"#, escape(id)))
            .collect::<String>()
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let mut known = HashMap::new();
    for (name, r) in names.iter().zip(responses(&doc)) {
        if let Ok(n) = r
            && let Some(id) = desc(n, "FolderId").and_then(|f| f.attribute("Id"))
        {
            known.insert((*name).to_owned(), id.to_owned());
        }
    }
    Ok(known)
}

/// Every folder at any depth under the folder of EWS id `root`, in the server's order, read page
/// by page up to `FOLDER_PAGES_MAX` pages.
pub async fn folder_tree(s: &mut Session, root: &str) -> Result<Vec<RawFolder>> {
    let mut raw = Vec::new();
    let mut offset = 0;
    for _ in 0..FOLDER_PAGES_MAX {
        let body = find_folder_page(
            &folder_ref(root),
            &format!(
                "{}{}{}",
                field("folder:ParentFolderId"),
                field("folder:DisplayName"),
                field("folder:FolderClass")
            ),
            offset,
        );
        let text_ = s.call(&body).await?;
        let doc = parse(&text_)?;
        let resp = single(&doc)?;
        let Some(root_folder) = child(resp, "RootFolder") else {
            break;
        };
        let before = raw.len();
        // Each kind of folder has an element of its own (`Folder`, `CalendarFolder`,
        // `ContactsFolder`, `SearchFolder`, `TasksFolder`), so any element is a folder.
        if let Some(list) = child(root_folder, "Folders") {
            for f in list.children().filter(Node::is_element) {
                let (Some(id), Some(parent)) = (
                    child(f, "FolderId").and_then(|n| n.attribute("Id")),
                    child(f, "ParentFolderId").and_then(|n| n.attribute("Id")),
                ) else {
                    continue;
                };
                raw.push(RawFolder {
                    id: id.to_owned(),
                    parent: parent.to_owned(),
                    name: text(f, "DisplayName").unwrap_or_default().to_owned(),
                    class: text(f, "FolderClass").unwrap_or_default().to_owned(),
                });
            }
        }
        offset = raw.len();
        if raw.len() == before || !has_next_page(root_folder) {
            break;
        }
    }
    Ok(raw)
}

/// A folder tree without the inbox is a cut answer (the `GetFolder` of the well-known ones
/// lost it): taken for the truth, it would drop the cache of every folder. Every mailbox has
/// an inbox; the error is a transient one, the worker asks again.
fn require_inbox(folders: &[(Folder, String)]) -> Result<()> {
    if folders.iter().any(|(f, _)| f.name == INBOX) {
        Ok(())
    } else {
        Err(Error::Closed)
    }
}

/// Turns the flat EWS list into named folders with roles; non-mail ones are hidden.
fn build_folders(raw: &[RawFolder], root: &str, known: &HashMap<&str, String>) -> Vec<(Folder, String)> {
    let by_id: HashMap<&str, &RawFolder> = raw.iter().map(|f| (f.id.as_str(), f)).collect();
    let inbox = known.get("inbox").map(String::as_str);
    let outbox = known.get("outbox").map(String::as_str);
    let role_of_id = |id: &str| -> Option<FolderRole> {
        let well = known.iter().find(|(_, v)| v.as_str() == id).map(|(k, _)| *k)?;
        Some(match well {
            "inbox" => FolderRole::Inbox,
            "sentitems" => FolderRole::Sent,
            "drafts" => FolderRole::Drafts,
            "deleteditems" => FolderRole::Trash,
            "junkemail" => FolderRole::Junk,
            _ => return None,
        })
    };
    // Ancestors from the folder up to the root, the folder first.
    let chain = |id: &str| -> Option<Vec<&RawFolder>> {
        let mut out = Vec::new();
        let mut cur = id;
        while cur != root {
            let f = by_id.get(cur)?;
            out.push(*f);
            if out.len() > 32 {
                return None;
            }
            cur = &f.parent;
        }
        Some(out)
    };
    let mut folders: Vec<(Folder, String)> = Vec::new();
    for f in raw {
        let Some(chain) = chain(&f.id) else { continue };
        let mut parts: Vec<String> = Vec::new();
        for a in chain.iter().rev() {
            if Some(a.id.as_str()) == inbox {
                parts.clear();
                parts.push(INBOX.to_owned());
            } else {
                // The delimiter cannot appear inside a name.
                parts.push(a.name.replace(DELIMITER, "\u{2215}"));
            }
        }
        let name = parts.join(DELIMITER);
        let not_mail = |a: &RawFolder| {
            (!a.class.is_empty() && !a.class.starts_with("IPF.Note"))
                || Some(a.id.as_str()) == outbox
                || (a.parent == root && role_of_id(&a.id).is_none() && is_non_mail(&a.name))
        };
        let hidden = chain.iter().any(|a| not_mail(a));
        folders.push((
            Folder {
                display_name: name.clone(),
                name,
                delimiter: Some(DELIMITER.into()),
                role: role_of_id(&f.id),
                selectable: true,
                hidden,
            },
            f.id.clone(),
        ));
    }
    // Archive and Snoozed have no well-known id: guess them by name at the top level.
    let mut taken: HashSet<FolderRole> = folders.iter().filter_map(|(f, _)| f.role).collect();
    for (f, _) in &mut folders {
        if f.role.is_none()
            && !f.hidden
            && !f.name.contains(DELIMITER)
            && let Some(role) =
                FolderRole::guess(&f.name).filter(|r| matches!(r, FolderRole::Archive | FolderRole::Snoozed))
            && taken.insert(role)
        {
            f.role = Some(role);
        }
    }
    folders
}

/// The mailbox's occupied space: `PR_MESSAGE_SIZE_EXTENDED` summed over every folder
/// of the store, by one deep `FindFolder` with paging. The walk starts at `root`, not
/// `msgfolderroot`: Recoverable Items and the other NON_IPM subtrees count in the
/// quota too and would be missed under `msgfolderroot`. EWS has no store object, so no
/// limit is read here: only what is used.
///
/// Returns the bytes and how many folders the walk listed, so a caller can tell a real
/// zero (folders seen, none reporting their size) from a walk that found nothing.
pub async fn mailbox_bytes(s: &mut Session) -> Result<(u64, usize)> {
    let mut total = 0u64;
    let mut folders = 0usize;
    let mut offset = 0usize;
    // Bounded like `folder_tree`: a server that ignores `Offset` and keeps saying
    // `IncludesLastItemInRange="false"` would otherwise spin forever (no read timeout).
    for _ in 0..FOLDER_PAGES_MAX {
        let body = find_folder_body(offset);
        let text_ = s.call(&body).await?;
        let doc = parse(&text_)?;
        let resp = single(&doc)?;
        let Some(root_folder) = child(resp, "RootFolder") else {
            break;
        };
        let (bytes, count) = folders_bytes(root_folder);
        total = total.saturating_add(bytes);
        folders += count;
        if count == 0 || !has_next_page(root_folder) {
            break;
        }
        offset += count;
    }
    Ok((total, folders))
}

/// One page of the deep `FindFolder` from `root`: the folder ids and their
/// `PR_MESSAGE_SIZE_EXTENDED`. `root`, not `msgfolderroot`: the NON_IPM subtrees count.
pub(crate) fn find_folder_body(offset: usize) -> String {
    find_folder_page(
        r#"<t:DistinguishedFolderId Id="root"/>"#,
        &ext(PR_MESSAGE_SIZE_EXTENDED, "Long"),
        offset,
    )
}

/// A `FindFolder` page of `additional` properties under `parent`, `1000` folders at
/// `offset`. Shared by the folder list and the occupied-space walk: their shape, paging
/// and exit condition must not drift apart.
fn find_folder_page(parent: &str, additional: &str, offset: usize) -> String {
    format!(
        r#"<m:FindFolder Traversal="Deep"><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{additional}</t:AdditionalProperties></m:FolderShape><m:IndexedPageFolderView MaxEntriesReturned="1000" Offset="{offset}" BasePoint="Beginning"/><m:ParentFolderIds>{parent}</m:ParentFolderIds></m:FindFolder>"#
    )
}

/// Whether a `RootFolder` page has a page after it. `IncludesLastItemInRange` is the
/// answer when present: `"false"`/`"0"` (xs:boolean) mean more, `"true"`/`"1"` mean the
/// end. Without the attribute there is nothing to page on: the walk ends. The caller
/// also stops on an empty page, so a server that says `"false"` forever cannot spin it.
pub(crate) fn has_next_page(root_folder: Node<'_, '_>) -> bool {
    match root_folder.attribute("IncludesLastItemInRange") {
        Some(v) => matches!(v.trim(), "false" | "0"),
        None => false,
    }
}

/// The bytes a page of folders takes and how many folders it listed: the sum of
/// `PR_MESSAGE_SIZE_EXTENDED` over them, a folder without it counting zero.
pub(crate) fn folders_bytes(root_folder: Node<'_, '_>) -> (u64, usize) {
    let Some(list) = child(root_folder, "Folders") else {
        return (0, 0);
    };
    let mut bytes = 0u64;
    let mut count = 0usize;
    for f in list.children().filter(Node::is_element) {
        count += 1;
        bytes = bytes.saturating_add(
            ext_props(f)
                .get(&tag(PR_MESSAGE_SIZE_EXTENDED))
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0),
        );
    }
    (bytes, count)
}

pub async fn sync_folder_list(s: &mut Session, store: &Store, account_id: &str) -> Result<Vec<Folder>> {
    let list = list_folders(s).await?;
    let folders: Vec<Folder> = list.iter().map(|(f, _)| f.clone()).collect();
    store.replace_folders(account_id, &folders)?;
    let ids: Vec<(String, String)> = list.into_iter().map(|(f, id)| (f.name, id)).collect();
    // Folders deleted and created again lose their cache here.
    store.ews_set_folders(account_id, &ids)?;
    Ok(folders)
}

pub(super) fn folder_id(store: &Store, account_id: &str, folder: &str) -> Result<String> {
    store.ews_folder_id(account_id, folder)?.ok_or_else(|| Error::Ews {
        code: "ErrorFolderNotFound".into(),
        message: folder.to_owned(),
        back_off: None,
    })
}

// Items

#[derive(Debug, Clone)]
pub(super) struct Scanned {
    pub(super) id: String,
    pub(super) received: i64,
    pub(super) flags: Flags,
    /// The item's Exchange categories, as the letter's labels (#42): the sync brings them
    /// into the cache, so a category set in Outlook shows up.
    pub(super) categories: Vec<String>,
    /// Exchange's `Importance` of the item (#72): what a search by importance trusts.
    importance: Importance,
    /// False for a calendar item, contact or task that lies among the mail: none of them is
    /// cached, yet they count in the pages.
    pub(super) letter: bool,
}

impl Scanned {
    /// An item without a date is in every window: nothing else would ever bring it.
    pub(super) fn is_since(&self, window: i64) -> bool {
        self.received == 0 || self.received >= window
    }
}

struct Page {
    items: Vec<Scanned>,
    last: bool,
    /// `TotalItemsInView`: the whole folder (or the restricted view), not just this page.
    total: Option<usize>,
}

pub(super) fn scan_shape() -> String {
    format!(
        "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{}{}{}{}{}{}</t:AdditionalProperties></m:ItemShape>",
        field("item:DateTimeReceived"),
        field("item:Categories"),
        field("item:Importance"),
        ext(PR_MESSAGE_FLAGS, "Integer"),
        ext(PR_FLAG_STATUS, "Integer"),
        ext(PR_LAST_VERB, "Integer"),
    )
}

/// Newest first; `restriction` and `query` narrow the list.
async fn find_page(
    s: &mut Session,
    folder_id: &str,
    offset: usize,
    max: usize,
    restriction: Option<&str>,
    query: Option<&str>,
) -> Result<Page> {
    find_page_in(s, &folder_ref(folder_id), offset, max, restriction, query).await
}

/// `folder`: its reference in XML.
async fn find_page_in(
    s: &mut Session,
    folder: &str,
    offset: usize,
    max: usize,
    restriction: Option<&str>,
    query: Option<&str>,
) -> Result<Page> {
    let body = format!(
        r#"<m:FindItem Traversal="Shallow">{}<m:IndexedPageItemView MaxEntriesReturned="{max}" Offset="{offset}" BasePoint="Beginning"/>{}<m:SortOrder><t:FieldOrder Order="Descending">{}</t:FieldOrder></m:SortOrder><m:ParentFolderIds>{}</m:ParentFolderIds>{}</m:FindItem>"#,
        scan_shape(),
        restriction
            .map(|r| format!("<m:Restriction>{r}</m:Restriction>"))
            .unwrap_or_default(),
        field("item:DateTimeReceived"),
        folder,
        query
            .map(|q| format!("<m:QueryString>{}</m:QueryString>", escape(q)))
            .unwrap_or_default(),
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let resp = single(&doc)?;
    // `last` is the same xs:boolean read as the folder walk's (`"false"`/`"0"` mean more).
    let last = child(resp, "RootFolder").is_none_or(|r| !has_next_page(r));
    let total = child(resp, "RootFolder")
        .and_then(|r| r.attribute("TotalItemsInView"))
        .and_then(|v| v.trim().parse().ok());
    let items = items(resp).into_iter().filter_map(scanned).collect();
    Ok(Page { items, last, total })
}

pub(super) fn scanned(it: Node<'_, '_>) -> Option<Scanned> {
    Some(Scanned {
        id: item_id(it)?,
        received: text(it, "DateTimeReceived").and_then(parse_time).unwrap_or(0),
        flags: flags_of(&ext_props(it)),
        categories: categories_of(it),
        importance: text(it, "Importance").map(Importance::from_word).unwrap_or_default(),
        letter: !matches!(
            it.tag_name().name(),
            "CalendarItem" | "Contact" | "DistributionList" | "Task"
        ),
    })
}

/// What a search by importance keeps of a page: only the items whose own `Importance` is
/// High. Words of the query may match others; they are not important (#72).
fn found_by_importance<'a>(items: &'a [Scanned], q: &SearchQuery) -> Vec<&'a Scanned> {
    items
        .iter()
        .filter(|i| !q.flagged || i.flags.flagged)
        .filter(|i| !q.important || i.importance == Importance::High)
        .collect()
}

/// Headers of items for the cache, built from the transport headers when the
/// item has them (received mail) and from its properties otherwise.
struct Fetched {
    id: String,
    received: i64,
    size: u32,
    flags: Flags,
    summary: Summary,
    /// The Exchange categories of the item, as the labels of the letter (#42).
    categories: Vec<String>,
    /// The item's preview text (#177): one line Exchange keeps, no body download.
    preview: String,
    /// The original headers of the letter, as the sender wrote them (0.8.13, ступень 4):
    /// the block `PR_TRANSPORT_MESSAGE_HEADERS` (`0x007D`) up to the body, and only when it
    /// carries a signature. Exchange assembles the letter again from its own store, so the body
    /// it hands over is not the body the sender signed; the headers it keeps aside are.
    headers: Option<String>,
}

/// What a server gave of the items asked for.
#[derive(Default)]
struct Given {
    items: Vec<Fetched>,
    /// Those no longer on the server.
    gone: HashSet<String>,
    /// Set when the server has an item and did not give it.
    refusal: Option<Error>,
}

async fn fetch(s: &mut Session, ids: &[String]) -> Result<Given> {
    let receiver = s.receiver.clone();
    let mut out = Given::default();
    for chunk in ids.chunks(FETCH_BATCH) {
        let props = [
            "item:Subject",
            "item:DateTimeReceived",
            "item:DateTimeSent",
            "item:Size",
            "item:HasAttachments",
            "item:InReplyTo",
            "message:From",
            "message:ToRecipients",
            "message:CcRecipients",
            "message:ReplyTo",
            "message:InternetMessageId",
            "message:References",
            "item:Categories",
            "item:Importance",
            "item:Preview",
        ];
        let body = format!(
            "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{}{}{}{}{}</t:AdditionalProperties></m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>",
            props.iter().map(|p| field(p)).collect::<String>(),
            ext(PR_TRANSPORT_HEADERS, "String"),
            ext(PR_MESSAGE_FLAGS, "Integer"),
            ext(PR_FLAG_STATUS, "Integer"),
            ext(PR_LAST_VERB, "Integer"),
            item_ids(chunk),
        );
        let text_ = s.call(&body).await?;
        let doc = parse(&text_)?;
        let answers = responses(&doc);
        // One answer for each item, in the order asked.
        let in_order = answers.len() == chunk.len();
        for (n, r) in answers.into_iter().enumerate() {
            match r {
                Ok(resp) => out
                    .items
                    .extend(items(resp).into_iter().filter_map(|it| fetched(it, &receiver))),
                Err(Error::Ews { code, .. }) if code == "ErrorItemNotFound" => {
                    out.gone.extend(chunk.get(n).filter(|_| in_order).cloned());
                }
                Err(e) if e.is_transient() => return Err(e),
                Err(e) => out.refusal = Some(e),
            }
        }
    }
    Ok(out)
}

fn fetched(it: Node<'_, '_>, receiver: &Receiver) -> Option<Fetched> {
    let id = item_id(it)?;
    let props = ext_props(it);
    let received = text(it, "DateTimeReceived").and_then(parse_time).unwrap_or(0);
    let transport = props.get(&tag(PR_TRANSPORT_HEADERS)).filter(|h| h.contains(':'));
    let headers = transport.cloned().unwrap_or_else(|| synth_headers(it));
    let original = transport
        .and_then(|h| signature_headers(h, receiver))
        .map(str::to_owned);
    let mut summary = message::parse_summary_for(headers.as_bytes(), receiver);
    // The item knows its attachments better than a header block does.
    summary.has_attachments = text(it, "HasAttachments") == Some("true");
    // Exchange's own word, the only one a sent letter or a draft has (#72); the headers
    // still say it when the item does not.
    if let Some(importance) = text(it, "Importance").map(Importance::from_word)
        && importance != Importance::Normal
    {
        summary.importance = importance;
    }
    if summary.subject.is_empty() {
        summary.subject = text(it, "Subject").unwrap_or_default().to_owned();
    }
    if summary.date.is_none() {
        summary.date = text(it, "DateTimeSent").and_then(parse_time);
    }
    Some(Fetched {
        id,
        received,
        size: text(it, "Size").and_then(|s| s.parse().ok()).unwrap_or(0),
        flags: flags_of(&props),
        categories: categories_of(it),
        summary,
        preview: text(it, "Preview").unwrap_or_default().to_owned(),
        headers: original,
    })
}

fn mailbox(n: Node<'_, '_>) -> Option<Addr> {
    let mb = if n.tag_name().name() == "Mailbox" {
        n
    } else {
        child(n, "Mailbox")?
    };
    let name = text(mb, "Name").map(str::to_owned).filter(|s| !s.is_empty());
    let email = text(mb, "EmailAddress").unwrap_or_default().to_owned();
    if email.is_empty() && name.is_none() {
        return None;
    }
    Some(Addr { name, email })
}

fn mailboxes(it: Node<'_, '_>, name: &str) -> Vec<Addr> {
    child(it, name)
        .map(|list| children(list, "Mailbox").filter_map(mailbox).collect())
        .unwrap_or_default()
}

fn addr_header(a: &Addr) -> String {
    match &a.name {
        Some(n) => format!("\"{}\" <{}>", n.replace(['\\', '"'], ""), a.email),
        None => format!("<{}>", a.email),
    }
}

/// An RFC 5322 header block from item properties, for items without transport
/// headers (sent mail, drafts). UTF-8 as is: the parser accepts it.
fn synth_headers(it: Node<'_, '_>) -> String {
    let mut h = String::new();
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    if let Some(from) = child(it, "From").and_then(mailbox) {
        h.push_str(&format!("From: {}\r\n", addr_header(&from)));
    }
    for (header, field) in [("To", "ToRecipients"), ("Cc", "CcRecipients"), ("Reply-To", "ReplyTo")] {
        let list = mailboxes(it, field);
        if !list.is_empty() {
            h.push_str(&format!(
                "{header}: {}\r\n",
                list.iter().map(addr_header).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    if let Some(s) = text(it, "Subject") {
        h.push_str(&format!("Subject: {}\r\n", one_line(s)));
    }
    if let Some(t) = text(it, "DateTimeSent").and_then(parse_time)
        && let Some(d) = Utc.timestamp_opt(t, 0).single()
    {
        h.push_str(&format!("Date: {}\r\n", d.to_rfc2822()));
    }
    for (header, field) in [
        ("Message-ID", "InternetMessageId"),
        ("In-Reply-To", "InReplyTo"),
        ("References", "References"),
    ] {
        if let Some(v) = text(it, field).filter(|v| !v.trim().is_empty()) {
            h.push_str(&format!("{header}: {}\r\n", one_line(v)));
        }
    }
    h.push_str("\r\n");
    h
}

/// The original headers worth keeping beside a letter of Exchange (0.8.13, ступень 4): the block
/// up to the body, and only when it carries a `DKIM-Signature` — the check of the sender reads
/// nothing else, and the cache has no room for the whole block of every letter. Exchange Online
/// keeps none: its server checks the sender itself and writes its verdict (0.8.13, 2.1 Б).
fn signature_headers<'a>(headers: &'a str, receiver: &Receiver) -> Option<&'a str> {
    if receiver.exchange_online {
        return None;
    }
    // The line some servers put above the block is no header, and a parser ends the block on it:
    // the signature below would be lost with the empty line that follows it.
    let headers = crate::dkim::without_preamble(headers.as_bytes());
    let end = crate::dkim::header_end(headers);
    let block = str::from_utf8(&headers[..end]).ok()?;
    block.to_ascii_lowercase().contains("dkim-signature:").then_some(block)
}

/// The preview texts of the given item ids (#177), Exchange's own `Preview`: the empty
/// string for an item that has none, so the letter leaves the backfill's selection.
pub(crate) async fn previews(s: &mut Session, ids: &[String]) -> Result<Vec<(String, String)>> {
    let given = fetch(s, ids).await?;
    match given.refusal {
        Some(e) => Err(e),
        None => Ok(given.items.into_iter().map(|f| (f.id, f.preview)).collect()),
    }
}

/// An item to cache and the UID it gets.
pub(super) struct Fresh {
    pub(super) id: String,
    pub(super) uid: u32,
    pub(super) received: i64,
}

/// Caches items under the given UIDs. One the server has and does not give is left to
/// `retry_items`.
pub(super) async fn add_items(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    fresh: &[Fresh],
) -> Result<()> {
    let ids: Vec<String> = fresh.iter().map(|f| f.id.clone()).collect();
    let uids: HashMap<&str, u32> = fresh.iter().map(|f| (f.id.as_str(), f.uid)).collect();
    let given = fetch(s, &ids).await?;
    cache_items(store, account_id, folder, &uids, &given.items)?;
    let came: HashSet<&str> = given.items.iter().map(|f| f.id.as_str()).collect();
    let missed: Vec<(u32, &str, i64)> = fresh
        .iter()
        .filter(|f| !came.contains(f.id.as_str()) && !given.gone.contains(&f.id))
        .map(|f| (f.uid, f.id.as_str(), f.received))
        .collect();
    if !missed.is_empty() {
        warn_missed(folder, missed.len(), given.refusal.as_ref());
        store.ews_miss_items(account_id, folder, &missed, Utc::now().timestamp())?;
    }
    Ok(())
}

/// Never the words of the error: they may quote a letter.
fn warn_missed(folder: &str, count: usize, why: Option<&Error>) {
    tracing::warn!(
        folder,
        count,
        kind = why.map(|e| e.kind().as_str()),
        tag = why.map(Error::tag),
        "letters not given by the server"
    );
}

/// Asks again for letters an earlier pass did not get, by their UIDs. Returns those that came.
/// A failure ends only the asking: the pass has read all the rest by now.
pub(super) async fn retry_items(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    due: &[u32],
) -> Result<Vec<u32>> {
    let pairs = store.ews_item_ids_by_uid(account_id, folder, due)?;
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = pairs.iter().map(|(_, id)| id.clone()).collect();
    let uids: HashMap<&str, u32> = pairs.iter().map(|(uid, id)| (id.as_str(), *uid)).collect();
    let given = fetch(s, &ids).await.unwrap_or_else(|e| Given {
        refusal: Some(e),
        ..Default::default()
    });
    cache_items(store, account_id, folder, &uids, &given.items)?;
    let came: HashSet<u32> = given
        .items
        .iter()
        .filter_map(|f| uids.get(f.id.as_str()).copied())
        .collect();
    let mut missed = 0;
    let now = Utc::now().timestamp();
    for (uid, id) in &pairs {
        if came.contains(uid) {
            store.settle_letter(account_id, folder, *uid)?;
        } else if given.gone.contains(id) {
            store.ews_items_remove(account_id, folder, &[*uid])?;
        } else {
            store.miss_letter(account_id, folder, *uid, now)?;
            missed += 1;
        }
    }
    if missed > 0 {
        warn_missed(folder, missed, given.refusal.as_ref());
    }
    Ok(came.into_iter().collect())
}

fn cache_items(
    store: &Store,
    account_id: &str,
    folder: &str,
    uids: &HashMap<&str, u32>,
    fetched: &[Fetched],
) -> Result<()> {
    let items: Vec<_> = fetched
        .iter()
        .filter_map(|f| {
            let &uid = uids.get(f.id.as_str())?;
            let msg = NewMessage {
                uid,
                summary: &f.summary,
                fallback_date: f.received,
                size: f.size,
                flags: f.flags,
                // Exchange categories are the letter's labels; their names are the keywords.
                keywords: f.categories.clone(),
            };
            Some((msg, f.id.as_str(), f.received, f.preview.as_str(), f.headers.as_deref()))
        })
        .collect();
    // A commit per batch, not per item; batches keep the cache free for the window between.
    insert_batches(store, account_id, folder, &items)?;
    // The list's preview (#177): Exchange's own `Preview` needs no body download. The
    // ids come back by UID; a letter already cached keeps its text unless it is empty.
    // The list's preview (#177): Exchange's own `Preview`, empty for an item that has
    // none — the empty text says so, and the backfill leaves the letter alone.
    let previews: Vec<(u32, String)> = items
        .iter()
        .map(|(msg, _, _, preview, _)| (msg.uid, crate::snippet::normalize(preview)))
        .collect();
    if !previews.is_empty() {
        let uids: Vec<u32> = previews.iter().map(|(uid, _)| *uid).collect();
        let by_uid: HashMap<u32, i64> = store.ids_of_uids(account_id, folder, &uids)?.into_iter().collect();
        let texts: Vec<(i64, String)> = previews
            .iter()
            .filter_map(|(uid, text)| by_uid.get(uid).map(|id| (*id, text.clone())))
            .collect();
        off_runtime_thread(|| store.save_snippets(&texts))?;
        // The original headers of the letters (0.8.13, ступень 4): kept beside the letters
        // they belong to, for the check of the signature over them.
        let headers: Vec<(i64, &str)> = items
            .iter()
            .filter_map(|(msg, _, _, _, headers)| {
                let headers = (*headers)?;
                let id = by_uid.get(&msg.uid)?;
                Some((*id, headers))
            })
            .collect();
        if !headers.is_empty() {
            off_runtime_thread(|| store.save_ews_headers_batch(&headers))?;
        }
    }
    Ok(())
}

/// Writes items in batches of `WRITE_BATCH`, each one off the runtime's worker thread.
fn insert_batches(
    store: &Store,
    account_id: &str,
    folder: &str,
    items: &[(NewMessage<'_>, &str, i64, &str, Option<&str>)],
) -> Result<()> {
    for batch in items.chunks(WRITE_BATCH) {
        off_runtime_thread(|| store.ews_insert_items(account_id, folder, batch))?;
    }
    Ok(())
}

/// UIDs for items found outside the synced window: below every UID in use.
fn low_uids(store: &Store, account_id: &str, folder: &str, found: &[&Scanned]) -> Result<(Vec<Fresh>, Vec<u32>)> {
    let mut next = store
        .ews_min_uid(account_id, folder)?
        .unwrap_or(UID_BASE)
        .saturating_sub(1);
    let mut fresh = Vec::new();
    let mut all = Vec::with_capacity(found.len());
    for i in found {
        match store.ews_uid_of(account_id, folder, &i.id)? {
            Some(uid) => all.push(uid),
            None => {
                fresh.push(Fresh {
                    id: i.id.clone(),
                    uid: next,
                    received: i.received,
                });
                all.push(next);
                next = next.saturating_sub(1);
            }
        }
    }
    Ok((fresh, all))
}

/// The last UID given to new mail. `folder_state` has the one of the last finished pass; a pass
/// broken off may have cached letters above it.
pub(super) fn last_uid(store: &Store, account_id: &str, folder: &str) -> Result<u32> {
    let (_, finished) = store.folder_state(account_id, folder)?;
    Ok(store.ews_max_uid(account_id, folder)?.max(finished).max(UID_BASE - 1))
}

/// Caches items new to the folder, the oldest under the lowest UID.
pub(super) async fn add_new(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    mut new: Vec<&Scanned>,
) -> Result<()> {
    if new.is_empty() {
        return Ok(());
    }
    // A letter that arrives while the folder is listed shows an item on two pages.
    let mut ids = HashSet::new();
    new.retain(|i| ids.insert(i.id.as_str()));
    new.sort_by_key(|i| i.received);
    let last = last_uid(store, account_id, folder)?;
    let fresh: Vec<Fresh> = (last + 1..)
        .zip(new)
        .map(|(uid, i)| Fresh {
            id: i.id.clone(),
            uid,
            received: i.received,
        })
        .collect();
    add_items(s, store, account_id, folder, &fresh).await
}

/// Brings the cached window of a folder in line with the server by listing it: new items,
/// changed flags, deleted items. The first sync takes the newest `initial_limit`. Returns
/// whether the pages surely made one list, with no item between them.
pub(super) async fn list_folder(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    opts: SyncOptions,
    report: &mut FolderSync,
) -> Result<bool> {
    let fid = folder_id(store, account_id, folder)?;
    let window = store.ews_window(account_id, folder)?;
    let mapped = store.ews_items(account_id, folder)?;
    let known: HashMap<&str, u32> = mapped.iter().map(|(uid, id, _)| (id.as_str(), *uid)).collect();

    let mut seen: Vec<Scanned> = Vec::new();
    let mut complete = false;
    let mut joined = true;
    let mut offset = 0;
    loop {
        let mut page = find_page(s, &fid, offset, PAGE, None, None).await?;
        let n = page.items.len();
        // A page begins with the last item of the one before: an item deleted meanwhile moves
        // the rest up, and one may slip between two pages.
        if let (Some(last), Some(first)) = (seen.last(), page.items.first()) {
            if first.id == last.id {
                page.items.remove(0);
            } else if !seen.iter().any(|i| i.id == first.id) {
                joined = false;
            }
        }
        seen.extend(page.items);
        offset += if n > 1 { n - 1 } else { n };
        let oldest = oldest(&seen);
        if page.last || n == 0 {
            complete = true;
            break;
        }
        if window < 0 && seen.len() >= opts.initial_limit {
            break;
        }
        if window >= 0 && oldest.is_some_and(|o| o < window) {
            break;
        }
    }
    if window < 0 && seen.len() > opts.initial_limit {
        seen.truncate(opts.initial_limit);
        complete = false;
    }
    let new_window = if complete {
        0
    } else if window < 0 {
        oldest(&seen).unwrap_or(0)
    } else {
        window
    };
    // After the window is set: pages, limit and dates count every item, the cache holds letters.
    seen.retain(|i| i.letter);

    let cached: Vec<(u32, &Scanned)> = seen
        .iter()
        .filter_map(|i| known.get(i.id.as_str()).map(|uid| (*uid, i)))
        .collect();
    update_items(store, account_id, folder, &cached, report)?;

    let seen_ids: HashSet<&str> = seen.iter().map(|i| i.id.as_str()).collect();
    // One that slipped between the pages would lose its body and come back as a new letter.
    if joined {
        let gone: Vec<u32> = mapped
            .iter()
            .filter(|(_, id, received)| *received >= new_window && !seen_ids.contains(id.as_str()))
            .map(|(uid, _, _)| *uid)
            .collect();
        remove_items(store, account_id, folder, &gone, report)?;
    }

    let new = seen
        .iter()
        .filter(|i| i.is_since(new_window) && !known.contains_key(i.id.as_str()))
        .collect();
    add_new(s, store, account_id, folder, new).await?;
    store.ews_set_window(account_id, folder, new_window)?;
    Ok(joined)
}

/// The date of the last item that has one, of a list sorted by it.
fn oldest(items: &[Scanned]) -> Option<i64> {
    items.iter().rev().map(|i| i.received).find(|received| *received != 0)
}

/// Flags and categories of cached items, by their UIDs.
pub(super) fn update_items(
    store: &Store,
    account_id: &str,
    folder: &str,
    cached: &[(u32, &Scanned)],
    report: &mut FolderSync,
) -> Result<()> {
    let flags: Vec<(u32, Flags)> = cached.iter().map(|(uid, i)| (*uid, i.flags)).collect();
    report.updated += off_runtime_thread(|| store.update_flags(account_id, folder, &flags))?;
    let keywords: Vec<(u32, Vec<String>)> = cached.iter().map(|(uid, i)| (*uid, i.categories.clone())).collect();
    store.update_keywords(account_id, folder, &keywords)?;
    Ok(())
}

pub(super) fn remove_items(
    store: &Store,
    account_id: &str,
    folder: &str,
    gone: &[u32],
    report: &mut FolderSync,
) -> Result<()> {
    report.removed += off_runtime_thread(|| store.remove_uids(account_id, folder, gone))?;
    store.ews_items_remove(account_id, folder, gone)
}

// The server has taken the letters out of the folder, and the next sync may not say so: Exchange
// never names an item that came and went after the state the sync counts from.
fn forget_taken(store: &Store, account_id: &str, folder: &str, uids: &[u32]) -> Result<()> {
    remove_items(store, account_id, folder, uids, &mut FolderSync::default())
}

/// Extends the window `count` items into the past; returns how many it grew by.
pub async fn load_older(s: &mut Session, store: &Store, account_id: &str, folder: &str, count: usize) -> Result<usize> {
    let window = store.ews_window(account_id, folder)?;
    if window <= 0 {
        return Ok(0);
    }
    let fid = folder_id(store, account_id, folder)?;
    let restriction = format!(
        r#"<t:IsLessThan>{}<t:FieldURIOrConstant><t:Constant Value="{}"/></t:FieldURIOrConstant></t:IsLessThan>"#,
        field("item:DateTimeReceived"),
        iso(window)
    );
    let page = find_page(s, &fid, 0, count, Some(&restriction), None).await?;
    let letters: Vec<&Scanned> = page.items.iter().filter(|i| i.letter).collect();
    let (fresh, _) = low_uids(store, account_id, folder, &letters)?;
    add_items(s, store, account_id, folder, &fresh).await?;
    let new_window = if page.last {
        0
    } else {
        page.items.last().map(|i| i.received).unwrap_or(0)
    };
    store.ews_grow_window(account_id, folder, new_window)?;
    Ok(page.items.len())
}

/// The raw message (MIME) of a cached item.
pub async fn fetch_raw(s: &mut Session, store: &Store, account_id: &str, folder: &str, uid: u32) -> Result<Vec<u8>> {
    let id = store
        .ews_item_ids(account_id, folder, &[uid])?
        .pop()
        .ok_or(Error::NotFound)?;
    let in_drafts = store.folder_by_role(account_id, FolderRole::Drafts)?.as_deref() == Some(folder);
    let hidden = if in_drafts {
        format!(
            "<t:AdditionalProperties>{}</t:AdditionalProperties>",
            field("message:BccRecipients")
        )
    } else {
        String::new()
    };
    let body = format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:IncludeMimeContent>true</t:IncludeMimeContent>{hidden}</m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>",
        item_ids(&[id])
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let resp = single(&doc).map_err(|e| match e {
        Error::Ews { code, .. } if code == "ErrorItemNotFound" => Error::NotFound,
        e => e,
    })?;
    let mime = desc(resp, "MimeContent")
        .and_then(|n| n.text())
        .ok_or(Error::NotFound)?;
    let clean: String = mime.chars().filter(|c| !c.is_whitespace()).collect();
    let raw = BASE64.decode(clean).map_err(|_| Error::Parse)?;
    if !in_drafts || !message::bcc(&raw).is_empty() {
        return Ok(raw);
    }
    let hidden = items(resp).first().map(|it| mailboxes(*it, "BccRecipients"));
    Ok(with_bcc(raw, &hidden.unwrap_or_default()))
}

fn with_bcc(mut raw: Vec<u8>, hidden: &[Addr]) -> Vec<u8> {
    // A name Exchange has not resolved has no address.
    let list: Vec<String> = hidden
        .iter()
        .filter(|a| a.email.contains('@'))
        .map(addr_header)
        .collect();
    if !list.is_empty() {
        let value = list.join(", ").replace(['\r', '\n'], " ");
        raw.splice(0..0, format!("Bcc: {value}\r\n").into_bytes());
    }
    raw
}

fn without_bcc(raw: &[u8]) -> Vec<u8> {
    let (headers, body) = raw.split_at(crate::dkim::header_end(raw));
    let mut out = Vec::with_capacity(raw.len());
    let mut hidden = false;
    for line in headers.split_inclusive(|&b| b == b'\n') {
        if !line.starts_with(b" ") && !line.starts_with(b"\t") {
            hidden = line.get(..4).is_some_and(|name| name.eq_ignore_ascii_case(b"bcc:"));
        }
        if !hidden {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(body);
    out
}

fn bcc_recipients(hidden: &[Addr]) -> String {
    if hidden.is_empty() {
        return String::new();
    }
    let list: String = hidden
        .iter()
        .map(|a| {
            let name = a.name.as_deref().map(|n| format!("<t:Name>{}</t:Name>", escape(n)));
            format!(
                "<t:Mailbox>{}<t:EmailAddress>{}</t:EmailAddress></t:Mailbox>",
                name.unwrap_or_default(),
                escape(&a.email)
            )
        })
        .collect();
    format!("<t:BccRecipients>{list}</t:BccRecipients>")
}

pub async fn set_flag(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    uids: &[u32],
    change: FlagChange,
) -> Result<()> {
    let ids = store.ews_item_ids(account_id, folder, uids)?;
    update_flag(s, &ids, change).await
}

/// The `Updates` of an item for a flag change; a verb is written with the time it was done.
fn update_of(change: FlagChange, now: i64) -> String {
    let verb = |v: i64| {
        format!(
            "<t:SetItemField>{e}<t:Message><t:ExtendedProperty>{e}<t:Value>{v}</t:Value></t:ExtendedProperty></t:Message></t:SetItemField>\
             <t:SetItemField>{t}<t:Message><t:ExtendedProperty>{t}<t:Value>{at}</t:Value></t:ExtendedProperty></t:Message></t:SetItemField>",
            e = ext(PR_LAST_VERB, "Integer"),
            t = ext(PR_LAST_VERB_TIME, "SystemTime"),
            at = iso(now)
        )
    };
    match change {
        FlagChange::Seen(v) => format!(
            "<t:SetItemField>{}<t:Message><t:IsRead>{v}</t:IsRead></t:Message></t:SetItemField>",
            field("message:IsRead")
        ),
        FlagChange::Flagged(v) => format!(
            "<t:SetItemField>{}<t:Message><t:Flag><t:FlagStatus>{}</t:FlagStatus></t:Flag></t:Message></t:SetItemField>",
            field("item:Flag"),
            if v { "Flagged" } else { "NotFlagged" }
        ),
        FlagChange::Answered(true) => verb(VERB_REPLIED),
        FlagChange::AnsweredAll(true) => verb(VERB_REPLIED_ALL),
        FlagChange::Forwarded(true) => verb(VERB_FORWARDED),
        FlagChange::Answered(false) | FlagChange::AnsweredAll(false) | FlagChange::Forwarded(false) => {
            format!(
                "<t:DeleteItemField>{}</t:DeleteItemField>",
                ext(PR_LAST_VERB, "Integer")
            )
        }
    }
}

async fn update_flag(s: &mut Session, ids: &[String], change: FlagChange) -> Result<()> {
    let update = update_of(change, Utc::now().timestamp());
    for chunk in ids.chunks(100) {
        let changes: String = chunk
            .iter()
            .map(|id| {
                format!(
                    r#"<t:ItemChange><t:ItemId Id="{}"/><t:Updates>{update}</t:Updates></t:ItemChange>"#,
                    escape(id)
                )
            })
            .collect();
        let body = format!(
            r#"<m:UpdateItem MessageDisposition="SaveOnly" ConflictResolution="AlwaysOverwrite" SuppressReadReceipts="true"><m:ItemChanges>{changes}</m:ItemChanges></m:UpdateItem>"#
        );
        let text_ = s.call(&body).await?;
        check_all(&text_)?;
    }
    Ok(())
}

/// Puts labels on items and takes them off, by their category names. Exchange always
/// keeps categories on the server; Depesha sends the category of the same name. Both
/// directions read the item's list and write it back changed: Exchange 2019 rejects an
/// `AppendToItemField` on `Categories` with `ErrorInvalidRequest`. Returns the letters that
/// had an Exchange id; the caller updates the cache for those only.
pub async fn set_labels(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    uids: &[u32],
    add: &[crate::acl::Label],
    remove: &[crate::acl::Label],
) -> Result<Vec<u32>> {
    let pairs = store.ews_item_ids_by_uid(account_id, folder, uids)?;
    let ids: Vec<String> = pairs.iter().map(|(_, id)| id.clone()).collect();
    // A letter that has not reached the sync has no Exchange id yet, and an `UpdateItem`
    // with no `ItemChange` is rejected by Exchange: nothing to send is not an error.
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if !add.is_empty() {
        let names: Vec<String> = add.iter().map(|l| l.name.clone()).collect();
        add_categories(s, &ids, &names).await?;
    }
    if !remove.is_empty() {
        let drop: HashSet<&str> = remove.iter().map(|l| l.name.as_str()).collect();
        remove_categories(s, &ids, &drop).await?;
    }
    Ok(pairs.into_iter().map(|(uid, _)| uid).collect())
}

/// The item's categories with `add` appended, in the item's order. Exchange compares
/// names without case, so a name already there is not written twice.
pub(crate) fn merge_categories(current: &[String], add: &[String]) -> Vec<String> {
    let mut out = current.to_vec();
    for name in add {
        let name = name.trim();
        if name.is_empty() || out.iter().any(|c| same_category(c, name)) {
            continue;
        }
        out.push(name.to_owned());
    }
    out
}

/// Adds the categories `add` to `ids` by rewriting each item's whole list. The item is
/// updated by the ChangeKey of the read, and a conflict is retried once on a fresh read.
async fn add_categories(s: &mut Session, ids: &[String], add: &[String]) -> Result<()> {
    for chunk in ids.chunks(50) {
        for attempt in 0..2 {
            let current = read_categories(s, chunk).await?;
            let changes: String = current
                .iter()
                .filter_map(|(id, key, cats)| {
                    let merged = merge_categories(cats, add);
                    if merged.len() == cats.len() {
                        return None;
                    }
                    let update = categories_set(&merged);
                    Some(format!(
                        "<t:ItemChange>{}<t:Updates>{update}</t:Updates></t:ItemChange>",
                        item_ref(id, key.as_deref())
                    ))
                })
                .collect();
            if changes.is_empty() {
                break;
            }
            let body = update_item(&changes, "AutoResolve");
            let text_ = s.call(&body).await?;
            match check_all(&text_) {
                Ok(()) => break,
                Err(e) if attempt == 0 && e.is_conflict() => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Rewrites the categories of `ids` without the ones in `drop`. The item is updated by the
/// ChangeKey of the read, and a conflict is retried once on a fresh read rather than
/// overwriting a category another client added meanwhile.
async fn remove_categories(s: &mut Session, ids: &[String], drop: &HashSet<&str>) -> Result<()> {
    for chunk in ids.chunks(50) {
        for attempt in 0..2 {
            let current = read_categories(s, chunk).await?;
            let changes: String = current
                .iter()
                .filter_map(|(id, key, cats)| {
                    let left: Vec<String> = cats
                        .iter()
                        .filter(|c| !drop.iter().any(|d| same_category(d, c)))
                        .cloned()
                        .collect();
                    if left.len() == cats.len() {
                        return None;
                    }
                    let update = categories_set(&left);
                    Some(format!(
                        "<t:ItemChange>{}<t:Updates>{update}</t:Updates></t:ItemChange>",
                        item_ref(id, key.as_deref())
                    ))
                })
                .collect();
            if changes.is_empty() {
                break;
            }
            let body = update_item(&changes, "AutoResolve");
            let text_ = s.call(&body).await?;
            match check_all(&text_) {
                Ok(()) => break,
                Err(e) if attempt == 0 && e.is_conflict() => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// The restriction that finds the items carrying a category, for the strip of a label
/// (#42, frame 4Б). `Contains` on `item:Categories`, case-insensitive.
fn contains_category(name: &str) -> String {
    format!(
        r#"<t:Contains ContainmentMode="Substring" ContainmentComparison="IgnoreCase">{}<t:Constant Value="{}"/></t:Contains>"#,
        field("item:Categories"),
        escape(name)
    )
}

/// Exchange compares category names without case: `Счета` and `счета` are one category.
fn same_category(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The ids of the items in `fid` that carry a category, over all pages, read before
/// anything is removed or rewritten (paging after a change would shift the pages).
/// Bounded by `FOLDER_PAGES_MAX`, and it stops when a page brings no id not seen already:
/// a server that ignores `Offset` and keeps saying "more" must not spin forever.
async fn category_ids(s: &mut Session, fid: &str, restriction: &str) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut offset = 0;
    for _ in 0..FOLDER_PAGES_MAX {
        let page = find_page(s, fid, offset, 300, Some(restriction), None).await?;
        let fresh: Vec<String> = page
            .items
            .iter()
            .map(|i| i.id.clone())
            .filter(|id| seen.insert(id.clone()))
            .collect();
        let none_new = fresh.is_empty();
        ids.extend(fresh);
        if page.last || none_new {
            break;
        }
        offset += page.items.len();
    }
    Ok(ids)
}

/// Drops a category from every item of the account that carries it (#42, frame 4Б): each
/// folder is searched by the category and the found items get it removed. Returns how many
/// items were changed.
pub async fn strip_category(s: &mut Session, store: &Store, account_id: &str, name: &str) -> Result<usize> {
    let folders: Vec<String> = store
        .folders(Some(account_id))?
        .into_iter()
        .filter(|f| f.folder.selectable)
        .map(|f| f.folder.name)
        .collect();
    let mut total = 0;
    for folder in &folders {
        total += strip_category_in(s, store, account_id, folder, name).await?;
    }
    Ok(total)
}

/// Drops a category in one folder (#42, frame 4Б): the folder is searched by the category
/// and the found items get it removed. Returns how many items were changed. The folder
/// loop is the caller's, so a long walk is not one queue item.
pub async fn strip_category_in(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    name: &str,
) -> Result<usize> {
    let Some(fid) = store.ews_folder_id(account_id, folder)? else {
        return Ok(0);
    };
    let restriction = contains_category(name);
    let ids = category_ids(s, &fid, &restriction).await?;
    if ids.is_empty() {
        return Ok(0);
    }
    remove_categories(s, &ids, &HashSet::from([name])).await?;
    Ok(ids.len())
}

/// Renames a category on every item of the account that carries it (#42, frame 7): each
/// folder is searched by the old name, and the found items get the new one instead. The
/// name is the category, so this is what "rename" means on Exchange. Returns how many
/// items were changed.
pub async fn rename_category(s: &mut Session, store: &Store, account_id: &str, from: &str, to: &str) -> Result<usize> {
    let folders: Vec<String> = store
        .folders(Some(account_id))?
        .into_iter()
        .filter(|f| f.folder.selectable)
        .map(|f| f.folder.name)
        .collect();
    let restriction = contains_category(from);
    let mut total = 0;
    for folder in &folders {
        let Some(fid) = store.ews_folder_id(account_id, folder)? else {
            continue;
        };
        let ids = category_ids(s, &fid, &restriction).await?;
        if ids.is_empty() {
            continue;
        }
        for chunk in ids.chunks(50) {
            // A conflict (the item changed since it was read) is retried once on a fresh
            // read, as `remove_categories` does, rather than overwriting what another
            // client wrote meanwhile.
            for attempt in 0..2 {
                let current = read_categories(s, chunk).await?;
                let changes: String = current
                    .iter()
                    .filter_map(|(id, key, cats)| {
                        if !cats.iter().any(|c| same_category(c, from)) {
                            return None;
                        }
                        let mut next: Vec<String> = Vec::new();
                        for c in cats {
                            let name = if same_category(c, from) { to } else { c.as_str() };
                            if !next.iter().any(|n| n == name) {
                                next.push(name.to_owned());
                            }
                        }
                        let update = categories_set(&next);
                        Some(format!(
                            "<t:ItemChange>{}<t:Updates>{update}</t:Updates></t:ItemChange>",
                            item_ref(id, key.as_deref())
                        ))
                    })
                    .collect();
                if changes.is_empty() {
                    break;
                }
                let body = update_item(&changes, "AutoResolve");
                let text_ = s.call(&body).await?;
                match check_all(&text_) {
                    Ok(()) => break,
                    Err(e) if attempt == 0 && e.is_conflict() => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        total += ids.len();
    }
    Ok(total)
}

/// The categories of items, by their ids, in one GetItem, each with its ChangeKey.
async fn read_categories(s: &mut Session, ids: &[String]) -> Result<Vec<(String, Option<String>, Vec<String>)>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let body = format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{}</t:AdditionalProperties></m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>",
        field("item:Categories"),
        item_ids(ids)
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let mut out = Vec::new();
    for r in responses(&doc) {
        match r {
            Ok(resp) => {
                for it in items(resp) {
                    if let Some(id) = item_id(it) {
                        out.push((id, change_key_of(it), categories_of(it)));
                    }
                }
            }
            // A letter expunged between the list and the read has nothing to change; any
            // other refusal (no rights, a bad id) must not look like "nothing to do", or the
            // label would be shown here and lost at the next sync.
            Err(Error::Ews { code, .. }) if code == "ErrorItemNotFound" => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Fails on the first error other than a vanished item.
fn check_all(text_: &str) -> Result<()> {
    let doc = parse(text_)?;
    for r in responses(&doc) {
        match r {
            Ok(_) => {}
            Err(Error::Ews { code, .. }) if code == "ErrorItemNotFound" => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Moves items; returns the ids they got in the target folder.
async fn move_ids(s: &mut Session, ids: &[String], to_id: &str) -> Result<Vec<String>> {
    let mut moved = Vec::new();
    for chunk in ids.chunks(100) {
        let body = format!(
            "<m:MoveItem><m:ToFolderId>{}</m:ToFolderId><m:ItemIds>{}</m:ItemIds></m:MoveItem>",
            folder_ref(to_id),
            item_ids(chunk)
        );
        let text_ = s.call(&body).await?;
        let doc = parse(&text_)?;
        for r in responses(&doc) {
            match r {
                Ok(n) => moved.extend(items(n).into_iter().filter_map(item_id)),
                Err(Error::Ews { code, .. }) if code == "ErrorItemNotFound" => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(moved)
}

pub async fn move_messages(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    from: &str,
    uids: &[u32],
    to: &str,
) -> Result<()> {
    let ids = store.ews_item_ids(account_id, from, uids)?;
    let to_id = folder_id(store, account_id, to)?;
    move_ids(s, &ids, &to_id).await?;
    forget_taken(store, account_id, from, uids)
}

/// Deletes for good, as Outlook does from Deleted Items (recoverable by the admin).
pub async fn delete_permanently(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    uids: &[u32],
) -> Result<()> {
    let ids = store.ews_item_ids(account_id, folder, uids)?;
    delete_item_ids(s, &ids).await?;
    forget_taken(store, account_id, folder, uids)
}

/// How many items the folder holds on the server.
pub async fn folder_total(s: &mut Session, store: &Store, account_id: &str, folder: &str) -> Result<usize> {
    let fid = folder_id(store, account_id, folder)?;
    let page = find_page(s, &fid, 0, 1, None, None).await?;
    Ok(page.total.unwrap_or(page.items.len()))
}

/// Every item id of the folder, asked of the server: the cache holds only a window of it.
pub async fn folder_item_ids(s: &mut Session, store: &Store, account_id: &str, folder: &str) -> Result<Vec<String>> {
    let fid = folder_id(store, account_id, folder)?;
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    // Bounded like the folder walk (and as long as the folder says it is): a server that
    // ignores `Offset` must not spin it forever, a folder of many pages must not be cut short.
    let mut pages = FOLDER_PAGES_MAX;
    let mut n = 0;
    while n < pages {
        n += 1;
        let page = find_page(s, &fid, ids.len(), 500, None, None).await?;
        if let Some(total) = page.total {
            pages = pages.max(total.div_ceil(500) + 1);
        }
        let empty = page.items.is_empty();
        let last = page.last;
        let before = ids.len();
        for item in page.items {
            if seen.insert(item.id.clone()) {
                ids.push(item.id);
            }
        }
        if last || empty || ids.len() == before {
            break;
        }
    }
    Ok(ids)
}

/// Deletes the items for good (as `delete_permanently` does); one that is gone already is no
/// error, so a run that is repeated from its snapshot goes on where it stopped.
pub async fn delete_item_ids(s: &mut Session, ids: &[String]) -> Result<()> {
    for chunk in ids.chunks(100) {
        // Without the last two attributes Exchange refuses a meeting and a task; a letter needs neither.
        let body = format!(
            r#"<m:DeleteItem DeleteType="SoftDelete" SendMeetingCancellations="SendToNone" AffectedTaskOccurrences="AllOccurrences"><m:ItemIds>{}</m:ItemIds></m:DeleteItem>"#,
            item_ids(chunk)
        );
        let text_ = s.call(&body).await?;
        check_all(&text_)?;
    }
    Ok(())
}

/// Moves one batch of items (as `folder_item_ids` named them) into `to`.
pub async fn move_item_ids(s: &mut Session, store: &Store, account_id: &str, ids: &[String], to: &str) -> Result<()> {
    let to_id = folder_id(store, account_id, to)?;
    move_ids(s, ids, &to_id).await?;
    Ok(())
}

/// Ids of items with these Message-IDs in the folder: the cached ones come from the local
/// cache, the rest are found on the server. The server is asked once per batch of
/// Message-IDs with an `Or` restriction, not once per message.
async fn find_by_message_ids(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    folder_id: &str,
    message_ids: &[String],
) -> Result<Vec<String>> {
    if message_ids.is_empty() {
        return Ok(Vec::new());
    }
    let bare: Vec<String> = message_ids
        .iter()
        .map(|m| m.trim().trim_matches(['<', '>']).to_owned())
        .collect();
    // The cache knows the item id of mail already synced: ask the server only for the rest.
    let cached = store.ews_item_ids_by_message_id(account_id, folder, &bare)?;
    let known: HashSet<String> = cached.iter().map(|(mid, _)| mid.clone()).collect();
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (_, id) in cached {
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    let missing: Vec<&String> = bare.iter().filter(|m| !known.contains(*m)).collect();
    for chunk in missing.chunks(FIND_BATCH) {
        let Some(restriction) = with_message_ids(chunk) else {
            continue;
        };
        let page = find_page(s, folder_id, 0, 50, Some(&restriction), None).await?;
        for it in page.items.into_iter().filter(|i| i.letter) {
            if seen.insert(it.id.clone()) {
                ids.push(it.id);
            }
        }
    }
    Ok(ids)
}

/// `Or` over `message:InternetMessageId` equalities. Exchange keeps the angle brackets; both
/// spellings of a bare Message-ID match.
fn with_message_ids(bare: &[impl std::fmt::Display]) -> Option<String> {
    let mut values = bare.iter().flat_map(|m| [format!("<{m}>"), m.to_string()]);
    let first = eq_message_id(&values.next()?);
    Some(values.fold(first, |acc, v| format!("<t:Or>{}{acc}</t:Or>", eq_message_id(&v))))
}

fn eq_message_id(value: &str) -> String {
    format!(
        r#"<t:IsEqualTo>{}<t:FieldURIOrConstant><t:Constant Value="{}"/></t:FieldURIOrConstant></t:IsEqualTo>"#,
        field("message:InternetMessageId"),
        escape(value)
    )
}

/// Puts a message into a folder unless one with the same Message-ID is there. The hidden
/// recipients of a draft travel outside the MIME, as in `send`.
pub async fn append_unless_exists(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    raw: &[u8],
    flags: &str,
    message_id: Option<&str>,
) -> Result<()> {
    let fid = folder_id(store, account_id, folder)?;
    if let Some(mid) = message_id
        && !find_by_message_ids(s, store, account_id, folder, &fid, &[mid.to_owned()])
            .await?
            .is_empty()
    {
        return Ok(());
    }
    let seen = flags.contains("\\Seen");
    let is_draft = flags.contains("\\Draft");
    let msg_flags = if is_draft { MSGFLAG_UNSENT } else { 0 } | if seen { MSGFLAG_READ } else { 0 };
    let hidden = if is_draft { message::bcc(raw) } else { Vec::new() };
    let mime = if hidden.is_empty() {
        raw.into()
    } else {
        without_bcc(raw)
    };
    let body = format!(
        r#"<m:CreateItem MessageDisposition="SaveOnly"><m:SavedItemFolderId>{}</m:SavedItemFolderId><m:Items><t:Message><t:MimeContent CharacterSet="UTF-8">{}</t:MimeContent><t:ExtendedProperty>{}<t:Value>{msg_flags}</t:Value></t:ExtendedProperty>{}<t:IsRead>{seen}</t:IsRead></t:Message></m:Items></m:CreateItem>"#,
        folder_ref(&fid),
        BASE64.encode(mime),
        ext(PR_MESSAGE_FLAGS, "Integer"),
        bcc_recipients(&hidden),
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    single(&doc)?;
    Ok(())
}

/// Moves messages found by Message-ID; `unseen` marks them unread there. Returns how many moved.
pub async fn move_by_message_id(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    from: &str,
    message_ids: &[String],
    to: &str,
    unseen: bool,
) -> Result<usize> {
    let from_id = folder_id(store, account_id, from)?;
    let to_id = folder_id(store, account_id, to)?;
    // One FindItem per batch of Message-IDs, and the cache first: not a request per letter.
    let ids = find_by_message_ids(s, store, account_id, from, &from_id, message_ids).await?;
    let moved = if from_id == to_id {
        ids.clone()
    } else {
        move_ids(s, &ids, &to_id).await?
    };
    if unseen && !moved.is_empty() {
        update_flag(s, &moved, FlagChange::Seen(false)).await?;
    }
    // Last: run again after a failure, the move counts its letters by the cache.
    if from_id != to_id {
        let taken: Vec<&str> = ids.iter().map(String::as_str).collect();
        let taken: Vec<u32> = store.ews_uids_of(account_id, from, &taken)?.into_values().collect();
        forget_taken(store, account_id, from, &taken)?;
    }
    Ok(ids.len())
}

/// The photo a colleague set in the organization (Exchange 2013 and later), 96×96.
/// `None` for people outside it, without a photo, or on an older server.
pub async fn user_photo(s: &mut Session, email: &str) -> Result<Option<Vec<u8>>> {
    let body = format!(
        "<m:GetUserPhoto><m:Email>{}</m:Email><m:SizeRequested>HR96x96</m:SizeRequested></m:GetUserPhoto>",
        escape(email)
    );
    let xml = match s.call(&body).await {
        Ok(xml) => xml,
        Err(e) if e.is_transient() => return Err(e),
        // Not found, no photo, a server without the operation: nothing to show.
        Err(_) => return Ok(None),
    };
    let doc = parse(&xml)?;
    let Some(resp) = desc(doc.root(), "GetUserPhotoResponse") else {
        return Ok(None);
    };
    if resp.attribute("ResponseClass") == Some("Error") {
        return Ok(None);
    }
    Ok(desc(resp, "PictureData")
        .and_then(|n| n.text())
        .and_then(|t| BASE64.decode(t.trim()).ok())
        .filter(|b| !b.is_empty()))
}

/// The addresses the mailbox itself has on the server, the primary one first: what a signature
/// over the original headers of a letter must name to be about a letter that came to this
/// mailbox (0.8.13, ступень 4). A mailbox of the firm's own network signs in with a login that
/// is not the address letters to it carry, so the login is no use here: Exchange is asked to
/// name the mailbox, by the names the app knows of it.
///
/// `Ok` with no address: the server named none of the names, and the address the app knows by
/// stays the only one. Only the network ends the ask before the last name is tried.
pub async fn own_addresses(s: &mut Session, names: &[String]) -> Result<Vec<String>> {
    for name in names {
        match resolved(s, name).await {
            Ok(found) if !found.is_empty() => return Ok(found),
            Ok(_) => {}
            // A name the server refuses is no worse than one it does not know: the next name is
            // asked instead.
            Err(e) if e.is_transient() => return Err(e),
            Err(_) => {}
        }
    }
    Ok(Vec::new())
}

/// One `ResolveNames`: the addresses of the mailbox this name, address or legacy DN names. A name
/// the server knows nothing of resolves to none of them.
async fn resolved(s: &mut Session, name: &str) -> Result<Vec<String>> {
    let body = format!(
        r#"<m:ResolveNames ReturnFullContactData="true" ContactDataShape="AllProperties"><m:UnresolvedEntry>{}</m:UnresolvedEntry></m:ResolveNames>"#,
        escape(name)
    );
    let xml = s.call(&body).await?;
    let doc = parse(&xml)?;
    // A name nobody answers to comes back as an error of the response, not as a failure of the
    // request: the next name is asked instead.
    let Ok(message) = single(&doc) else {
        return Ok(Vec::new());
    };
    let mut found: Vec<String> = Vec::with_capacity(3);
    // The mailbox Exchange resolved: its `EmailAddress` is the primary SMTP address.
    if let Some(mailbox) = desc(message, "Mailbox")
        && text(mailbox, "RoutingType").is_none_or(|kind| kind.trim().eq_ignore_ascii_case("SMTP"))
        && let Some(address) = text(mailbox, "EmailAddress")
    {
        push_address(&mut found, address);
    }
    // The aliases of that mailbox, when the server gives them: `smtp:` and nothing else — an
    // `X500:` or `EX:` address is no address of the mailbox in the headers of a letter.
    if let Some(set) = desc(message, "EmailAddresses") {
        for entry in children(set, "Entry") {
            if let Some(address) = entry.text() {
                push_address(&mut found, address);
            }
        }
    }
    Ok(found)
}

/// Keeps an SMTP address of the list, once: the routing type of some answers is written in
/// front of it (`SMTP:carol@example.org`), and the primary address is named twice.
fn push_address(found: &mut Vec<String>, address: &str) {
    let address = address.trim();
    let address = match address.split_once(':') {
        Some((kind, rest)) if kind.trim().eq_ignore_ascii_case("smtp") => rest,
        Some(_) => return,
        None => address,
    };
    let address = address.trim();
    if !address.contains('@') || found.iter().any(|a| a.eq_ignore_ascii_case(address)) {
        return;
    }
    found.push(address.to_owned());
}

/// Creates a folder by its IMAP-like name (`Archive`, `INBOX/Projects`); an existing one is fine.
pub async fn create_folder(s: &mut Session, store: &Store, account_id: &str, name: &str) -> Result<()> {
    let (parent, leaf) = match name.rsplit_once(DELIMITER) {
        Some((p, l)) => (folder_ref(&folder_id(store, account_id, p)?), l),
        None => (r#"<t:DistinguishedFolderId Id="msgfolderroot"/>"#.to_owned(), name),
    };
    let body = format!(
        "<m:CreateFolder><m:ParentFolderId>{parent}</m:ParentFolderId><m:Folders><t:Folder><t:FolderClass>IPF.Note</t:FolderClass><t:DisplayName>{}</t:DisplayName></t:Folder></m:Folders></m:CreateFolder>",
        escape(leaf)
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    match single(&doc) {
        Ok(_) => Ok(()),
        Err(Error::Ews { code, .. }) if code == "ErrorFolderExists" => Ok(()),
        Err(e) => Err(e),
    }
}

/// Sends a message and keeps a copy in Sent Items (the server does it, not us).
/// Returns the RFC 822 bytes. Bcc recipients travel outside the MIME, which has none.
/// `Error::Unconfirmed`: the server may have sent it.
pub async fn send(s: &mut Session, message: &lettre::Message) -> Result<Vec<u8>> {
    let raw = message.formatted();
    let summary = message::parse_summary(&raw);
    let visible: HashSet<String> = summary
        .to
        .iter()
        .chain(&summary.cc)
        .map(|a| a.email.to_ascii_lowercase())
        .collect();
    let hidden: Vec<Addr> = message
        .envelope()
        .to()
        .iter()
        .map(|a| a.to_string())
        .filter(|a| !visible.contains(&a.to_ascii_lowercase()))
        .map(|email| Addr { name: None, email })
        .collect();
    let bcc_xml = bcc_recipients(&hidden);
    let body = format!(
        r#"<m:CreateItem MessageDisposition="SendAndSaveCopy"><m:SavedItemFolderId><t:DistinguishedFolderId Id="sentitems"/></m:SavedItemFolderId><m:Items><t:Message><t:MimeContent CharacterSet="UTF-8">{}</t:MimeContent>{bcc_xml}</t:Message></m:Items></m:CreateItem>"#,
        BASE64.encode(&raw)
    );
    sent(s.exchange(&body).await)?;
    Ok(raw)
}

/// Settles the answer to a request that is not safe to repeat: a refusal the server gave
/// leaves things as they were, anything else may have gone through.
fn sent(answer: std::result::Result<String, Failure>) -> Result<()> {
    let Failure { error, unsettled } = match answer {
        Ok(answer) => match parse(&answer).and_then(|doc| single(&doc).map(drop)) {
            Ok(()) => return Ok(()),
            Err(error) => Failure {
                unsettled: !matches!(error, Error::Ews { .. }),
                error,
            },
        },
        Err(failure) => failure,
    };
    // The server ran out of time in the middle of the work: the one refusal that does not say
    // the letter stayed.
    let timed_out = matches!(&error, Error::Ews { code, .. } if code == "ErrorTimeoutExpired");
    Err(if unsettled || timed_out {
        Error::Unconfirmed(Box::new(error))
    } else {
        error
    })
}

/// Answers a meeting invitation; the server mails the organizer and updates the calendar.
/// `Error::Unconfirmed`: the server may have sent the answer.
pub async fn answer_meeting(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    uid: u32,
    answer: Answer,
) -> Result<()> {
    let id = store
        .ews_item_ids(account_id, folder, &[uid])?
        .pop()
        .ok_or(Error::NotFound)?;
    let body = format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>",
        item_ids(&[id])
    );
    let text_ = s.call(&body).await?;
    let doc = parse(&text_)?;
    let resp = match single(&doc) {
        Err(Error::Ews { code, .. }) if code == "ErrorItemNotFound" => {
            forget_taken(store, account_id, folder, &[uid])?;
            return Err(Error::NotFound);
        }
        resp => resp?,
    };
    let item = items(resp).into_iter().next().ok_or(Error::NotFound)?;
    if item.tag_name().name() != "MeetingRequest" {
        return Err(Error::MeetingNotAnswerable);
    }
    let (Some(id), Some(key)) = (item_id(item), change_key_of(item)) else {
        return Err(Error::Parse);
    };
    let element = match answer {
        Answer::Accepted => "AcceptItem",
        Answer::Tentative => "TentativelyAcceptItem",
        Answer::Declined => "DeclineItem",
    };
    let body = format!(
        r#"<m:CreateItem MessageDisposition="SendAndSaveCopy"><m:Items><t:{element}><t:ReferenceItemId Id="{}" ChangeKey="{}"/></t:{element}></m:Items></m:CreateItem>"#,
        escape(&id),
        escape(&key)
    );
    sent(s.exchange(&body).await)
}

/// Exchange moves an invitation to Deleted Items once it is answered: brings it back to `folder`,
/// for the cache the same letter.
pub async fn put_back_invitation(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    uid: u32,
) -> Result<()> {
    if store.folder_by_role(account_id, FolderRole::Trash)?.as_deref() == Some(folder) {
        return Ok(());
    }
    let message_id = store
        .find_by_uid(account_id, folder, uid)?
        .and_then(|row| row.message_id);
    let Some(restriction) = with_message_ids(message_id.as_slice()) else {
        return Ok(());
    };
    let deleted = r#"<t:DistinguishedFolderId Id="deleteditems"/>"#;
    let page = find_page_in(s, deleted, 0, 10, Some(&restriction), None).await?;
    // A declined meeting goes there as well, and may bear the Message-ID of its invitation.
    let Some(found) = page.items.into_iter().find(|i| i.letter) else {
        return Ok(());
    };
    let to = folder_id(store, account_id, folder)?;
    if let Some(id) = move_ids(s, &[found.id], &to).await?.pop() {
        store.ews_set_item_id(account_id, folder, uid, &id)?;
    }
    Ok(())
}

/// Whether the letter is in Sent Items, by its Message-ID.
pub async fn is_sent(s: &mut Session, message: &lettre::Message) -> Result<bool> {
    let id = message
        .headers()
        .get_raw("Message-ID")
        .map(|id| id.trim_matches(['<', '>']));
    let Some(restriction) = with_message_ids(id.as_slice()) else {
        return Ok(false);
    };
    let sent = r#"<t:DistinguishedFolderId Id="sentitems"/>"#;
    let page = find_page_in(s, sent, 0, 1, Some(&restriction), None).await?;
    Ok(!page.items.is_empty())
}

/// Advanced Query Syntax for FindItem's QueryString (Exchange 2013 and later).
pub fn aqs(q: &SearchQuery) -> String {
    let quote = |v: &str| format!("\"{}\"", v.replace('"', ""));
    let mut parts: Vec<String> = q.words.iter().map(|w| quote(w)).collect();
    parts.extend(q.from.iter().map(|v| {
        let alts: Vec<String> = crate::query::alternatives(v)
            .iter()
            .map(|a| format!("from:{}", quote(a)))
            .collect();
        if alts.len() > 1 {
            format!("({})", alts.join(" OR "))
        } else {
            alts.concat()
        }
    }));
    parts.extend(q.to.iter().map(|v| format!("to:{}", quote(v))));
    parts.extend(q.subject.iter().map(|v| format!("subject:{}", quote(v))));
    // Exchange stores a label as a category of the same name: search by it as such.
    parts.extend(q.label.iter().map(|v| format!("category:{}", quote(v))));
    if q.has_attachment {
        parts.push("hasattachment:true".into());
    }
    if q.unread {
        parts.push("isread:false".into());
    }
    if q.important {
        parts.push("importance:high".into());
    }
    let day = |t: i64| {
        Utc.timestamp_opt(t, 0)
            .single()
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    };
    if let Some(t) = q.after {
        parts.push(format!("received>={}", day(t)));
    }
    if let Some(t) = q.before {
        parts.push(format!("received<{}", day(t)));
    }
    parts.join(" ")
}

/// A search without words as a FindItem restriction: AQS has no size, and a restriction
/// cannot go with a query string. `None` when there are words or nothing to restrict.
pub fn restriction(q: &SearchQuery) -> Option<String> {
    if !(q.words.is_empty() && q.from.is_empty() && q.to.is_empty() && q.subject.is_empty()) {
        return None;
    }
    let compare = |op: &str, uri: &str, value: String| {
        format!(
            r#"<t:{op}>{}<t:FieldURIOrConstant><t:Constant Value="{value}"/></t:FieldURIOrConstant></t:{op}>"#,
            field(uri)
        )
    };
    let mut parts = Vec::new();
    if let Some(n) = q.larger {
        parts.push(compare("IsGreaterThan", "item:Size", n.to_string()));
    }
    if let Some(n) = q.smaller {
        parts.push(compare("IsLessThan", "item:Size", n.to_string()));
    }
    if let Some(t) = q.after {
        parts.push(compare("IsGreaterThanOrEqualTo", "item:DateTimeReceived", iso(t)));
    }
    if let Some(t) = q.before {
        parts.push(compare("IsLessThan", "item:DateTimeReceived", iso(t)));
    }
    if q.has_attachment {
        parts.push(compare("IsEqualTo", "item:HasAttachments", "true".into()));
    }
    if q.unread {
        parts.push(compare("IsEqualTo", "message:IsRead", "false".into()));
    }
    if q.important {
        parts.push(compare("IsEqualTo", "item:Importance", "High".into()));
    }
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(format!("<t:And>{}</t:And>", parts.concat())),
    }
}

/// Searches the folder on the server and caches what it finds. Returns row ids, newest first.
pub async fn search_server(
    s: &mut Session,
    store: &Store,
    account_id: &str,
    folder: &str,
    text_: &str,
) -> Result<Vec<i64>> {
    let q = SearchQuery::parse(text_);
    let restriction = restriction(&q);
    let query = aqs(&q);
    if restriction.is_none() && query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let fid = folder_id(store, account_id, folder)?;
    let page = match &restriction {
        Some(r) => find_page(s, &fid, 0, 300, Some(r), None).await?,
        None => find_page(s, &fid, 0, 300, None, Some(&query)).await?,
    };
    let letters: Vec<Scanned> = page.items.into_iter().filter(|i| i.letter).collect();
    let found = found_by_importance(&letters, &q);
    let (fresh, uids) = low_uids(store, account_id, folder, &found)?;
    add_items(s, store, account_id, folder, &fresh).await?;
    // Found by the item's own property: high, whatever the cache knew.
    if q.important {
        store.set_high(account_id, folder, &uids, false)?;
    }
    let mut rows = Vec::with_capacity(uids.len());
    for uid in uids {
        if let Some(row) = store.find_by_uid(account_id, folder, uid)?
            && (!q.has_attachment || row.has_attachments)
            && q.fits_size(row.size.into())
        {
            rows.push(row.id);
        }
    }
    Ok(rows)
}

/// Waits for changes in the inbox with a streaming subscription; without one
/// (old server, blocked by a proxy) just waits `poll` and reports a change.
pub async fn wait_for_changes(s: &mut Session, store: &Store, account_id: &str, poll: Duration) -> Result<IdleOutcome> {
    // The folder list comes with the first sync of the other connection.
    let Some(fid) = store.ews_folder_id(account_id, INBOX)? else {
        tokio::time::sleep(poll.min(Duration::from_secs(15))).await;
        return Ok(IdleOutcome::Timeout);
    };
    let events = [
        "NewMailEvent",
        "CreatedEvent",
        "DeletedEvent",
        "ModifiedEvent",
        "MovedEvent",
        "CopiedEvent",
    ];
    let subscribe = format!(
        "<m:Subscribe><m:StreamingSubscriptionRequest><t:FolderIds>{}</t:FolderIds><t:EventTypes>{}</t:EventTypes></m:StreamingSubscriptionRequest></m:Subscribe>",
        folder_ref(&fid),
        events
            .iter()
            .map(|e| format!("<t:EventType>{e}</t:EventType>"))
            .collect::<String>()
    );
    let subscription = match s.call(&subscribe).await {
        Ok(text_) => {
            let doc = parse(&text_)?;
            match single(&doc) {
                Ok(n) => text(n, "SubscriptionId").map(str::to_owned),
                Err(e @ Error::Ews { .. }) if !e.is_transient() => None,
                Err(e) => return Err(e),
            }
        }
        Err(e @ Error::Ews { .. }) if !e.is_transient() => None,
        Err(e) => return Err(e),
    };
    let Some(subscription) = subscription else {
        tokio::time::sleep(poll).await;
        return Ok(IdleOutcome::Changed);
    };

    let request = format!(
        "<m:GetStreamingEvents><m:SubscriptionIds><t:SubscriptionId>{}</t:SubscriptionId></m:SubscriptionIds><m:ConnectionTimeout>{}</m:ConnectionTimeout></m:GetStreamingEvents>",
        escape(&subscription),
        crate::imap::IDLE_RENEW.as_secs() / 60
    );
    let (_conn, mut stream) = s.stream(&request).await?;
    if stream.status != 200 {
        tokio::time::sleep(poll).await;
        return Ok(IdleOutcome::Changed);
    }
    s.worked().store(true, std::sync::atomic::Ordering::Relaxed);
    let mut seen = String::new();
    let outcome = loop {
        // Exchange sends keep-alive notifications every minute or so; silence means a dead link.
        let chunk = tokio::time::timeout(Duration::from_secs(5 * 60), stream.next())
            .await
            .map_err(|_| Error::Timeout("HTTP answer"))??;
        let Some(chunk) = chunk else { break IdleOutcome::Timeout };
        seen.push_str(&String::from_utf8_lossy(&chunk));
        if events.iter().any(|e| seen.contains(&format!("{e}>"))) {
            break IdleOutcome::Changed;
        }
        if seen.contains("ResponseClass=\"Error\"") {
            break IdleOutcome::Timeout;
        }
        // Keep only the tail: an event name may be split across chunks.
        if seen.len() > 8192 {
            let cut = seen.len() - 256;
            let cut = (cut..seen.len())
                .find(|i| seen.is_char_boundary(*i))
                .unwrap_or(seen.len());
            seen.drain(..cut);
        }
    };
    let unsubscribe = format!(
        "<m:Unsubscribe><m:SubscriptionId>{}</m:SubscriptionId></m:Unsubscribe>",
        escape(&subscription)
    );
    // The subscription runs out by itself when it is not renewed.
    best_effort("unsubscribe from the folder events", s.call(&unsubscribe).await);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_parse() {
        for t in [
            PR_TRANSPORT_HEADERS,
            PR_MESSAGE_FLAGS,
            PR_LAST_VERB,
            PR_LAST_VERB_TIME,
            PR_FLAG_STATUS,
            PR_MESSAGE_SIZE_EXTENDED,
        ] {
            assert_ne!(tag(t), 0, "{t}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn items_are_written_in_batches_from_a_runtime_task() {
        tokio::spawn(async {
            let store = Store::open_in_memory().unwrap();
            let folder = Folder {
                name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: Some("/".into()),
                role: Some(FolderRole::Inbox),
                selectable: true,
                hidden: false,
            };
            store.replace_folders("a", &[folder]).unwrap();
            let summary = Summary::default();
            let items: Vec<_> = (1..=WRITE_BATCH as u32 + 5)
                .map(|uid| {
                    let msg = NewMessage {
                        uid,
                        summary: &summary,
                        fallback_date: 1,
                        size: 1,
                        flags: Flags::default(),
                        keywords: Vec::new(),
                    };
                    (msg, "id", 1, "", None)
                })
                .collect();
            insert_batches(&store, "a", "INBOX", &items).unwrap();
            assert_eq!(store.known_uids("a", "INBOX").unwrap().len(), WRITE_BATCH + 5);
        })
        .await
        .unwrap();
    }

    #[test]
    fn a_folder_tree_without_the_inbox_is_a_broken_answer() {
        let raw = [RawFolder {
            id: "f1".into(),
            parent: "root".into(),
            name: "Работа".into(),
            class: "IPF.Note".into(),
        }];
        // GetFolder of the well-known folders lost the inbox: nothing may be dropped from the cache.
        let without = build_folders(&raw, "root", &HashMap::new());
        assert!(require_inbox(&without).unwrap_err().is_transient());
        let known = HashMap::from([("inbox", "f1".to_owned())]);
        assert!(require_inbox(&build_folders(&raw, "root", &known)).is_ok());
    }

    fn verb(v: &str) -> Flags {
        flags_of(&HashMap::from([
            (tag(PR_MESSAGE_FLAGS), "1".to_owned()),
            (tag(PR_LAST_VERB), v.to_owned()),
        ]))
    }

    #[test]
    fn a_search_by_importance_keeps_only_the_items_the_server_calls_high() {
        let page = |importances: &[&str]| {
            let items: String = importances
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    format!(
                        r#"<Message><ItemId Id="id{i}" ChangeKey="k"/><DateTimeReceived>2026-10-01T10:00:00Z</DateTimeReceived><Importance>{w}</Importance></Message>"#
                    )
                })
                .collect();
            format!(r#"<Items xmlns="http://schemas.microsoft.com/exchange/services/2006/types">{items}</Items>"#)
        };
        // A query with words: the server matched the words, and the one it calls Normal is no answer.
        let xml = page(&["Normal", "High", "Low"]);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let scanned: Vec<Scanned> = doc
            .root_element()
            .children()
            .filter(|n| n.is_element())
            .filter_map(super::scanned)
            .collect();
        assert_eq!(scanned.len(), 3);
        let q = SearchQuery::parse("отчёт is:important");
        let ids: Vec<&str> = found_by_importance(&scanned, &q)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, ["id1"]);
        // Without the operator nothing is dropped.
        assert_eq!(found_by_importance(&scanned, &SearchQuery::parse("отчёт")).len(), 3);
    }

    #[test]
    fn the_importance_of_an_item_comes_from_its_property_and_else_from_its_headers() {
        let item = |extra: &str| {
            format!(
                r#"<Message xmlns="http://schemas.microsoft.com/exchange/services/2006/types"><ItemId Id="AAA" ChangeKey="x"/><Subject>Hi</Subject>{extra}<DateTimeReceived>2026-10-01T10:00:00Z</DateTimeReceived><Size>10</Size><HasAttachments>false</HasAttachments></Message>"#
            )
        };
        let of = |extra: &str| {
            let xml = item(extra);
            let doc = roxmltree::Document::parse(&xml).unwrap();
            fetched(doc.root_element(), &Receiver::default())
                .unwrap()
                .summary
                .importance
        };
        // A sent letter has no transport headers: the property is all there is.
        assert_eq!(of("<Importance>High</Importance>"), Importance::High);
        assert_eq!(of("<Importance>Normal</Importance>"), Importance::Normal);
        assert_eq!(of("<Importance>Low</Importance>"), Importance::Low);
        assert_eq!(of(""), Importance::Normal);
    }

    #[test]
    fn the_last_verb_tells_a_reply_a_reply_to_all_and_a_forward() {
        let r = verb("102");
        assert!(r.answered && !r.answered_all && !r.forwarded);
        let all = verb("103");
        assert!(all.answered && all.answered_all && !all.forwarded);
        // MS-OXOMSG 2.2.1.4: 104 is NOTEIVERB_FORWARD.
        let fwd = verb("104");
        assert!(!fwd.answered && !fwd.answered_all && fwd.forwarded);
        let print = verb("105");
        assert!(!print.answered && !print.forwarded);
    }

    #[test]
    fn depesha_writes_the_verb_it_did_and_when() {
        let at = |change| update_of(change, 1_790_000_000);
        for (change, value) in [
            (FlagChange::Answered(true), "102"),
            (FlagChange::AnsweredAll(true), "103"),
            (FlagChange::Forwarded(true), "104"),
        ] {
            let xml = at(change);
            assert!(xml.contains(&format!("<t:Value>{value}</t:Value>")), "{xml}");
            assert!(xml.contains(r#"PropertyTag="0x1082""#), "the time too: {xml}");
            assert!(xml.contains("2026-09-21T"), "{xml}");
        }
        // Taking it back removes the verb.
        assert!(at(FlagChange::Forwarded(false)).contains("<t:DeleteItemField>"));
    }

    /// Criterion (#177): the item's own `Preview` is read, so the list shows a text
    /// without downloading the body.
    #[test]
    fn reads_the_preview_of_an_item() {
        let answer = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:GetItemResponse xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types"><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:Items><t:Message><t:ItemId Id="i1"/><t:Subject>Счёт</t:Subject><t:Preview>Добрый день! Счёт во вложении.</t:Preview></t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse></s:Body></s:Envelope>"#;
        let doc = parse(answer).unwrap();
        let resp = single(&doc).unwrap();
        let list = child(resp, "Items").unwrap();
        let it = children(list, "Message").next().unwrap();
        let f = fetched(it, &crate::avatar::Receiver::default()).unwrap();
        assert_eq!(f.preview, "Добрый день! Счёт во вложении.");
        assert_eq!(f.summary.subject, "Счёт");
    }
}
