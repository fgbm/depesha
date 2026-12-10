#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]
#![allow(dead_code, reason = "each test file uses its own part of these helpers")]

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use depesha_core::{
    account::{Security, ServerConfig},
    domain::{Addr, Flags, Folder, FolderRole},
    message::{index_text, parse_summary},
    store::{LetterId, MessageRow, NewMessage, Reader, Store},
};
use depesha_mcp::{
    BoxFuture, Call, CancellationToken, Change, Changed, Client, Drafted, Grant, Host, KeyGroup, KeyInfo, KeysChange,
    KeysDone, KeysNotDone, Mailbox, MailboxAdded, MailboxChange, MailboxDone, MailboxLink, MailboxOwn,
    MailboxSignatures, MailboxState, MailboxView, NewLetter, NewMailbox, NewServers, NotDone, Right, RuleChange,
    RuleDone, RuleView, Sender, Sent, Server, SettingsChange, SettingsDone, SettingsView, SignInChange,
    SignatureChange, SignatureDone, SignatureView, SignatureWrite, builtin_plugins, hash, no_signature,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

pub const TOKEN: &str = "dpsh_test-token";
/// Unix seconds: 2026-12-12 09:00 UTC.
pub const LEAVES: i64 = 1_797_066_000;

pub struct Fake {
    pub clients: Mutex<Vec<Client>>,
    pub calls: Mutex<Vec<Call>>,
    pub store: Store,
    reader: Mutex<Option<Arc<Reader>>>,
    downloads: Mutex<HashMap<i64, Result<Vec<u8>, String>>>,
    confirmed: Mutex<HashSet<String>>,
    /// UIDs of «INBOX» of mailbox `a` that the server loses while a letter is being downloaded.
    pub vanishing: Mutex<Vec<u32>>,
    /// What `change` was asked: the client, the rows' numbers, the change.
    pub changes: Mutex<Vec<(String, Vec<i64>, Change)>>,
    /// What `undo` was asked: the client, the action.
    pub undos: Mutex<Vec<(String, u64)>>,
    /// What `delete_drafts` was asked: the client, the rows' numbers.
    pub deletes: Mutex<Vec<(String, Vec<i64>)>>,
    /// The answer of `delete_drafts`; `None`: every draft moved, as action 1.
    pub deleted: Mutex<Option<Result<Changed, NotDone>>>,
    /// On: `delete_drafts` waits up to 5 s for its call to be cancelled, as for the user's answer.
    pub hold: Mutex<bool>,
    /// A held `delete_drafts` saw its call cancelled.
    pub withdrawn: Arc<AtomicBool>,
    /// What `delete_forever` was asked: the client, the rows' numbers.
    pub erases: Mutex<Vec<(String, Vec<i64>)>>,
    /// The answer of `delete_forever`; `None`: every letter erased.
    pub erased: Mutex<Option<Result<usize, NotDone>>>,
    /// What `send_draft` was asked: the client, the row's number.
    pub sends: Mutex<Vec<(String, i64)>>,
    /// The answer of `send_draft`; `None`: queued to leave at `LEAVES`.
    pub sent: Mutex<Option<Result<Sent, NotDone>>>,
    /// The answer of `change`; `None`: every letter changed, as action 1.
    pub answer: Mutex<Option<Result<Changed, String>>>,
    pub delay: Mutex<std::time::Duration>,
    /// Both mailboxes get this name when set.
    pub same_name: Mutex<Option<String>>,
    /// The client is revoked while a letter is being downloaded.
    pub revoke_in_raw: Mutex<bool>,
    /// The client is revoked while the settings are being read.
    pub revoke_in_settings: Mutex<bool>,
    /// What `draft` was asked: the client, the letter.
    pub drafts: Mutex<Vec<(String, NewLetter)>>,
    /// The answer of `draft`; `None`: saved, and the server does not show it.
    pub drafted: Mutex<Option<Result<Drafted, String>>>,
    /// On: the host gives `depesha://test/<mailbox>/<row number>` for any letter; off: none.
    pub links: Mutex<bool>,
    /// What `settings` answers; it holds closed keys too, which the server must not show.
    pub view: Mutex<SettingsView>,
    /// On: `settings` fails, as when the rules of contacts cannot be read.
    pub settings_unread: Mutex<bool>,
    /// What `change_settings` was asked: the client, the change.
    pub setting_changes: Mutex<Vec<(String, SettingsChange)>>,
    /// The answer of `change_settings`; `None`: everything asked changed, as action 3.
    pub settings_done: Mutex<Option<Result<SettingsDone, String>>>,
    /// What `write_signature` was asked: the client, the write.
    pub signature_writes: Mutex<Vec<(String, SignatureWrite)>>,
    /// What `delete_signature` was asked: the client, the mailbox, the id.
    pub signature_deletes: Mutex<Vec<(String, String, String)>>,
    /// The answer of `write_signature` and `delete_signature`; `None`: done as action 5, a new signature as `s3`,
    /// new letters getting "Work" and replies "Short"; an id `view` does not have is refused.
    pub signature_done: Mutex<Option<Result<SignatureDone, String>>>,
    /// What `set_contact_rule` was asked: the client, the rule.
    pub rule_changes: Mutex<Vec<(String, RuleChange)>>,
    /// The answer of `set_contact_rule`; `None`: changed as asked, as action 6.
    pub rule_done: Mutex<Option<Result<RuleDone, String>>>,
    /// What `keys` answers: the commands of `key_list`, or the window's silence.
    pub key_list: Mutex<Result<Vec<KeyInfo>, String>>,
    /// What `change_keys` was asked: the client, the change.
    pub key_changes: Mutex<Vec<(String, KeysChange)>>,
    /// The answer of `change_keys`; `None`: the keys as written, as action 9.
    pub keys_done: Mutex<Option<Result<KeysDone, KeysNotDone>>>,
    /// What `read_mailbox` was asked: the client, the mailbox.
    pub mailbox_reads: Mutex<Vec<(String, String)>>,
    /// What `change_mailbox` was asked: the client, the change.
    pub mailbox_changes: Mutex<Vec<(String, MailboxChange)>>,
    /// The answer of `change_mailbox`; `None`: every field given changed, as action 8.
    pub mailbox_done: Mutex<Option<Result<MailboxDone, String>>>,
    /// What `add_mailbox` was asked: the client, the mailbox.
    pub mailbox_adds: Mutex<Vec<(String, NewMailbox)>>,
    /// The answer of `add_mailbox`; `None`: added as `new-1`.
    pub mailbox_added: Mutex<Option<Result<MailboxAdded, String>>>,
    /// What `change_sign_in` was asked: the client, the change.
    pub sign_ins: Mutex<Vec<(String, SignInChange)>>,
    /// The answer of `change_sign_in`; `None`: changed without a question.
    pub signed_in: Mutex<Option<Result<bool, NotDone>>>,
    /// What `remove_mailbox` was asked: the client, the mailbox.
    pub mailbox_removes: Mutex<Vec<(String, String)>>,
    /// The answer of `remove_mailbox`; `None`: removed, its address `<id>@example.org`.
    pub mailbox_removed: Mutex<Option<Result<String, NotDone>>>,
    _dir: tempfile::TempDir,
}

/// What the host shows of mailbox `a` (IMAP, password saved, online) and `b` (Exchange, paused, no password).
pub fn mailbox_view(id: &str) -> MailboxView {
    let own = MailboxOwn {
        label: format!("Box {id}"),
        color: "#3f7cc4".into(),
        display_name: "Ivan Petrov".into(),
        save_sent_copy: true,
        quota_warn: true,
        ..MailboxOwn::default()
    };
    let mut view = MailboxView {
        address: format!("{id}@example.org"),
        own,
        link: MailboxLink::Password {
            imap: ServerConfig::new("imap.example.org", 993, Security::Tls),
            smtp: ServerConfig::new("smtp.example.org", 465, Security::Tls),
        },
        login: format!("{id}@example.org"),
        secret_saved: Some(true),
        state: MailboxState::Online,
        error: None,
    };
    if id == "b" {
        view.link = MailboxLink::Exchange {
            url: "https://mail.example.org/EWS/Exchange.asmx".into(),
        };
        view.secret_saved = Some(false);
        view.state = MailboxState::Paused;
        view.error = Some("No saved password: enter it in the account settings".into());
    }
    view
}

/// The names of the fields a change gives, in the order of the tool's arguments.
pub fn given(change: &MailboxChange) -> Vec<String> {
    [
        ("label", change.label.is_some()),
        ("color", change.color.is_some()),
        ("display_name", change.display_name.is_some()),
        ("save_sent_copy", change.save_sent_copy.is_some()),
        ("compose_format", change.compose_format.is_some()),
        ("letter_view", change.letter_view.is_some()),
        ("waiting", change.waiting.is_some()),
        ("trust_by_address", change.trust_by_address.is_some()),
        ("quota_warn", change.quota_warn.is_some()),
        ("quota_limit_mb", change.quota_limit_mb.is_some()),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(name, _)| name.to_owned())
    .collect()
}

/// A secret of a closed setting, which no answer may carry.
pub const CLOSED_SECRET: &str = "hunter2-oauth";

fn settings_view() -> SettingsView {
    let values = serde_json::json!({
        "undo_send_secs": 10, "notify": "people", "dnd_until": 0, "threads": true, "bulk_ask_above": 20,
        "theme": "system", "default_account_id": null, "day_start": "9:00", "work_days": [1, 2, 3, 4, 5],
        "quota_levels": [90, 95], "oauth_clients": { "google": { "secret": CLOSED_SECRET } },
        "attachments_dir": "/home/user/secret", "updates": "auto"
    });
    SettingsView {
        values: values.as_object().unwrap().clone(),
        plugins: builtin_plugins()
            .unwrap()
            .iter()
            .map(|p| (p.id.clone(), !p.default_off))
            .collect(),
        // The host gives only the client's mailboxes; `b` is here to show the server leaves it out too.
        signatures: vec![
            MailboxSignatures {
                account_id: "a".into(),
                address: "a@example.org".into(),
                list: vec![
                    signature("s1", "Work", "Ivan Petrov\nAcme", true, false),
                    signature("s2", "Short", "Ivan", false, true),
                ],
            },
            MailboxSignatures {
                account_id: "b".into(),
                address: "b@example.org".into(),
                list: vec![signature("s1", "Secret of b", "B only", true, true)],
            },
        ],
        rules: vec![
            RuleView {
                email: "bob@example.org".into(),
                format: "plain".into(),
                view: String::new(),
            },
            RuleView {
                email: "eve@example.org".into(),
                format: String::new(),
                view: "text".into(),
            },
        ],
    }
}

fn key(id: &str, title: &str, keys: &[&str], defaults: &[&str], group: KeyGroup) -> KeyInfo {
    let owned = |list: &[&str]| list.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
    KeyInfo {
        id: id.into(),
        title: title.into(),
        keys: owned(keys),
        defaults: owned(defaults),
        group,
        locked: false,
        changed: keys != defaults,
    }
}

/// What the main window lists: the palette is locked, «Reply all» was changed, «Snooze» is a plugin's.
pub fn key_list() -> Vec<KeyInfo> {
    let mut palette = key(
        "core.palette",
        "Command palette",
        &["Mod+k"],
        &["Mod+k"],
        KeyGroup::Everywhere,
    );
    palette.locked = true;
    vec![
        key("core.reply", "Reply", &["r"], &["r"], KeyGroup::List),
        palette,
        key("core.send", "Send", &["Mod+Enter"], &["Mod+Enter"], KeyGroup::Compose),
        key("core.reply-all", "Reply all", &["Shift+r"], &["a"], KeyGroup::List),
        key("snooze.open", "Snooze\u{202E}", &["h"], &["h"], KeyGroup::List),
        key("core.print", "Print", &[], &[], KeyGroup::Other),
    ]
}

/// The roles the fake answers a signature call with.
pub fn roles() -> SignatureDone {
    SignatureDone {
        new_letters: Some("Work".into()),
        replies: Some("Short".into()),
        ..SignatureDone::default()
    }
}

fn signature(id: &str, name: &str, text: &str, for_new: bool, for_replies: bool) -> SignatureView {
    SignatureView {
        id: id.into(),
        name: name.into(),
        text: text.into(),
        for_new,
        for_replies,
    }
}

fn folder(name: &str, role: Option<FolderRole>) -> Folder {
    Folder {
        name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role,
        selectable: true,
        hidden: false,
    }
}

impl Fake {
    /// Mailboxes `a` and `b` both exist; the client may see `accounts`.
    pub fn new(accounts: &[&str]) -> Arc<Self> {
        Self::with(accounts, &[Right::Read])
    }

    pub fn writer(accounts: &[&str]) -> Arc<Self> {
        Self::with(accounts, &[Right::Read, Right::Order, Right::Drafts])
    }

    /// A client with only the right to settings, besides reading.
    pub fn settings(accounts: &[&str]) -> Arc<Self> {
        Self::with(accounts, &[Right::Read, Right::Settings])
    }

    /// A client with only the right to mailboxes, besides reading.
    pub fn mailboxes(accounts: &[&str]) -> Arc<Self> {
        Self::with(accounts, &[Right::Read, Right::Mailboxes])
    }

    /// Mailboxes have Drafts and Snoozed too when the client has a right beyond reading.
    pub fn with(accounts: &[&str], rights: &[Right]) -> Arc<Self> {
        let writing = rights.iter().any(|right| *right != Right::Read);
        let dir = tempfile::tempdir().unwrap();
        let path: PathBuf = dir.path().join("cache.db");
        let store = Store::open(&path).unwrap();
        for id in ["a", "b"] {
            let mut folders = vec![
                folder("INBOX", Some(FolderRole::Inbox)),
                folder("Archive", Some(FolderRole::Archive)),
                folder("Sent", Some(FolderRole::Sent)),
                folder("Trash", Some(FolderRole::Trash)),
                folder("Spam", Some(FolderRole::Junk)),
                folder("Calendar", None),
                folder("Noselect", None),
                folder("Работа", None),
            ];
            folders[5].hidden = true;
            folders[6].selectable = false;
            folders[7].name = "Work".into();
            if writing {
                folders.push(folder("Drafts", Some(FolderRole::Drafts)));
                folders.push(folder("Snoozed", Some(FolderRole::Snoozed)));
            }
            store.replace_folders(id, &folders).unwrap();
        }
        let reader = Arc::new(Reader::open(&path).unwrap());
        Arc::new(Self {
            clients: Mutex::new(vec![Client {
                id: "c1".into(),
                name: "Agent".into(),
                rights: rights.to_vec(),
                accounts: accounts.iter().map(|a| (*a).to_owned()).collect(),
                token_hash: hash(TOKEN),
                created_at: 0,
            }]),
            calls: Mutex::new(vec![]),
            store,
            reader: Mutex::new(Some(reader)),
            downloads: Mutex::new(HashMap::new()),
            confirmed: Mutex::new(HashSet::new()),
            vanishing: Mutex::new(Vec::new()),
            changes: Mutex::new(Vec::new()),
            undos: Mutex::new(Vec::new()),
            deletes: Mutex::new(Vec::new()),
            deleted: Mutex::new(None),
            hold: Mutex::new(false),
            withdrawn: Arc::new(AtomicBool::new(false)),
            erases: Mutex::new(Vec::new()),
            erased: Mutex::new(None),
            sends: Mutex::new(Vec::new()),
            sent: Mutex::new(None),
            answer: Mutex::new(None),
            delay: Mutex::new(std::time::Duration::ZERO),
            same_name: Mutex::new(None),
            revoke_in_raw: Mutex::new(false),
            revoke_in_settings: Mutex::new(false),
            drafts: Mutex::new(Vec::new()),
            drafted: Mutex::new(None),
            links: Mutex::new(true),
            view: Mutex::new(settings_view()),
            settings_unread: Mutex::new(false),
            setting_changes: Mutex::new(Vec::new()),
            settings_done: Mutex::new(None),
            signature_writes: Mutex::new(Vec::new()),
            signature_deletes: Mutex::new(Vec::new()),
            signature_done: Mutex::new(None),
            rule_changes: Mutex::new(Vec::new()),
            rule_done: Mutex::new(None),
            key_list: Mutex::new(Ok(key_list())),
            key_changes: Mutex::new(Vec::new()),
            keys_done: Mutex::new(None),
            mailbox_reads: Mutex::new(Vec::new()),
            mailbox_changes: Mutex::new(Vec::new()),
            mailbox_done: Mutex::new(None),
            mailbox_adds: Mutex::new(Vec::new()),
            mailbox_added: Mutex::new(None),
            sign_ins: Mutex::new(Vec::new()),
            signed_in: Mutex::new(None),
            mailbox_removes: Mutex::new(Vec::new()),
            mailbox_removed: Mutex::new(None),
            _dir: dir,
        })
    }

    pub fn lock(&self) {
        *self.reader.lock().unwrap() = None;
    }

    /// The name of a signature of `view`, or the host's refusal of an id the mailbox does not have.
    fn signature_named(&self, account_id: &str, id: &str) -> Result<String, String> {
        let view = self.view.lock().unwrap();
        let mailbox = view.signatures.iter().find(|m| m.account_id == account_id);
        mailbox
            .and_then(|m| m.list.iter().find(|s| s.id == id))
            .map(|s| s.name.clone())
            .ok_or_else(|| no_signature(id, mailbox.map_or("", |m| m.address.as_str())))
    }

    pub fn confirm(&self, email: &str) {
        self.confirmed.lock().unwrap().insert(email.to_owned());
    }

    /// Puts a letter into the cache; the body is cached, comes from `raw`, or fails, as `body` says.
    pub fn put(&self, account: &str, folder: &str, uid: u32, raw: &[u8], body: Body) -> i64 {
        self.put_with(account, folder, uid, raw, body, Flags::default(), Vec::new())
    }

    #[allow(clippy::too_many_arguments, reason = "a fixture: every column a test varies")]
    pub fn put_with(
        &self,
        account: &str,
        folder: &str,
        uid: u32,
        raw: &[u8],
        body: Body,
        flags: Flags,
        keywords: Vec<String>,
    ) -> i64 {
        let summary = parse_summary(raw);
        let msg = NewMessage {
            uid,
            summary: &summary,
            fallback_date: 0,
            size: u32::try_from(raw.len()).unwrap(),
            flags,
            keywords,
        };
        let id = self.store.insert_message(account, folder, &msg).unwrap();
        match body {
            Body::Cached => self.store.save_body(id, raw, &index_text(raw)).unwrap(),
            Body::Download => {
                self.downloads.lock().unwrap().insert(id, Ok(raw.to_vec()));
            }
            Body::Fails(why) => {
                self.downloads.lock().unwrap().insert(id, Err(why.to_owned()));
            }
        }
        id
    }

    pub fn row(&self, account: &str, folder: &str, message_id: &str) -> MessageRow {
        self.store
            .find_by_message_id(account, folder, message_id)
            .unwrap()
            .unwrap()
    }

    pub fn id(&self, account: &str, folder: &str, message_id: &str) -> String {
        LetterId::of(&self.row(account, folder, message_id)).to_string()
    }
}

#[derive(Clone, Copy)]
pub enum Body {
    Cached,
    Download,
    Fails(&'static str),
}

impl Host for Fake {
    fn clients(&self) -> Vec<Client> {
        self.clients.lock().unwrap().clone()
    }
    fn mailboxes(&self) -> Vec<Mailbox> {
        ["a", "b"]
            .iter()
            .map(|id| Mailbox {
                id: (*id).into(),
                name: self
                    .same_name
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| format!("Box {id}")),
                email: format!("{id}@example.org"),
            })
            .collect()
    }
    fn called(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }
    fn reader(&self) -> Option<Arc<Reader>> {
        self.reader.lock().unwrap().clone()
    }
    fn raw(&self, row: &MessageRow) -> BoxFuture<Result<Vec<u8>, String>> {
        let found = self.downloads.lock().unwrap().get(&row.id).cloned();
        if *self.revoke_in_raw.lock().unwrap() {
            self.clients.lock().unwrap().clear();
        }
        self.store
            .remove_uids("a", "INBOX", &self.vanishing.lock().unwrap())
            .unwrap();
        Box::pin(async move { found.unwrap_or_else(|| Err("no such download".into())) })
    }
    fn change(&self, client: &Grant, rows: Vec<MessageRow>, change: Change) -> BoxFuture<Result<Changed, String>> {
        self.changes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), rows.iter().map(|r| r.id).collect(), change));
        let answer = self.answer.lock().unwrap().clone().unwrap_or({
            Ok(Changed {
                letters: rows.len(),
                action: Some(1),
                left: None,
                asked: false,
            })
        });
        let delay = *self.delay.lock().unwrap();
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            answer
        })
    }
    fn delete_drafts(
        &self,
        client: &Grant,
        rows: Vec<MessageRow>,
        cancelled: CancellationToken,
    ) -> BoxFuture<Result<Changed, NotDone>> {
        self.deletes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), rows.iter().map(|r| r.id).collect()));
        let answer = self.deleted.lock().unwrap().clone().unwrap_or(Ok(Changed {
            letters: rows.len(),
            action: Some(1),
            left: None,
            asked: false,
        }));
        let (hold, withdrawn) = (*self.hold.lock().unwrap(), self.withdrawn.clone());
        Box::pin(async move {
            if hold
                && tokio::time::timeout(Duration::from_secs(5), cancelled.cancelled())
                    .await
                    .is_ok()
            {
                withdrawn.store(true, Ordering::SeqCst);
                return Err(NotDone::Unanswered);
            }
            answer
        })
    }
    fn delete_forever(
        &self,
        client: &Grant,
        rows: Vec<MessageRow>,
        _cancelled: CancellationToken,
    ) -> BoxFuture<Result<usize, NotDone>> {
        self.erases
            .lock()
            .unwrap()
            .push((client.client_id.clone(), rows.iter().map(|r| r.id).collect()));
        let answer = self.erased.lock().unwrap().clone().unwrap_or(Ok(rows.len()));
        Box::pin(async move { answer })
    }
    fn send_draft(
        &self,
        client: &Grant,
        row: MessageRow,
        _cancelled: CancellationToken,
    ) -> BoxFuture<Result<Sent, NotDone>> {
        self.sends.lock().unwrap().push((client.client_id.clone(), row.id));
        let answer = self.sent.lock().unwrap().clone().unwrap_or(Ok(Sent {
            at: LEAVES,
            to: vec!["bob@example.org".into()],
        }));
        Box::pin(async move { answer })
    }
    fn undo(&self, client: &Grant, action: u64) -> BoxFuture<Result<(), String>> {
        self.undos.lock().unwrap().push((client.client_id.clone(), action));
        Box::pin(async { Ok(()) })
    }
    fn draft(&self, client: &Grant, letter: NewLetter) -> BoxFuture<Result<Drafted, String>> {
        self.drafts.lock().unwrap().push((client.client_id.clone(), letter));
        let answer = self
            .drafted
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Ok(Drafted { row: None, old: None }));
        Box::pin(async move { answer })
    }
    fn link(&self, row: &MessageRow) -> Option<String> {
        (*self.links.lock().unwrap()).then(|| format!("depesha://test/{}/{}", row.account_id, row.id))
    }
    fn settings(&self, _client: &Grant) -> BoxFuture<Result<SettingsView, String>> {
        if *self.revoke_in_settings.lock().unwrap() {
            self.clients.lock().unwrap().clear();
        }
        let view = if *self.settings_unread.lock().unwrap() {
            Err("The settings could not be read.".to_owned())
        } else {
            Ok(self.view.lock().unwrap().clone())
        };
        Box::pin(async move { view })
    }
    fn change_settings(&self, client: &Grant, change: SettingsChange) -> BoxFuture<Result<SettingsDone, String>> {
        let answer = self.settings_done.lock().unwrap().clone().unwrap_or_else(|| {
            Ok(SettingsDone {
                action: Some(3),
                settings: change.settings.iter().map(|(key, _)| key.clone()).collect(),
                plugins: change.plugins.clone(),
            })
        });
        self.setting_changes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), change));
        Box::pin(async move { answer })
    }
    fn write_signature(&self, client: &Grant, write: SignatureWrite) -> BoxFuture<Result<SignatureDone, String>> {
        let known = write
            .id
            .as_ref()
            .map_or(Ok(None), |id| self.signature_named(&write.account_id, id).map(Some));
        let answer = self.signature_done.lock().unwrap().clone().unwrap_or_else(|| {
            known.map(|stored| SignatureDone {
                action: Some(5),
                change: Some(if write.id.is_some() {
                    SignatureChange::Changed
                } else {
                    SignatureChange::Added
                }),
                id: write.id.clone().unwrap_or_else(|| "s3".into()),
                name: write.name.clone().or(stored).unwrap_or_default(),
                ..roles()
            })
        });
        self.signature_writes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), write));
        Box::pin(async move { answer })
    }
    fn delete_signature(
        &self,
        client: &Grant,
        account_id: String,
        id: String,
    ) -> BoxFuture<Result<SignatureDone, String>> {
        let known = self.signature_named(&account_id, &id);
        let answer = self.signature_done.lock().unwrap().clone().unwrap_or_else(|| {
            known.map(|name| SignatureDone {
                action: Some(5),
                change: Some(SignatureChange::Deleted),
                id: id.clone(),
                name,
                ..roles()
            })
        });
        self.signature_deletes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), account_id, id));
        Box::pin(async move { answer })
    }
    fn set_contact_rule(&self, client: &Grant, rule: RuleChange) -> BoxFuture<Result<RuleDone, String>> {
        let answer = self.rule_done.lock().unwrap().clone().unwrap_or_else(|| {
            Ok(RuleDone {
                action: Some(6),
                changed: true,
                format: rule.format.clone().unwrap_or_default(),
                view: rule.view.clone().unwrap_or_default(),
            })
        });
        self.rule_changes.lock().unwrap().push((client.client_id.clone(), rule));
        Box::pin(async move { answer })
    }
    fn keys(&self, _client: &Grant) -> BoxFuture<Result<Vec<KeyInfo>, String>> {
        let answer = self.key_list.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
    fn change_keys(&self, client: &Grant, change: KeysChange) -> BoxFuture<Result<KeysDone, KeysNotDone>> {
        let answer = self.keys_done.lock().unwrap().clone().unwrap_or_else(|| {
            Ok(KeysDone {
                action: Some(9),
                keys: change.keys.clone(),
            })
        });
        self.key_changes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), change));
        Box::pin(async move { answer })
    }
    fn read_mailbox(&self, client: &Grant, account_id: String) -> BoxFuture<Result<MailboxView, String>> {
        let view = mailbox_view(&account_id);
        self.mailbox_reads
            .lock()
            .unwrap()
            .push((client.client_id.clone(), account_id));
        Box::pin(async move { Ok(view) })
    }
    fn change_mailbox(&self, client: &Grant, change: MailboxChange) -> BoxFuture<Result<MailboxDone, String>> {
        let answer = self.mailbox_done.lock().unwrap().clone().unwrap_or_else(|| {
            Ok(MailboxDone {
                action: Some(8),
                fields: given(&change),
            })
        });
        self.mailbox_changes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), change));
        Box::pin(async move { answer })
    }
    fn add_mailbox(&self, client: &Grant, new: NewMailbox) -> BoxFuture<Result<MailboxAdded, String>> {
        let answer = self.mailbox_added.lock().unwrap().clone().unwrap_or_else(|| {
            Ok(MailboxAdded {
                account_id: "new-1".into(),
                address: new.email.clone(),
                exchange: matches!(new.servers, NewServers::Exchange { .. }),
                given: true,
            })
        });
        self.mailbox_adds.lock().unwrap().push((client.client_id.clone(), new));
        Box::pin(async move { answer })
    }
    fn change_sign_in(
        &self,
        client: &Grant,
        change: SignInChange,
        _cancelled: CancellationToken,
    ) -> BoxFuture<Result<bool, NotDone>> {
        let answer = self.signed_in.lock().unwrap().clone().unwrap_or(Ok(false));
        self.sign_ins.lock().unwrap().push((client.client_id.clone(), change));
        Box::pin(async move { answer })
    }
    fn remove_mailbox(
        &self,
        client: &Grant,
        account_id: String,
        _cancelled: CancellationToken,
    ) -> BoxFuture<Result<String, NotDone>> {
        let answer = self
            .mailbox_removed
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Ok(format!("{account_id}@example.org")));
        self.mailbox_removes
            .lock()
            .unwrap()
            .push((client.client_id.clone(), account_id));
        Box::pin(async move { answer })
    }
    fn sender(&self, row: &MessageRow, _raw: &[u8]) -> Sender {
        match &row.from {
            _ if row.folder == "Sent" => Sender::User,
            _ if row.folder == "Drafts" => Sender::Draft,
            Some(Addr { email, .. }) if self.confirmed.lock().unwrap().contains(email) => Sender::Confirmed,
            _ => Sender::Unconfirmed,
        }
    }
}

