//! A synced Exchange folder asks only for what changed: `SyncFolderItems` with the state saved
//! for the folder. A fake Exchange on a local socket; no stand needed.

#![cfg(test)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use depesha_core::account::{Credentials, EwsConfig};
use depesha_core::calendar::Answer;
use depesha_core::domain::FlagChange;
use depesha_core::ews::{self, Session};
use depesha_core::store::{ListQuery, MessageRow, Store};
use depesha_core::sync::{FolderSync, SyncOptions};
use depesha_core::{Error, Result};
use roxmltree::{Document, Node};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ACCOUNT: &str = "acc";
const INBOX: &str = "INBOX";
const T0: i64 = 1_790_000_000;

#[derive(Clone)]
struct Item {
    id: String,
    /// The element the item comes in: `Message`, `MeetingRequest`…
    kind: &'static str,
    received: i64,
    read: bool,
    flagged: bool,
    category: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Create,
    Update,
    Read,
    Delete,
}

type Hook = Box<dyn FnOnce(&mut Server) + Send>;

/// A sync state it gives is `<epoch>:<how much of the log was told>`.
struct Server {
    inbox_id: &'static str,
    items: Vec<Item>,
    log: Vec<(Change, String)>,
    epoch: u32,
    /// Changes a page of SyncFolderItems holds at most.
    page: usize,
    /// Items a page of FindItem holds at most.
    list_page: usize,
    /// Every operation asked for, in order.
    ops: Vec<String>,
    /// Response codes: for SyncFolderItems as a whole, and for single items of GetItem.
    sync_refused: Option<&'static str>,
    broken: HashMap<String, &'static str>,
    /// The connection is closed instead of answering this operation, after so many answered.
    cuts: Vec<(&'static str, usize)>,
    /// No answer to this operation ever comes: the connection is closed after a while.
    dead: Option<(&'static str, Duration)>,
    /// What happens on the server right after it answers an operation.
    after: VecDeque<(&'static str, Hook)>,
}

impl Server {
    fn add(&mut self, id: &str, received: i64) {
        self.items.push(Item {
            id: id.into(),
            kind: "Message",
            received,
            read: false,
            flagged: false,
            category: None,
        });
        self.log.push((Change::Create, id.into()));
    }

    /// An item of another element than a letter: `CalendarItem`, `Contact`…
    fn add_of(&mut self, id: &str, received: i64, kind: &'static str) {
        self.add(id, received);
        self.items.last_mut().unwrap().kind = kind;
    }

    fn edit(&mut self, change: Change, id: &str, with: impl FnOnce(&mut Item)) {
        with(self.items.iter_mut().find(|i| i.id == id).unwrap());
        self.log.push((change, id.into()));
    }

    fn delete(&mut self, id: &str) {
        self.items.retain(|i| i.id != id);
        self.log.push((Change::Delete, id.into()));
    }

    fn take_ops(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ops)
    }
}

type Shared = Arc<Mutex<Server>>;

const NS: &str = r#"xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types""#;

fn wrap(op: &str, messages: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:{op}Response {NS}><m:ResponseMessages>{messages}</m:ResponseMessages></m:{op}Response></s:Body></s:Envelope>"#
    )
}

fn ok(op: &str, inner: &str) -> String {
    format!(
        r#"<m:{op}ResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode>{inner}</m:{op}ResponseMessage>"#
    )
}

fn err(op: &str, code: &str) -> String {
    format!(
        r#"<m:{op}ResponseMessage ResponseClass="Error"><m:MessageText>no</m:MessageText><m:ResponseCode>{code}</m:ResponseCode></m:{op}ResponseMessage>"#
    )
}

fn el<'a, 'i>(doc: &'a Document<'i>, name: &str) -> Option<Node<'a, 'i>> {
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}

fn iso(t: i64) -> String {
    let time = chrono::DateTime::from_timestamp(t, 0).unwrap();
    time.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn prop(tag: &str, value: i64) -> String {
    format!(
        r#"<t:ExtendedProperty><t:ExtendedFieldURI PropertyTag="{tag}" PropertyType="Integer"/><t:Value>{value}</t:Value></t:ExtendedProperty>"#
    )
}

fn item_xml(it: &Item, inner: &str) -> String {
    let Item { id, kind, .. } = it;
    format!(r#"<t:{kind}><t:ItemId Id="{id}" ChangeKey="CQ"/>{inner}</t:{kind}>"#)
}

fn scanned_xml(it: &Item) -> String {
    let categories = it
        .category
        .map(|c| format!("<t:Categories><t:String>{c}</t:String></t:Categories>"))
        .unwrap_or_default();
    let received = if it.received == 0 {
        String::new()
    } else {
        format!("<t:DateTimeReceived>{}</t:DateTimeReceived>", iso(it.received))
    };
    item_xml(
        it,
        &format!(
            "{received}{categories}{}{}",
            prop("0xe07", it.read.into()),
            prop("0x1090", if it.flagged { 2 } else { 0 }),
        ),
    )
}

fn sync_folder_items(server: &Server, doc: &Document<'_>) -> String {
    let op = "SyncFolderItems";
    if let Some(code) = server.sync_refused {
        return err(op, code);
    }
    let max: usize = el(doc, "MaxChangesReturned").unwrap().text().unwrap().parse().unwrap();
    assert!((1..=512).contains(&max), "{max}");
    let state = el(doc, "SyncState").and_then(|n| n.text()).unwrap_or_default();
    let at: usize = match state.split_once(':') {
        Some((epoch, at)) if epoch == server.epoch.to_string() => at.parse().unwrap(),
        None if state.is_empty() => 0,
        _ => return err(op, "ErrorInvalidSyncStateData"),
    };
    let full = el(doc, "AdditionalProperties").is_some();
    let end = (at + server.page.min(max)).min(server.log.len());
    let mut changes = String::new();
    for (change, id) in &server.log[at..end] {
        let item = server.items.iter().find(|i| i.id == *id);
        let name = match change {
            Change::Create => "Create",
            Change::Update => "Update",
            Change::Read => "ReadFlagChange",
            Change::Delete => "Delete",
        };
        // Exchange never names an item that came and went after the state.
        let known = server.log[..at].contains(&(Change::Create, id.clone()));
        let inner = match (change, item) {
            (Change::Delete, _) if !known => continue,
            (Change::Delete, _) => format!(r#"<t:ItemId Id="{id}" ChangeKey="CQ"/>"#),
            (_, None) => continue,
            (Change::Read, Some(it)) => {
                format!(
                    r#"<t:ItemId Id="{id}" ChangeKey="CQ"/><t:IsRead>{}</t:IsRead>"#,
                    it.read
                )
            }
            (_, Some(it)) if full => scanned_xml(it),
            (_, Some(it)) => item_xml(it, ""),
        };
        changes.push_str(&format!("<t:{name}>{inner}</t:{name}>"));
    }
    ok(
        op,
        &format!(
            "<m:SyncState>{}:{end}</m:SyncState><m:IncludesLastItemInRange>{}</m:IncludesLastItemInRange><m:Changes>{changes}</m:Changes>",
            server.epoch,
            end == server.log.len(),
        ),
    )
}

fn find_item(server: &Server, doc: &Document<'_>) -> String {
    let view = el(doc, "IndexedPageItemView").unwrap();
    let number = |name: &str| view.attribute(name).unwrap().parse::<usize>().unwrap();
    let (offset, max) = (number("Offset"), number("MaxEntriesReturned").min(server.list_page));
    let mut list: Vec<&Item> = server.items.iter().collect();
    if el(doc, "IsLessThan").is_some() {
        let before = el(doc, "Constant").unwrap().attribute("Value").unwrap();
        let before = chrono::DateTime::parse_from_rfc3339(before).unwrap().timestamp();
        list.retain(|i| i.received < before);
    }
    if let Some(word) = el(doc, "QueryString").and_then(|n| n.text()) {
        list.retain(|i| i.id == word.trim_matches('"'));
    }
    list.sort_by_key(|i| std::cmp::Reverse(i.received));
    let total = list.len();
    let page: String = list.iter().skip(offset).take(max).map(|i| scanned_xml(i)).collect();
    ok(
        "FindItem",
        &format!(
            r#"<m:RootFolder TotalItemsInView="{total}" IncludesLastItemInRange="{}"><t:Items>{page}</t:Items></m:RootFolder>"#,
            offset + max >= total
        ),
    )
}

/// To the inbox: the item has been out and comes back under another id. Elsewhere: it goes.
fn move_item(server: &mut Server, doc: &Document<'_>) -> String {
    let op = "MoveItem";
    let id = el(doc, "ItemId").unwrap().attribute("Id").unwrap();
    let to = el(doc, "ToFolderId").unwrap().first_element_child().unwrap();
    let Some(mut moved) = server.items.iter().find(|i| i.id == id).cloned() else {
        return err(op, "ErrorItemNotFound");
    };
    moved.id = format!("{id}-moved");
    server.delete(id);
    if to.attribute("Id") == Some(server.inbox_id) {
        server.add(&moved.id, moved.received);
    }
    ok(op, &format!("<m:Items>{}</m:Items>", item_xml(&moved, "")))
}

fn get_item(server: &Server, id: &str) -> String {
    let op = "GetItem";
    if let Some(code) = server.broken.get(id) {
        return err(op, code);
    }
    let Some(it) = server.items.iter().find(|i| i.id == id) else {
        return err(op, "ErrorItemNotFound");
    };
    let inner = format!(
        "<t:Subject>{id}</t:Subject><t:DateTimeReceived>{d}</t:DateTimeReceived><t:Size>10</t:Size><t:DateTimeSent>{d}</t:DateTimeSent>{}{}<t:InternetMessageId>&lt;{id}@corp.example&gt;</t:InternetMessageId>",
        prop("0xe07", it.read.into()),
        prop("0x1090", if it.flagged { 2 } else { 0 }),
        d = iso(it.received),
    );
    ok(op, &format!("<m:Items>{}</m:Items>", item_xml(it, &inner)))
}

fn handle(server: &mut Server, op: &str, doc: &Document<'_>) -> String {
    let messages = match op {
        "GetFolder" => doc
            .descendants()
            .filter_map(|n| match n.attribute("Id")? {
                "msgfolderroot" => Some("R"),
                "inbox" => Some(server.inbox_id),
                _ if n.tag_name().name() == "DistinguishedFolderId" => Some(""),
                _ => None,
            })
            .map(|id| match id {
                "" => err(op, "ErrorFolderNotFound"),
                id => ok(
                    op,
                    &format!(r#"<m:Folders><t:Folder><t:FolderId Id="{id}"/></t:Folder></m:Folders>"#),
                ),
            })
            .collect(),
        "FindFolder" => ok(
            op,
            &format!(
                r#"<m:RootFolder TotalItemsInView="1" IncludesLastItemInRange="true"><t:Folders><t:Folder><t:FolderId Id="{}"/><t:ParentFolderId Id="R"/><t:FolderClass>IPF.Note</t:FolderClass><t:DisplayName>Inbox</t:DisplayName></t:Folder></t:Folders></m:RootFolder>"#,
                server.inbox_id
            ),
        ),
        "FindItem" => find_item(server, doc),
        "GetItem" => doc
            .descendants()
            .filter(|n| n.tag_name().name() == "ItemId")
            .map(|n| get_item(server, n.attribute("Id").unwrap()))
            .collect(),
        "SyncFolderItems" => sync_folder_items(server, doc),
        "DeleteItem" => {
            server.delete(el(doc, "ItemId").unwrap().attribute("Id").unwrap());
            ok(op, "")
        }
        "MoveItem" => move_item(server, doc),
        other => panic!("unexpected EWS operation {other}"),
    };
    wrap(op, &messages)
}

/// The answer, or how long to wait before the connection is cut instead.
fn answer(server: &mut Server, request: &str) -> std::result::Result<String, Duration> {
    let doc = Document::parse(request).expect("request XML");
    let op = el(&doc, "Body").and_then(|b| b.first_element_child()).unwrap();
    let op = op.tag_name().name();
    server.ops.push(op.to_owned());
    if let Some((_, wait)) = server.dead.filter(|(name, _)| *name == op) {
        return Err(wait);
    }
    if let Some(at) = server.cuts.iter().position(|(name, _)| *name == op) {
        match &mut server.cuts[at].1 {
            0 => {
                server.cuts.remove(at);
                return Err(Duration::ZERO);
            }
            left => *left -= 1,
        }
    }
    let reply = handle(server, op, &doc);
    if server.after.front().is_some_and(|(name, _)| *name == op) {
        let (_, hook) = server.after.pop_front().unwrap();
        hook(server);
    }
    Ok(reply)
}

async fn connection(stream: TcpStream, server: Shared) {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    loop {
        let mut len = 0;
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end().to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("content-length:") {
                len = n.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).await.unwrap();
        let reply = answer(&mut server.lock().unwrap(), &String::from_utf8(body).unwrap());
        let reply = match reply {
            Ok(reply) => reply,
            Err(wait) => {
                tokio::time::sleep(wait).await;
                return;
            }
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/xml; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            reply.len()
        );
        if w.write_all(format!("{head}{reply}").as_bytes()).await.is_err() {
            return;
        }
    }
}

async fn connect(config: &EwsConfig) -> Session {
    let creds = Credentials::new("me", "secret");
    ews::connect(config, &creds, "me@corp.example").await.unwrap()
}

struct Fixture {
    server: Shared,
    session: Session,
    store: Store,
    opts: SyncOptions,
    config: EwsConfig,
}

impl Fixture {
    /// A mailbox whose inbox has letters `m0`…, a second apart; the folder list is synced.
    async fn new(letters: i64) -> Self {
        let mut server = Server {
            inbox_id: "I",
            items: Vec::new(),
            log: Vec::new(),
            epoch: 1,
            page: 512,
            list_page: 1000,
            ops: Vec::new(),
            sync_refused: None,
            broken: HashMap::new(),
            cuts: Vec::new(),
            dead: None,
            after: VecDeque::new(),
        };
        for n in 0..letters {
            server.add(&format!("m{n}"), T0 + n);
        }
        let server = Arc::new(Mutex::new(server));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = EwsConfig {
            url: format!("http://{}/EWS/Exchange.asmx", listener.local_addr().unwrap()),
            trusted_cert: None,
        };
        let shared = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(connection(stream, shared.clone()));
            }
        });
        let mut session = connect(&config).await;
        let store = Store::open_in_memory().unwrap();
        ews::sync_folder_list(&mut session, &store, ACCOUNT).await.unwrap();
        Self {
            server,
            session,
            store,
            opts: SyncOptions {
                scheduled: true,
                ..Default::default()
            },
            config,
        }
    }

    /// The same after the passes that make the folder ask for changes only.
    async fn warm(letters: i64) -> Self {
        let mut f = Self::new(letters).await;
        f.warm_up().await;
        f
    }

    /// The same for a folder of which the two newest letters are cached, the older left out.
    async fn warm_window(letters: i64) -> Self {
        let mut f = Self::new(letters).await;
        f.opts.initial_limit = 2;
        f.on_server(|s| s.list_page = 2);
        f.warm_up().await;
        f.on_server(|s| s.list_page = 1000);
        f
    }

    async fn warm_up(&mut self) {
        for _ in 0..2 {
            self.sync().await.unwrap();
        }
        self.on_server(Server::take_ops);
    }

    async fn reconnect(&mut self) {
        self.session = connect(&self.config).await;
        self.on_server(Server::take_ops);
    }

    async fn load_older(&mut self, count: usize) -> usize {
        ews::load_older(&mut self.session, &self.store, ACCOUNT, INBOX, count)
            .await
            .unwrap()
    }

    fn on_server<T>(&self, change: impl FnOnce(&mut Server) -> T) -> T {
        change(&mut self.server.lock().unwrap())
    }

    async fn sync(&mut self) -> Result<FolderSync> {
        ews::sync_folder(&mut self.session, &self.store, ACCOUNT, INBOX, self.opts).await
    }

    /// A pass and the operations it asked for.
    async fn pass(&mut self) -> (FolderSync, Vec<String>) {
        self.on_server(Server::take_ops);
        let report = self.sync().await.unwrap();
        (report, self.on_server(Server::take_ops))
    }

    fn rows(&self) -> Vec<MessageRow> {
        let mut rows = self
            .store
            .list(&ListQuery {
                account_id: Some(ACCOUNT.into()),
                folder: Some(INBOX.into()),
                limit: 5000,
                ..Default::default()
            })
            .unwrap();
        rows.sort_by_key(|r| r.uid);
        rows
    }

    /// Subjects (the item ids of the fake server) in the order of their UIDs.
    fn letters(&self) -> Vec<String> {
        self.rows().into_iter().map(|r| r.subject).collect()
    }

    fn row(&self, id: &str) -> MessageRow {
        self.rows().into_iter().find(|r| r.subject == id).unwrap()
    }

    /// Each letter under a UID of its own, the one its item id has.
    fn assert_whole(&self) {
        let rows: HashMap<u32, String> = self.rows().into_iter().map(|r| (r.uid, r.subject)).collect();
        let items: HashMap<u32, String> = self
            .store
            .ews_items(ACCOUNT, INBOX)
            .unwrap()
            .into_iter()
            .map(|(uid, id, _)| (uid, id))
            .collect();
        assert_eq!(rows, items);
        assert_eq!(items.values().collect::<HashSet<_>>().len(), items.len());
    }
}

#[tokio::test]
async fn a_warm_pass_asks_for_changes_only() {
    let mut f = Fixture::new(3).await;
    // The first letters show without waiting for anything else.
    assert_eq!(f.pass().await.1, ["FindItem", "GetItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems"]);
    assert!(!report.changed());
    assert_eq!(f.letters(), ["m0", "m1", "m2"]);
}

#[tokio::test]
async fn everything_that_happened_while_offline_comes_in_one_pass() {
    let mut f = Fixture::warm(5).await;
    let before = f.store.folder_state(ACCOUNT, INBOX).unwrap().1;
    f.on_server(|s| {
        s.page = 4;
        s.edit(Change::Read, "m0", |i| i.read = true);
        s.edit(Change::Update, "m1", |i| i.flagged = true);
        s.edit(Change::Update, "m2", |i| i.category = Some("Счета"));
        s.delete("m3");
        s.add("new2", T0 + 200);
        s.add("new1", T0 + 100);
        s.items.last_mut().unwrap().kind = "MeetingRequest";
        s.edit(Change::Read, "m4", |i| i.read = true);
        s.edit(Change::Read, "m4", |i| i.read = false);
    });
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "SyncFolderItems", "GetItem"]);
    assert_eq!((report.added, report.removed), (2, 1));
    assert_eq!(f.letters(), ["m0", "m1", "m2", "m4", "new1", "new2"]);
    assert!(f.row("m0").flags.seen && !f.row("m0").flags.flagged);
    assert!(f.row("m1").flags.flagged && !f.row("m1").flags.seen);
    assert_eq!(f.row("m2").keywords, ["Счета"]);
    assert!(!f.row("m4").flags.seen);
    assert!(f.row("new1").uid > before);
    assert_eq!(f.store.folder_state(ACCOUNT, INBOX).unwrap().1, f.row("new2").uid);
    f.assert_whole();
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_read_mark_leaves_the_other_flags_alone() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| s.edit(Change::Update, "m0", |i| i.flagged = true));
    f.sync().await.unwrap();
    f.on_server(|s| s.edit(Change::Read, "m0", |i| i.read = true));
    assert_eq!(f.sync().await.unwrap().updated, 1);
    assert!(f.row("m0").flags.seen && f.row("m0").flags.flagged);
}

#[tokio::test]
async fn a_pass_broken_between_its_pages_is_gone_on_with() {
    let mut f = Fixture::warm(2).await;
    let before = f.store.folder_state(ACCOUNT, INBOX).unwrap().1;
    f.on_server(|s| {
        s.page = 3;
        s.add("a", T0 + 10);
        s.add("b", T0 + 11);
        s.delete("m0");
        s.add("c", T0 + 12);
        let no_answer = |s: &mut Server| s.dead = Some(("SyncFolderItems", Duration::from_secs(60)));
        s.after.push_back(("SyncFolderItems", Box::new(no_answer)));
    });
    // As the worker drops a sync that runs too long.
    assert!(tokio::time::timeout(Duration::from_secs(2), f.sync()).await.is_err());
    f.reconnect().await;
    f.on_server(|s| s.dead = None);
    assert_eq!(f.letters(), ["m1", "a", "b"]);
    // The worker tells of the letters above the last UID of a finished pass: this one is not.
    assert_eq!(f.store.folder_state(ACCOUNT, INBOX).unwrap().1, before);
    let (report, ops) = f.pass().await;
    assert_eq!(
        ops,
        ["SyncFolderItems", "GetItem"],
        "the first page is not asked for again"
    );
    assert_eq!(
        report.added, 3,
        "the letters of the broken pass are told of with the rest"
    );
    assert_eq!(f.letters(), ["m1", "a", "b", "c"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_page_broken_in_the_middle_is_asked_for_again() {
    let mut f = Fixture::warm(2).await;
    f.on_server(|s| {
        s.delete("m1");
        s.add("a", T0 + 10);
        s.add("b", T0 + 11);
        s.cuts = vec![("GetItem", 0)];
    });
    assert!(f.sync().await.unwrap_err().is_transient());
    assert_eq!(f.letters(), ["m0"]);
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "GetItem"]);
    assert_eq!(report.added, 2);
    assert_eq!(f.letters(), ["m0", "a", "b"]);
    f.assert_whole();
}

#[tokio::test]
async fn letters_cached_by_a_broken_pass_keep_their_uids_in_a_listing() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| {
        s.page = 1;
        s.add("a", T0 + 10);
        s.add("b", T0 + 11);
        s.cuts = vec![("SyncFolderItems", 1), ("FindItem", 0)];
    });
    assert!(f.sync().await.unwrap_err().is_transient());
    assert_eq!(f.letters(), ["m0", "a"]);
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["FindItem", "GetItem"]);
    assert_eq!(report.added, 2);
    assert_eq!(f.letters(), ["m0", "a", "b"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_state_the_server_no_longer_knows_is_built_anew() {
    let mut f = Fixture::warm(3).await;
    f.on_server(|s| {
        s.epoch += 1;
        s.delete("m1");
        s.add("new", T0 + 10);
    });
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "FindItem", "GetItem"]);
    assert_eq!((report.added, report.removed), (1, 1));
    assert_eq!(f.letters(), ["m0", "m2", "new"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_state_lost_while_it_is_built_is_started_over() {
    let mut f = Fixture::new(20).await;
    f.on_server(|s| s.page = 2);
    f.sync().await.unwrap();
    f.sync().await.unwrap();
    f.on_server(|s| s.epoch += 1);
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    f.on_server(|s| s.page = 512);
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_folder_made_again_or_cleared_starts_over() {
    let mut f = Fixture::warm(2).await;
    f.on_server(|s| s.inbox_id = "I2");
    ews::sync_folder_list(&mut f.session, &f.store, ACCOUNT).await.unwrap();
    assert!(f.letters().is_empty());
    assert_eq!(f.pass().await.1, ["FindItem", "GetItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);

    f.store.ews_clear_folder(ACCOUNT, INBOX).unwrap();
    assert_eq!(f.pass().await.1, ["FindItem", "GetItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    assert_eq!(f.letters(), ["m0", "m1"]);
}

#[tokio::test]
async fn a_letter_older_than_the_window_is_cached_only_with_the_whole_folder() {
    let mut f = Fixture::warm_window(4).await;
    assert_eq!(f.letters(), ["m2", "m3"]);
    f.on_server(|s| {
        s.add("old", T0 + 1);
        s.edit(Change::Update, "m0", |i| i.flagged = true);
        s.edit(Change::Read, "m1", |i| i.read = true);
    });
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    assert_eq!(f.letters(), ["m2", "m3"]);

    // The user goes back to the start of the folder; from now on all of it is cached.
    assert_eq!(f.load_older(10).await, 3);
    assert_eq!(f.pass().await.1, ["FindItem"]);
    f.on_server(|s| {
        s.add("older", T0 - 10);
        s.delete("m0");
    });
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "GetItem"]);
    assert_eq!((report.added, report.removed), (1, 1));
    let cached: HashSet<String> = f.letters().into_iter().collect();
    assert_eq!(cached, ["m1", "m2", "m3", "old", "older"].map(String::from).into());
    f.assert_whole();
}

#[tokio::test]
async fn a_window_that_cuts_one_second_in_two_leaves_no_letter_out() {
    let mut f = Fixture::warm_window(6).await;
    f.on_server(|s| {
        s.list_page = 2;
        s.add("twin", T0 + 3);
    });
    f.sync().await.unwrap();
    assert_eq!(f.load_older(1).await, 1);
    let cached = |f: &Fixture| -> HashSet<String> { f.letters().into_iter().collect() };
    assert_eq!(cached(&f), ["m3", "m4", "m5"].map(String::from).into());
    let (_, ops) = f.pass().await;
    assert_eq!(ops.iter().filter(|op| *op == "SyncFolderItems").count(), 0);
    assert_eq!(cached(&f), ["m3", "twin", "m4", "m5"].map(String::from).into());
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    f.assert_whole();
}

/// A search cached the letter; the way to the first state does not read what became of it.
#[tokio::test]
async fn a_window_moved_past_a_letter_found_before_puts_it_right() {
    let mut f = Fixture::new(4).await;
    f.opts.initial_limit = 2;
    f.on_server(|s| s.list_page = 2);
    f.sync().await.unwrap();
    let found = ews::search_server(&mut f.session, &f.store, ACCOUNT, INBOX, "m0")
        .await
        .unwrap();
    assert!(!found.is_empty());
    f.on_server(|s| s.edit(Change::Read, "m0", |i| i.read = true));
    f.sync().await.unwrap();
    assert!(!f.row("m0").flags.seen);
    f.on_server(|s| s.list_page = 1000);
    f.load_older(10).await;
    f.sync().await.unwrap();
    assert!(f.row("m0").flags.seen);
}

/// No window leaves it out, and no listing that stops at the window takes it for deleted.
#[tokio::test]
async fn a_letter_without_a_date_is_cached() {
    let mut f = Fixture::warm_window(4).await;
    f.on_server(|s| {
        s.list_page = 2;
        s.add("undated", 0);
    });
    assert_eq!(f.sync().await.unwrap().added, 1);
    assert_eq!(f.letters(), ["m2", "m3", "undated"]);
    f.store.fail_flags(ACCOUNT, INBOX).unwrap();
    let (report, ops) = f.pass().await;
    assert!(ops.iter().all(|op| op == "FindItem"), "{ops:?}");
    assert!(!report.changed(), "{report:?}");
    f.on_server(|s| s.delete("undated"));
    assert_eq!(f.sync().await.unwrap().removed, 1);
}

#[tokio::test]
async fn a_folder_is_listed_once_a_day_all_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut f = Fixture::new(2).await;
    f.store = Store::open(&path).unwrap();
    ews::sync_folder_list(&mut f.session, &f.store, ACCOUNT).await.unwrap();
    f.warm_up().await;
    let shift = |secs: i64| {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("UPDATE ews_folders SET listed_at = listed_at - ?1", [secs])
            .unwrap();
    };
    shift(24 * 60 * 60 - 60);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    shift(60);
    // Not while the user waits.
    f.opts.scheduled = false;
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    f.opts.scheduled = true;
    assert_eq!(f.pass().await.1, ["FindItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    // The clock was put back by a week.
    shift(-7 * 24 * 60 * 60);
    assert_eq!(f.pass().await.1, ["FindItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_sync_after_an_action_does_not_go_through_the_folder() {
    let mut f = Fixture::new(2).await;
    f.sync().await.unwrap();
    f.opts.scheduled = false;
    for _ in 0..2 {
        assert_eq!(f.pass().await.1, ["FindItem"]);
    }
    f.opts.scheduled = true;
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    f.opts.scheduled = false;
    f.on_server(|s| s.add("new", T0 + 10));
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "GetItem"]);
}

#[tokio::test]
async fn a_letter_deleted_below_the_window_goes_too() {
    let mut f = Fixture::warm_window(4).await;
    // As a server search leaves it.
    f.store.ews_set_window(ACCOUNT, INBOX, T0 + 3).unwrap();
    f.on_server(|s| s.delete("m2"));
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems"]);
    assert_eq!(report.removed, 1);
    assert_eq!(f.letters(), ["m3"]);
}

#[tokio::test]
async fn a_long_folder_is_gone_through_a_part_a_pass_and_stays_in_sync() {
    let mut f = Fixture::new(40).await;
    f.on_server(|s| s.page = 2);
    f.sync().await.unwrap();
    let count = |ops: &[String], op: &str| ops.iter().filter(|o| *o == op).count();

    let (_, ops) = f.pass().await;
    assert_eq!((count(&ops, "SyncFolderItems"), count(&ops, "FindItem")), (8, 1));
    f.on_server(|s| {
        s.add("during", T0 + 100);
        s.delete("m5");
    });
    let (report, ops) = f.pass().await;
    assert_eq!((count(&ops, "SyncFolderItems"), count(&ops, "FindItem")), (8, 1));
    assert_eq!((report.added, report.removed), (1, 1));

    // One letter arrives after the last page and before the listing, one after the listing.
    f.on_server(|s| {
        for _ in 0..4 {
            s.after.push_back(("SyncFolderItems", Box::new(|_| {})));
        }
        s.after
            .push_back(("SyncFolderItems", Box::new(|s| s.add("before", T0 + 101))));
        s.after.push_back(("FindItem", Box::new(|s| s.add("after", T0 + 102))));
    });
    let (report, ops) = f.pass().await;
    assert_eq!((count(&ops, "SyncFolderItems"), count(&ops, "FindItem")), (5, 1));
    assert_eq!(report.added, 1);
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "GetItem"]);
    assert_eq!(report.added, 1);
    let letters = f.letters();
    assert_eq!(letters[letters.len() - 3..], ["during", "before", "after"]);
    assert_eq!(letters.len(), 42);
    f.assert_whole();
}

#[tokio::test]
async fn a_listing_that_failed_does_not_end_the_building() {
    let mut f = Fixture::new(2).await;
    f.sync().await.unwrap();
    f.on_server(|s| s.cuts = vec![("FindItem", 0)]);
    assert!(f.sync().await.is_err());
    f.on_server(|s| s.add("new", T0 + 10));
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem", "GetItem"]);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    assert_eq!(f.letters(), ["m0", "m1", "new"]);
}

/// A letter deleted while the listing goes over its pages moves the next one up, past the
/// end of the page already read.
#[tokio::test]
async fn a_listing_that_shifted_under_the_reader_does_not_end_the_building() {
    let mut f = Fixture::new(1200).await;
    f.opts.initial_limit = 1200;
    f.sync().await.unwrap();
    f.on_server(|s| {
        s.after.push_back((
            "FindItem",
            Box::new(|s| {
                s.delete("m1199");
                s.delete("m1198");
            }),
        ));
    });
    let kept = |f: &Fixture| -> Vec<i64> {
        let rows = f.rows().into_iter();
        rows.filter(|r| !["m1198", "m1199"].contains(&r.subject.as_str()))
            .map(|r| r.id)
            .collect()
    };
    let before = kept(&f);
    let report = f.sync().await.unwrap();
    assert_eq!((report.added, report.removed), (0, 0));
    let report = f.sync().await.unwrap();
    assert_eq!((report.added, report.removed), (0, 2));
    assert_eq!(f.letters().len(), 1198);
    assert_eq!(kept(&f), before, "the same rows, with their bodies and marks");
    f.assert_whole();
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_server_without_the_operation_lists_its_folders_as_before() {
    let mut f = Fixture::new(2).await;
    f.on_server(|s| s.sync_refused = Some("ErrorInvalidOperation"));
    f.sync().await.unwrap();
    for n in 0..3 {
        f.on_server(|s| s.add(&format!("new{n}"), T0 + 10 + n));
        let (report, ops) = f.pass().await;
        assert_eq!(ops, ["SyncFolderItems", "FindItem", "GetItem"]);
        assert_eq!(report.added, 1);
    }
    // Refused after it worked: the folder is not left behind, and the state still holds.
    f.on_server(|s| s.sync_refused = None);
    f.warm_up().await;
    f.on_server(|s| {
        s.sync_refused = Some("ErrorInternalServerError");
        s.delete("m0");
    });
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem"]);
    f.on_server(|s| s.sync_refused = None);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    assert_eq!(f.letters(), ["m1", "new0", "new1", "new2"]);
}

#[tokio::test]
async fn changes_not_told_for_now_do_not_stop_the_mail() {
    for code in ["ErrorTimeoutExpired", "ErrorInternalServerTransientError"] {
        let mut f = Fixture::new(1).await;
        f.sync().await.unwrap();
        f.on_server(|s| {
            s.sync_refused = Some(code);
            s.add("a", T0 + 10);
        });
        assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem", "GetItem"]);

        f.reconnect().await;
        f.on_server(|s| s.sync_refused = None);
        f.warm_up().await;
        f.on_server(|s| {
            s.sync_refused = Some(code);
            s.add("b", T0 + 11);
        });
        assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem", "GetItem"]);

        f.reconnect().await;
        f.on_server(|s| {
            s.sync_refused = None;
            s.add("c", T0 + 12);
        });
        assert_eq!(f.pass().await.1, ["SyncFolderItems", "GetItem"]);
        assert_eq!(f.letters(), ["m0", "a", "b", "c"]);
    }
}

#[tokio::test]
async fn changes_that_never_come_are_not_waited_for_again_and_again() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| {
        s.dead = Some(("SyncFolderItems", Duration::from_millis(500)));
        s.add("a", T0 + 10);
    });
    assert_eq!(f.pass().await.1, ["SyncFolderItems", "FindItem", "GetItem"]);
    f.on_server(|s| s.add("b", T0 + 11));
    assert_eq!(f.pass().await.1, ["FindItem", "GetItem"]);
    assert_eq!(f.letters(), ["m0", "a", "b"]);
    f.on_server(|s| s.dead = None);
    f.reconnect().await;
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_busy_server_is_not_asked_further() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| s.sync_refused = Some("ErrorServerBusy"));
    assert!(f.sync().await.unwrap_err().is_busy());
    assert_eq!(f.on_server(Server::take_ops), ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_flag_still_on_its_way_to_the_server_is_kept() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| s.edit(Change::Read, "m0", |i| i.read = true));
    f.sync().await.unwrap();
    let uid = f.row("m0").uid;
    f.store
        .change_flags(ACCOUNT, INBOX, &[uid], FlagChange::Flagged(true))
        .unwrap();
    f.store
        .change_flags(ACCOUNT, INBOX, &[uid], FlagChange::Seen(true))
        .unwrap();
    f.on_server(|s| s.edit(Change::Read, "m0", |i| i.read = false));
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    assert!(f.row("m0").flags.seen && f.row("m0").flags.flagged);
    f.on_server(|s| s.edit(Change::Update, "m0", |_| {}));
    f.sync().await.unwrap();
    assert!(f.row("m0").flags.seen && f.row("m0").flags.flagged);
}

/// Nothing changed on the server, so it has nothing to tell: the flags are read once more.
#[tokio::test]
async fn a_flag_the_server_refused_goes_back() {
    let mut f = Fixture::warm(1).await;
    let uid = f.row("m0").uid;
    f.store
        .change_flags(ACCOUNT, INBOX, &[uid], FlagChange::Flagged(true))
        .unwrap();
    f.store.fail_flags(ACCOUNT, INBOX).unwrap();
    f.store.settle_flags(ACCOUNT, INBOX, &[uid]);
    assert_eq!(f.pass().await.1, ["FindItem"]);
    assert!(!f.row("m0").flags.flagged);
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_letter_the_server_cannot_give_is_asked_for_again_and_stops_nothing() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| {
        s.add("broken", T0 + 10);
        s.add("fine", T0 + 11);
        s.add("gone", T0 + 12);
        s.broken.insert("broken".into(), "ErrorItemCorrupt");
        s.broken.insert("gone".into(), "ErrorItemNotFound");
    });
    let (report, _) = f.pass().await;
    assert_eq!(report.added, 1);
    assert_eq!(f.letters(), ["m0", "fine"]);
    assert_eq!(f.store.missed_letters(ACCOUNT, INBOX).unwrap().len(), 1);

    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "GetItem"]);
    assert!(!report.changed());
    f.on_server(|s| s.broken.clear());
    let missed = f.store.missed_letters(ACCOUNT, INBOX).unwrap();
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems", "GetItem"]);
    assert_eq!(report.added, 1);
    assert_eq!([f.row("broken").uid], missed[..]);
    assert!(f.store.missed_letters(ACCOUNT, INBOX).unwrap().is_empty());
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_letter_never_given_is_forgotten_when_it_is_deleted() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| {
        s.add("broken", T0 + 10);
        s.broken.insert("broken".into(), "ErrorItemCorrupt");
    });
    f.sync().await.unwrap();
    f.on_server(|s| s.delete("broken"));
    f.sync().await.unwrap();
    assert!(f.store.missed_letters(ACCOUNT, INBOX).unwrap().is_empty());
    f.assert_whole();
    assert_eq!(f.pass().await.1, ["SyncFolderItems"]);
}