pub struct Reply {
    pub status: u16,
    pub head: String,
    pub body: String,
}

/// A request with its headers and body, as it goes over the wire.
pub fn request(addr: SocketAddr, method: &str, headers: &[(&str, &str)], body: &str) -> String {
    let mut text = format!(
        "{method} /mcp HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        text.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        text.push_str(&format!("{k}: {v}\r\n"));
    }
    text.push_str("\r\n");
    text.push_str(body);
    text
}

pub async fn send(addr: SocketAddr, method: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let text = request(addr, method, headers, body);
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let status = raw.split(' ').nth(1).unwrap().parse().unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    Reply {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

pub fn auth() -> (&'static str, String) {
    ("Authorization", format!("Bearer {TOKEN}"))
}

pub async fn rpc(addr: SocketAddr, extra: &[(&str, &str)], body: &str) -> Reply {
    let (k, v) = auth();
    let mut headers = vec![
        (k, v.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    headers.extend_from_slice(extra);
    send(addr, "POST", &headers, body).await
}

pub fn json_of(reply: &Reply) -> serde_json::Value {
    let start = reply.body.find('{').unwrap();
    let end = reply.body.rfind('}').unwrap();
    serde_json::from_str(&reply.body[start..=end]).unwrap()
}

const META_2026: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"t","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}}"#;

pub fn stateless(method: &str, extra_params: &str) -> (String, Vec<(&'static str, String)>) {
    let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{{extra_params}{META_2026}}}}}"#);
    (
        body,
        vec![
            ("MCP-Protocol-Version", "2026-07-28".into()),
            ("Mcp-Method", method.to_owned()),
        ],
    )
}

pub async fn call_stateless(addr: SocketAddr, method: &str, params: &str) -> Reply {
    let (body, headers) = stateless(method, params);
    let mut headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    if let Some(name) = params
        .strip_prefix(r#""name":""#)
        .and_then(|rest| rest.split('"').next())
    {
        headers.push(("Mcp-Name", name));
    }
    rpc(addr, &headers, &body).await
}

pub async fn start(fake: &Arc<Fake>) -> Server {
    Server::start(fake.clone(), 0).await.unwrap()
}

/// What a tool answered: its blocks, and the text of the first one.
pub struct Tool {
    pub error: bool,
    pub text: String,
    pub blocks: Vec<serde_json::Value>,
}

pub async fn tool(addr: SocketAddr, name: &str, arguments: &str) -> Tool {
    let params = format!(r#""name":"{name}","arguments":{arguments},"#);
    let reply = call_stateless(addr, "tools/call", &params).await;
    let value = json_of(&reply);
    let result = &value["result"];
    let blocks = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{value}"))
        .clone();
    Tool {
        error: result["isError"].as_bool().unwrap_or(false),
        text: blocks[0]["text"].as_str().unwrap_or_default().to_owned(),
        blocks,
    }
}

impl Tool {
    pub fn json(&self) -> serde_json::Value {
        assert!(!self.error, "{}", self.text);
        serde_json::from_str(&self.text).unwrap()
    }
}

pub const NO_LETTER: &str = "No such letter, or you may not see it. Search again.";
pub const LOCKED: &str = "Depesha is locked or still starting. Try again later.";
pub const NO_MAILBOX: &str = "No such mailbox, or you may not see it. Call list_mailboxes.";

/// A letter as the server hands it over; `day` of December 2026 orders letters.
pub fn letter(from: &str, subject: &str, message_id: &str, in_reply_to: Option<&str>, day: u32, body: &str) -> Vec<u8> {
    let reply = in_reply_to.map_or(String::new(), |id| {
        format!("In-Reply-To: <{id}>\r\nReferences: <{id}>\r\n")
    });
    format!(
        "From: {from}\r\nTo: Box a <a@example.org>\r\nSubject: {subject}\r\nMessage-ID: <{message_id}>\r\n{reply}\
         Date: {day} Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

pub struct Part<'a> {
    pub name: &'a str,
    pub mime: &'a str,
    pub bytes: &'a [u8],
}

pub fn with_files(from: &str, subject: &str, message_id: &str, day: u32, body: &str, files: &[Part<'_>]) -> Vec<u8> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut out = format!(
        "From: {from}\r\nTo: Box a <a@example.org>\r\nSubject: {subject}\r\nMessage-ID: <{message_id}>\r\n\
         Date: {day} Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"bd\"\r\n\r\n\
         --bd\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    );
    for file in files {
        let data = STANDARD.encode(file.bytes);
        let wrapped: Vec<&str> = data
            .as_bytes()
            .chunks(76)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        out.push_str(&format!(
            "--bd\r\nContent-Type: {}; name=\"{}\"\r\nContent-Disposition: attachment; filename=\"{}\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            file.mime,
            file.name,
            file.name,
            wrapped.join("\r\n")
        ));
    }
    out.push_str("--bd--\r\n");
    out.into_bytes()
}