#[tokio::test]
async fn a_letter_not_given_for_now_keeps_the_page() {
    let mut f = Fixture::warm(1).await;
    f.on_server(|s| {
        s.add("a", T0 + 10);
        s.add("b", T0 + 11);
        s.broken.insert("a".into(), "ErrorMailboxStoreUnavailable");
    });
    assert!(matches!(f.sync().await, Err(Error::Ews { .. })));
    assert_eq!(f.letters(), ["m0"]);
    f.on_server(|s| s.broken.clear());
    assert_eq!(f.sync().await.unwrap().added, 2);
    assert_eq!(f.letters(), ["m0", "a", "b"]);
    assert!(f.store.missed_letters(ACCOUNT, INBOX).unwrap().is_empty());
}

/// The listing of a folder not asking for changes yet meets the same letter.
#[tokio::test]
async fn a_letter_the_server_cannot_give_does_not_keep_the_folder_from_its_state() {
    let mut f = Fixture::new(3).await;
    f.on_server(|s| {
        s.broken.insert("m1".into(), "ErrorItemCorrupt");
    });
    f.warm_up().await;
    assert_eq!(f.letters(), ["m0", "m2"]);
    f.on_server(|s| s.broken.clear());
    assert_eq!(f.sync().await.unwrap().added, 1);
    assert_eq!(f.letters(), ["m0", "m1", "m2"]);
    f.assert_whole();
}

/// Item ids differ in nothing but case.
#[tokio::test]
async fn item_ids_are_told_apart_by_case() {
    let mut f = Fixture::warm(0).await;
    f.on_server(|s| {
        s.add("aaA", T0);
        s.add("aAa", T0 + 1);
    });
    f.sync().await.unwrap();
    f.on_server(|s| s.delete("aAa"));
    f.sync().await.unwrap();
    assert_eq!(f.letters(), ["aaA"]);
}

#[tokio::test]
async fn a_letter_moved_away_and_back_is_one_letter() {
    let mut f = Fixture::warm(2).await;
    // A move gives the letter another item id.
    f.on_server(|s| {
        s.delete("m1");
        s.add("m1-back", T0 + 1);
    });
    let (report, _) = f.pass().await;
    assert_eq!((report.added, report.removed), (1, 1));
    assert_eq!(f.letters(), ["m0", "m1-back"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_calendar_item_that_arrives_as_a_change_is_not_cached() {
    let mut f = Fixture::warm(2).await;
    f.on_server(|s| s.add_of("meeting", T0 + 5, "CalendarItem"));
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems"]);
    assert_eq!((report.added, report.removed), (0, 0));
    assert_eq!(f.letters(), ["m0", "m1"]);
    // An update of it changes nothing either.
    f.on_server(|s| s.edit(Change::Update, "meeting", |i| i.read = true));
    assert_eq!(f.pass().await.0.updated, 0);
    assert_eq!(f.letters(), ["m0", "m1"]);
}

#[tokio::test]
async fn a_cached_letter_that_turns_into_a_calendar_item_is_dropped() {
    let mut f = Fixture::warm(2).await;
    f.on_server(|s| s.edit(Change::Update, "m1", |i| i.kind = "CalendarItem"));
    let (report, _) = f.pass().await;
    assert_eq!(report.removed, 1);
    assert_eq!(f.letters(), ["m0"]);
}

#[tokio::test]
async fn a_listing_does_not_cache_a_calendar_item_and_drops_a_cached_one() {
    let mut f = Fixture::new(3).await;
    f.on_server(|s| s.add_of("meeting", T0 + 5, "CalendarItem"));
    f.sync().await.unwrap();
    assert_eq!(f.letters(), ["m0", "m1", "m2"]);
    f.assert_whole();

    f.on_server(|s| s.items.iter_mut().find(|i| i.id == "m1").unwrap().kind = "CalendarItem");
    f.opts.scheduled = false;
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["FindItem"]);
    assert_eq!((report.added, report.removed), (0, 1));
    assert_eq!(f.letters(), ["m0", "m2"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_page_that_ends_with_a_calendar_item_does_not_break_the_paging() {
    let mut f = Fixture::new(0).await;
    f.on_server(|s| {
        s.list_page = 2;
        s.add_of("old", T0, "CalendarItem");
        s.add("m1", T0 + 1);
        s.add_of("mid", T0 + 2, "Contact");
        s.add("m3", T0 + 3);
        s.add_of("new", T0 + 4, "CalendarItem");
    });
    f.opts.initial_limit = 100;
    f.sync().await.unwrap();
    assert_eq!(f.letters(), ["m1", "m3"]);
    assert_eq!(f.store.ews_window(ACCOUNT, INBOX).unwrap(), 0);
    f.assert_whole();
}

#[tokio::test]
async fn a_calendar_item_in_the_window_leaves_the_window_as_it_was() {
    let mut f = Fixture::new(0).await;
    f.on_server(|s| {
        s.list_page = 2;
        s.add("m0", T0);
        s.add("m1", T0 + 1);
        s.add("m2", T0 + 2);
        s.add_of("new", T0 + 3, "CalendarItem");
    });
    f.opts.initial_limit = 2;
    f.sync().await.unwrap();
    // The window is cut at the raw list: the newest two items, one of them no letter.
    assert_eq!(f.letters(), ["m2"]);
    assert_eq!(f.store.ews_window(ACCOUNT, INBOX).unwrap(), T0 + 2);
    assert_eq!(f.load_older(2).await, 2);
    let mut letters = f.letters();
    letters.sort();
    assert_eq!(letters, ["m0", "m1", "m2"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_search_does_not_cache_a_calendar_item() {
    let mut f = Fixture::new(1).await;
    f.on_server(|s| s.add_of("meeting", T0 + 5, "CalendarItem"));
    f.sync().await.unwrap();
    let rows = ews::search_server(&mut f.session, &f.store, ACCOUNT, INBOX, "meeting")
        .await
        .unwrap();
    assert!(rows.is_empty());
    assert_eq!(f.letters(), ["m0"]);
}

#[tokio::test]
async fn emptying_a_folder_still_names_the_calendar_item() {
    let f = Fixture::new(1).await;
    f.on_server(|s| s.add_of("meeting", T0 + 5, "CalendarItem"));
    let mut session = connect(&f.config).await;
    let mut ids = ews::folder_item_ids(&mut session, &f.store, ACCOUNT, INBOX)
        .await
        .unwrap();
    ids.sort();
    assert_eq!(ids, ["m0", "meeting"]);
}

#[tokio::test]
async fn an_invitation_put_back_is_the_same_letter_for_the_changes_of_the_folder() {
    let mut f = Fixture::warm(1).await;
    let before = f.row("m0");
    ews::put_back_invitation(&mut f.session, &f.store, ACCOUNT, INBOX, before.uid)
        .await
        .unwrap();
    let (report, ops) = f.pass().await;
    assert_eq!(ops, ["SyncFolderItems"]);
    assert_eq!((report.added, report.removed), (0, 0));
    let after = f.row("m0");
    assert_eq!((after.id, after.uid), (before.id, before.uid));
    let known = f.store.ews_items(ACCOUNT, INBOX).unwrap();
    assert_eq!(known[0].1, "m0-moved");
}

/// A mailbox whose letter `m1` the cache knows by an id that came after the state of the inbox.
async fn with_a_letter_put_back() -> (Fixture, u32) {
    let mut f = Fixture::warm(2).await;
    f.store
        .ews_set_folders(ACCOUNT, &[(INBOX.into(), "I".into()), ("Archive".into(), "A".into())])
        .unwrap();
    let uid = f.row("m1").uid;
    ews::put_back_invitation(&mut f.session, &f.store, ACCOUNT, INBOX, uid)
        .await
        .unwrap();
    (f, uid)
}

async fn assert_gone(mut f: Fixture) {
    assert_eq!(f.letters(), ["m0"]);
    f.pass().await;
    assert_eq!(f.letters(), ["m0"]);
    f.assert_whole();
}

#[tokio::test]
async fn a_letter_the_state_does_not_know_leaves_the_folder_when_moved() {
    let (mut f, uid) = with_a_letter_put_back().await;
    ews::move_messages(&mut f.session, &f.store, ACCOUNT, INBOX, &[uid], "Archive")
        .await
        .unwrap();
    assert_gone(f).await;
}

#[tokio::test]
async fn a_letter_the_state_does_not_know_leaves_the_folder_when_moved_by_its_message_id() {
    let (mut f, uid) = with_a_letter_put_back().await;
    let message_id = f.store.find_by_uid(ACCOUNT, INBOX, uid).unwrap().unwrap().message_id;
    let message_ids = [message_id.unwrap()];
    let moved = ews::move_by_message_id(&mut f.session, &f.store, ACCOUNT, INBOX, &message_ids, "Archive", false)
        .await
        .unwrap();
    assert_eq!(moved, 1);
    assert_gone(f).await;
}

#[tokio::test]
async fn a_move_by_message_id_cut_short_counts_its_letters_when_run_again() {
    let (mut f, uid) = with_a_letter_put_back().await;
    let message_id = f.store.find_by_uid(ACCOUNT, INBOX, uid).unwrap().unwrap().message_id;
    let message_ids = [message_id.unwrap()];
    f.on_server(|s| s.cuts = vec![("UpdateItem", 0)]);
    let cut = ews::move_by_message_id(&mut f.session, &f.store, ACCOUNT, INBOX, &message_ids, "Archive", true).await;
    assert!(cut.unwrap_err().is_transient());
    let moved = ews::move_by_message_id(&mut f.session, &f.store, ACCOUNT, INBOX, &message_ids, "Archive", true)
        .await
        .unwrap();
    assert_eq!(moved, 1);
    assert_gone(f).await;
}

#[tokio::test]
async fn a_letter_the_state_does_not_know_leaves_the_folder_when_deleted() {
    let (mut f, uid) = with_a_letter_put_back().await;
    ews::delete_permanently(&mut f.session, &f.store, ACCOUNT, INBOX, &[uid])
        .await
        .unwrap();
    assert_gone(f).await;
}

#[tokio::test]
async fn an_answer_to_a_letter_the_server_does_not_have_takes_it_out_of_the_cache() {
    let mut f = Fixture::warm(2).await;
    let uid = f.row("m1").uid;
    f.on_server(|s| s.items.retain(|i| i.id != "m1"));
    let answer = ews::answer_meeting(&mut f.session, &f.store, ACCOUNT, INBOX, uid, Answer::Accepted).await;
    assert!(matches!(answer, Err(Error::NotFound)));
    assert_gone(f).await;
}
