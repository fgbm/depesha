//! The calendar folders of an Exchange mailbox, and the meetings of one of them for a window:
//! one `FindItem` with a `CalendarView`, then a `GetItem` of the bodies not read before. A fake
//! Exchange on a local socket; no stand needed.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use depesha_calendar::caldav::Calendar;
use depesha_calendar::ews::Bodies;
use depesha_calendar::{Event, Mine, ews};
use depesha_core::account::{Credentials, EwsConfig};
use depesha_core::calendar::{Party, Wall};
use depesha_core::ews::{Session, escape};
use depesha_core::{Error, Say};
use roxmltree::{Document, Node};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const ACCOUNT: &str = "acc";

/// What the fake answers a `FindItem` with.
enum Find {
    /// The `CalendarItem` elements of the view.
    Items(String),
    /// The same, in a view that says it was cut short of its last item.
    Cut(String),
    /// A `Success` message without its `RootFolder`.
    NoRoot,
    /// A `ResponseClass="Error"` message with this code.
    Refused(&'static str),
}

/// A folder under the top of the mail.
struct Folder {
    id: &'static str,
    parent: &'static str,
    name: &'static str,
    class: &'static str,
}

/// The folders of the mailbox as its server lists them.
#[derive(Default)]
struct Folders {
    /// The ids `GetFolder` gives the well-known names; a name left out gets `ErrorFolderNotFound`.
    known: Vec<(&'static str, &'static str)>,
    /// Every folder under the top of the mail, in the server's order.
    tree: Vec<Folder>,
    /// Folders on one page of `FindFolder`; all of them when 0.
    page: usize,
}

struct Server {
    find: Find,
    folders: Folders,
    /// Every operation asked for, in order.
    ops: Vec<String>,
    /// Each `FindItem` as it came, envelope and all, to parse with its namespaces.
    finds: Vec<String>,
    /// Each `GetFolder` and `FindFolder` but the login's, the same way.
    folder_asks: Vec<String>,
    /// The text bodies `GetItem` gives, by item id; an item not here has an empty one.
    bodies: Vec<(String, String)>,
    /// The `SkypeTeamsMeetingUrl` property `GetItem` gives, by item id.
    teams: Vec<(String, String)>,
    /// Items `GetItem` refuses, each with its code.
    refused: Vec<(String, &'static str)>,
    /// The code of a SOAP fault the whole `GetItem` is refused with.
    get_fault: Option<&'static str>,
    /// `GetItem` answers for one item fewer than it was asked.
    get_short: bool,
    /// Each `GetItem` as it came.
    gets: Vec<String>,
    /// More properties `GetItem` gives, by item id, as their XML.
    items: Vec<(String, String)>,
    /// Items `GetItem` gives as letters, not meetings.
    letters: Vec<String>,
    /// Items `DeleteItem` refuses, each with its code.
    undeletable: Vec<(String, &'static str)>,
    /// Each `DeleteItem` as it came.
    deletes: Vec<String>,
    /// A `DeleteItem` is read and its connection closed without an answer.
    silent_deletes: bool,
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

fn root(last: &str, items: &str) -> String {
    format!(
        r#"<m:RootFolder TotalItemsInView="1" IncludesLastItemInRange="{last}"><t:Items>{items}</t:Items></m:RootFolder>"#
    )
}

fn el<'a, 'i>(doc: &'a Document<'i>, name: &str) -> Option<Node<'a, 'i>> {
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}

/// Exchange gives a calendar folder as `CalendarFolder`, a mail folder as `Folder`.
fn folder_element(f: &Folder) -> String {
    let tag = if f.class.starts_with("IPF.Appointment") {
        "CalendarFolder"
    } else {
        "Folder"
    };
    format!(
        r#"<t:{tag}><t:FolderId Id="{}" ChangeKey="CK"/><t:ParentFolderId Id="{}" ChangeKey="CK"/><t:FolderClass>{}</t:FolderClass><t:DisplayName>{}</t:DisplayName></t:{tag}>"#,
        f.id, f.parent, f.class, f.name
    )
}

/// The `Id`s of the `ItemId`s a request names, in order.
fn item_ids<'a>(doc: &'a Document<'_>) -> Vec<&'a str> {
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "ItemId")
        .filter_map(|n| n.attribute("Id"))
        .collect()
}

fn get_item(server: &Server, doc: &Document<'_>) -> String {
    let op = "GetItem";
    let mut ids = item_ids(doc);
    if server.get_short {
        ids.pop();
    }
    ids.into_iter()
        .map(|id| {
            if let Some((_, code)) = server.refused.iter().find(|(of, _)| of == id) {
                return err(op, code);
            }
            let body = match server.bodies.iter().find(|(of, _)| of == id) {
                Some((_, text)) => format!(r#"<t:Body BodyType="Text">{}</t:Body>"#, escape(text)),
                None => r#"<t:Body BodyType="Text"/>"#.to_owned(),
            };
            let teams = match server.teams.iter().find(|(of, _)| of == id) {
                Some((_, link)) => format!(
                    r#"<t:ExtendedProperty><t:ExtendedFieldURI DistinguishedPropertySetId="PublicStrings" PropertyName="SkypeTeamsMeetingUrl" PropertyType="String"/><t:Value>{}</t:Value></t:ExtendedProperty>"#,
                    escape(link)
                ),
                None => String::new(),
            };
            let more = match server.items.iter().find(|(of, _)| of == id) {
                Some((_, xml)) => xml.as_str(),
                None => "",
            };
            let tag = if server.letters.iter().any(|of| of == id) {
                "Message"
            } else {
                "CalendarItem"
            };
            let id = escape(id);
            ok(
                op,
                &format!(r#"<m:Items><t:{tag}><t:ItemId Id="{id}" ChangeKey="CK-{id}"/>{body}{teams}{more}</t:{tag}></m:Items>"#),
            )
        })
        .collect()
}

/// One message for each item a `DeleteItem` names, by `ItemId` or by the occurrence of a series.
fn delete_item(server: &Server, doc: &Document<'_>) -> String {
    let op = "DeleteItem";
    doc.descendants()
        .filter(|n| n.is_element() && matches!(n.tag_name().name(), "ItemId" | "RecurringMasterItemId"))
        .filter_map(|n| n.attribute("Id").or_else(|| n.attribute("OccurrenceId")))
        .map(|id| match server.undeletable.iter().find(|(of, _)| of == id) {
            Some((_, code)) => err(op, code),
            None => ok(op, ""),
        })
        .collect()
}

/// A SOAP fault with this code: Exchange refused the whole request, not one of its items.
fn fault(code: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault><faultcode xmlns:a="http://schemas.microsoft.com/exchange/services/2006/types">a:{code}</faultcode><faultstring>no</faultstring><detail><e:ResponseCode xmlns:e="http://schemas.microsoft.com/exchange/services/2006/errors">{code}</e:ResponseCode></detail></s:Fault></s:Body></s:Envelope>"#
    )
}

/// The `Id`s of the `DistinguishedFolderId`s a request names, in order.
fn distinguished<'a>(doc: &'a Document<'_>) -> Vec<&'a str> {
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "DistinguishedFolderId")
        .filter_map(|n| n.attribute("Id"))
        .collect()
}

fn get_folder(folders: &Folders, names: &[&str]) -> String {
    names
        .iter()
        .map(|name| match folders.known.iter().find(|(n, _)| n == name) {
            Some((_, id)) => ok(
                "GetFolder",
                &format!(r#"<m:Folders><t:Folder><t:FolderId Id="{id}" ChangeKey="CK"/></t:Folder></m:Folders>"#),
            ),
            None => err("GetFolder", "ErrorFolderNotFound"),
        })
        .collect()
}

/// One page of the tree from the request's `Offset`, `folders.page` long.
fn find_folder(folders: &Folders, doc: &Document<'_>) -> String {
    let offset: usize = el(doc, "IndexedPageFolderView")
        .and_then(|v| v.attribute("Offset"))
        .expect("a paged FindFolder")
        .parse()
        .unwrap();
    let tree = &folders.tree;
    let end = match folders.page {
        0 => tree.len(),
        n => (offset + n).min(tree.len()),
    };
    let listed: String = tree[offset.min(end)..end].iter().map(folder_element).collect();
    ok(
        "FindFolder",
        &format!(
            r#"<m:RootFolder IndexedPagingOffset="{end}" TotalItemsInView="{}" IncludesLastItemInRange="{}"><t:Folders>{listed}</t:Folders></m:RootFolder>"#,
            tree.len(),
            end == tree.len()
        ),
    )
}

/// None when the connection is to close without an answer.
fn answer(server: &mut Server, request: &str) -> Option<String> {
    let doc = Document::parse(request).expect("request XML");
    let op = el(&doc, "Body").and_then(|b| b.first_element_child()).unwrap();
    let op = op.tag_name().name();
    server.ops.push(op.to_owned());
    let message = match op {
        // `ews::connect` logs in by reading the inbox.
        "GetFolder" if distinguished(&doc) == ["inbox"] => ok(
            op,
            r#"<m:Folders><t:Folder><t:FolderId Id="I"/></t:Folder></m:Folders>"#,
        ),
        "GetFolder" => {
            server.folder_asks.push(request.to_owned());
            get_folder(&server.folders, &distinguished(&doc))
        }
        "FindFolder" => {
            server.folder_asks.push(request.to_owned());
            find_folder(&server.folders, &doc)
        }
        "FindItem" => {
            server.finds.push(request.to_owned());
            match &server.find {
                Find::Items(items) => ok(op, &root("true", items)),
                Find::Cut(items) => ok(op, &root("false", items)),
                Find::NoRoot => ok(op, ""),
                Find::Refused(code) => err(op, code),
            }
        }
        "GetItem" => {
            server.gets.push(request.to_owned());
            if let Some(code) = server.get_fault {
                return Some(fault(code));
            }
            get_item(server, &doc)
        }
        "DeleteItem" => {
            server.deletes.push(request.to_owned());
            if server.silent_deletes {
                return None;
            }
            delete_item(server, &doc)
        }
        other => panic!("unexpected EWS operation {other}"),
    };
    Some(wrap(op, &message))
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
        let Some(reply) = answer(&mut server.lock().unwrap(), &String::from_utf8(body).unwrap()) else {
            return;
        };
        // Exchange sends a SOAP fault with 500.
        let status = if reply.contains("<s:Fault>") {
            "500 Internal Server Error"
        } else {
            "200 OK"
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/xml; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            reply.len()
        );
        if w.write_all(format!("{head}{reply}").as_bytes()).await.is_err() {
            return;
        }
    }
}

/// A mailbox whose calendar view holds `find`, and a session logged in to it.
async fn exchange(find: Find) -> (Shared, Session) {
    let server = Arc::new(Mutex::new(Server {
        find,
        folders: Folders::default(),
        ops: Vec::new(),
        finds: Vec::new(),
        folder_asks: Vec::new(),
        bodies: Vec::new(),
        teams: Vec::new(),
        refused: Vec::new(),
        get_fault: None,
        get_short: false,
        gets: Vec::new(),
        items: Vec::new(),
        letters: Vec::new(),
        undeletable: Vec::new(),
        deletes: Vec::new(),
        silent_deletes: false,
    }));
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
    let creds = Credentials::new("me", "secret");
    let session = depesha_core::ews::connect(&config, &creds, "me@corp.example")
        .await
        .unwrap();
    (server, session)
}

/// Monday to Monday in Moscow (UTC+3).
fn week() -> (DateTime<Utc>, DateTime<Utc>) {
    (
        Utc.with_ymd_and_hms(2026, 12, 6, 21, 0, 0).unwrap(),
        Utc.with_ymd_and_hms(2026, 12, 13, 21, 0, 0).unwrap(),
    )
}

/// The moment of the reads: noon UTC of the week's Wednesday.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
}

/// The folder id of the calendar the tests read, as `ews::calendars` gives it.
const CALENDAR: &str = "AAMkCal=";

async fn events_of(items: &str) -> Vec<Event> {
    let (_, mut session) = exchange(Find::Items(items.to_owned())).await;
    let (from, to) = week();
    ews::events(&mut session, &mut Bodies::default(), ACCOUNT, CALENDAR, from, to, now())
        .await
        .unwrap()
}

/// A `CalendarItem` with its id, subject and times; `more` holds the rest of its properties.
fn meeting(id: &str, start: &str, end: &str, more: &str) -> String {
    format!(
        r#"<t:CalendarItem><t:ItemId Id="{id}" ChangeKey="CK-{id}"/><t:Start>{start}</t:Start><t:End>{end}</t:End>{more}</t:CalendarItem>"#
    )
}

/// An extended property of the appointment set as Exchange gives it back: the URI as asked.
fn version(id: &str, n: u32) -> String {
    format!(
        r#"<t:ExtendedProperty><t:ExtendedFieldURI DistinguishedPropertySetId="Appointment" PropertyId="{id}" PropertyType="Integer"/><t:Value>{n}</t:Value></t:ExtendedProperty>"#
    )
}

fn organizer(name: &str, email: &str, routing: &str) -> String {
    format!(
        "<t:Organizer><t:Mailbox><t:Name>{name}</t:Name><t:EmailAddress>{email}</t:EmailAddress><t:RoutingType>{routing}</t:RoutingType></t:Mailbox></t:Organizer>"
    )
}

fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Wall {
    Wall {
        year,
        month,
        day,
        hour,
        minute,
        all_day: false,
        zone: Some("UTC".into()),
        offset: Some(0),
    }
}

#[tokio::test]
async fn asks_the_calendar_for_exactly_the_window_in_utc() {
    let (server, mut session) = exchange(Find::Items(String::new())).await;
    let (from, to) = week();
    let events = ews::events(&mut session, &mut Bodies::default(), ACCOUNT, CALENDAR, from, to, now())
        .await
        .unwrap();
    assert!(events.is_empty());

    let server = server.lock().unwrap();
    assert_eq!(server.ops, ["GetFolder", "FindItem"]);
    let request = &server.finds[0];
    let doc = Document::parse(request).unwrap();
    let find = el(&doc, "FindItem").unwrap();
    assert_eq!(find.attribute("Traversal"), Some("Shallow"));
    let view = el(&doc, "CalendarView").unwrap();
    assert_eq!(view.attribute("StartDate"), Some("2026-12-06T21:00:00Z"));
    assert_eq!(view.attribute("EndDate"), Some("2026-12-13T21:00:00Z"));
    let folders = el(&doc, "ParentFolderIds").unwrap();
    let folder: Vec<_> = folders.children().filter(Node::is_element).collect();
    assert_eq!(folder.len(), 1);
    assert_eq!(folder[0].tag_name().name(), "FolderId");
    assert_eq!(folder[0].attribute("Id"), Some(CALENDAR));
    assert_eq!(el(&doc, "BaseShape").and_then(|n| n.text()), Some("IdOnly"));
    let fields: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "FieldURI")
        .filter_map(|n| n.attribute("FieldURI"))
        .collect();
    assert_eq!(
        fields,
        [
            "item:Subject",
            "calendar:Start",
            "calendar:End",
            "calendar:IsAllDayEvent",
            "calendar:Location",
            "calendar:Organizer",
            "calendar:MyResponseType",
            "calendar:IsCancelled",
            "calendar:AppointmentState",
            "calendar:UID",
        ]
    );
    // `AppointmentSequenceNumber` is not findable: Exchange may refuse a `FindItem` asking it.
    assert!(!request.contains("AppointmentSequenceNumber"), "{request}");
    let extended: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "ExtendedFieldURI")
        .map(|n| {
            (
                n.attribute("DistinguishedPropertySetId"),
                n.attribute("PropertyId"),
                n.attribute("PropertyType"),
            )
        })
        .collect();
    assert_eq!(extended, [(Some("Appointment"), Some("33281"), Some("Integer"))]);
    assert!(el(&doc, "Restriction").is_none() && el(&doc, "IndexedPageItemView").is_none());
}

#[tokio::test]
async fn a_meeting_parses_into_an_event() {
    let items = meeting(
        "AAMk1",
        "2026-12-09T07:00:00Z",
        "2026-12-09T08:30:00Z",
        &format!(
            "<t:Subject>Планёрка &amp; итоги</t:Subject><t:UID>040000008200E00074C5B7101A82E008</t:UID><t:IsAllDayEvent>false</t:IsAllDayEvent><t:Location>Переговорная 3</t:Location><t:IsCancelled>false</t:IsCancelled><t:MyResponseType>Accept</t:MyResponseType>{}{}",
            version("33281", 2),
            organizer("Анна Петрова", "anna@corp.example", "SMTP")
        ),
    );
    assert_eq!(
        events_of(&items).await,
        [Event {
            account_id: ACCOUNT.into(),
            id: "AAMk1".into(),
            change_key: Some("CK-AAMk1".into()),
            uid: Some("040000008200E00074C5B7101A82E008".into()),
            title: "Планёрка & итоги".into(),
            start: utc(2026, 12, 9, 7, 0),
            end: utc(2026, 12, 9, 8, 30),
            all_day: false,
            location: Some("Переговорная 3".into()),
            organizer: Some(Party {
                name: "Анна Петрова".into(),
                email: "anna@corp.example".into(),
            }),
            mine: Mine::Accepted,
            cancelled: false,
            calendar: Some(CALENDAR.into()),
            sequence: Some(2),
            link: None,
            description: None,
        }]
    );
}

#[tokio::test]
async fn an_all_day_meeting_keeps_its_instants_in_utc() {
    let items = meeting(
        "AAMk2",
        "2026-12-08T21:00:00Z",
        "2026-12-09T21:00:00Z",
        "<t:Subject>Отпуск</t:Subject><t:IsAllDayEvent>true</t:IsAllDayEvent><t:MyResponseType>Organizer</t:MyResponseType>",
    );
    let events = events_of(&items).await;
    assert_eq!(events.len(), 1);
    let e = &events[0];
    // The flag is the meeting's: its walls are instants, not dates.
    assert!(e.all_day);
    assert_eq!(e.start, utc(2026, 12, 8, 21, 0));
    assert_eq!(e.end, utc(2026, 12, 9, 21, 0));
    assert_eq!(e.mine, Mine::Organizer);
    assert!(!e.cancelled);
}

#[tokio::test]
async fn a_cancelled_meeting_is_marked() {
    let items = meeting(
        "AAMk3",
        "2026-12-10T12:00:00Z",
        "2026-12-10T13:00:00Z",
        "<t:Subject>Отменено: Обзор</t:Subject><t:IsCancelled>true</t:IsCancelled><t:MyResponseType>Accept</t:MyResponseType>",
    );
    let events = events_of(&items).await;
    assert_eq!(events.len(), 1);
    assert!(events[0].cancelled);
    // The word a Russian Outlook puts before the name is not part of it.
    assert_eq!(events[0].title, "Обзор");
}

/// Exchange may leave `IsCancelled` false on a meeting its organizer cancelled while its
/// `AppointmentState` has the cancelled bit (4).
#[tokio::test]
async fn a_meeting_is_cancelled_by_either_flag() {
    let items = [
        (
            "AAMk4",
            "<t:IsCancelled>false</t:IsCancelled><t:AppointmentState>7</t:AppointmentState>",
        ),
        (
            "AAMk5",
            "<t:IsCancelled>false</t:IsCancelled><t:AppointmentState>3</t:AppointmentState>",
        ),
        ("AAMk6", "<t:IsCancelled>true</t:IsCancelled>"),
    ]
    .map(|(id, flags)| {
        meeting(
            id,
            "2026-12-10T12:00:00Z",
            "2026-12-10T13:00:00Z",
            &format!("<t:Subject>Canceled: Обзор</t:Subject>{flags}"),
        )
    })
    .concat();
    let cancelled: Vec<(String, bool)> = events_of(&items)
        .await
        .into_iter()
        .map(|e| (e.id, e.cancelled))
        .collect();
    assert_eq!(
        cancelled,
        [
            ("AAMk4".to_owned(), true),
            ("AAMk5".to_owned(), false),
            ("AAMk6".to_owned(), true)
        ]
    );
}

#[tokio::test]
async fn the_version_is_the_appointment_sequence_property() {
    let items = [
        ("asked", version("33281", 2)),
        ("bare", String::new()),
        ("other", version("33285", 7)),
    ]
    .map(|(id, more)| meeting(id, "2026-12-10T12:00:00Z", "2026-12-10T13:00:00Z", &more))
    .concat();
    let versions: Vec<(String, Option<u32>)> = events_of(&items)
        .await
        .into_iter()
        .map(|e| (e.id, e.sequence))
        .collect();
    assert_eq!(
        versions,
        [
            ("asked".to_owned(), Some(2)),
            ("bare".to_owned(), None),
            ("other".to_owned(), None)
        ]
    );
}

#[tokio::test]
async fn each_answer_of_mine_is_read() {
    let answers = [
        ("Organizer", Mine::Organizer),
        ("NoResponseReceived", Mine::Unanswered),
        ("Accept", Mine::Accepted),
        ("Tentative", Mine::Tentative),
        ("Decline", Mine::Declined),
        ("Unknown", Mine::Unknown),
        ("SomethingNew", Mine::Unknown),
    ];
    let items: String = answers
        .iter()
        .enumerate()
        .map(|(n, (word, _))| {
            meeting(
                &format!("id{n}"),
                "2026-12-11T09:00:00Z",
                "2026-12-11T10:00:00Z",
                &format!("<t:MyResponseType>{word}</t:MyResponseType>"),
            )
        })
        .collect();
    let mine: Vec<_> = events_of(&items).await.iter().map(|e| e.mine).collect();
    let want: Vec<_> = answers.iter().map(|(_, m)| *m).collect();
    assert_eq!(mine, want);
}

#[tokio::test]
async fn a_refused_view_is_an_ews_error_with_its_code() {
    let (_, mut session) = exchange(Find::Refused("ErrorCalendarViewRangeTooBig")).await;
    let (from, to) = week();
    match ews::events(&mut session, &mut Bodies::default(), ACCOUNT, CALENDAR, from, to, now()).await {
        Err(Error::Ews { code, .. }) => assert_eq!(code, "ErrorCalendarViewRangeTooBig"),
        other => panic!("expected an EWS error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_bare_meeting_parses_with_nones() {
    let items = meeting("AAMk4", "2026-12-12T15:00:00Z", "2026-12-12T15:30:00Z", "");
    assert_eq!(
        events_of(&items).await,
        [Event {
            account_id: ACCOUNT.into(),
            id: "AAMk4".into(),
            change_key: Some("CK-AAMk4".into()),
            uid: None,
            title: String::new(),
            start: utc(2026, 12, 12, 15, 0),
            end: utc(2026, 12, 12, 15, 30),
            all_day: false,
            location: None,
            organizer: None,
            mine: Mine::Unknown,
            cancelled: false,
            calendar: Some(CALENDAR.into()),
            sequence: None,
            link: None,
            description: None,
        }]
    );
}

#[tokio::test]
async fn an_organizer_known_only_inside_exchange_keeps_the_name() {
    let items = meeting(
        "AAMk5",
        "2026-12-12T15:00:00Z",
        "2026-12-12T15:30:00Z",
        &organizer(
            "Иван Сидоров",
            "/O=CORP/OU=EXCHANGE ADMINISTRATIVE GROUP/CN=RECIPIENTS/CN=ISIDOROV",
            "EX",
        ),
    );
    let events = events_of(&items).await;
    assert_eq!(
        events[0].organizer,
        Some(Party {
            name: "Иван Сидоров".into(),
            email: String::new(),
        })
    );
}

#[tokio::test]
async fn a_time_with_an_offset_is_read_in_utc() {
    let items = meeting("AAMk6", "2026-12-09T10:00:00+03:00", "2026-12-09T11:30:00+03:00", "");
    let events = events_of(&items).await;
    assert_eq!(events[0].start, utc(2026, 12, 9, 7, 0));
    assert_eq!(events[0].end, utc(2026, 12, 9, 8, 30));
}

#[tokio::test]
async fn an_item_without_its_id_or_times_is_left_out_and_its_neighbours_parse() {
    let start = "2026-12-10T09:00:00Z";
    let end = "2026-12-10T10:00:00Z";
    let items = [
        meeting("good1", start, end, ""),
        meeting("bad-start", "вторник", end, ""),
        r#"<t:CalendarItem><t:ItemId Id="no-end" ChangeKey="CK"/><t:Start>2026-12-10T09:00:00Z</t:Start></t:CalendarItem>"#.to_owned(),
        r#"<t:CalendarItem><t:Start>2026-12-10T09:00:00Z</t:Start><t:End>2026-12-10T10:00:00Z</t:End></t:CalendarItem>"#.to_owned(),
        meeting("good2", start, end, ""),
    ]
    .concat();
    let ids: Vec<_> = events_of(&items).await.into_iter().map(|e| e.id).collect();
    assert_eq!(ids, ["good1", "good2"]);
}

#[tokio::test]
async fn an_item_without_a_change_key_has_none() {
    let items = r#"<t:CalendarItem><t:ItemId Id="AAMk7"/><t:Start>2026-12-10T09:00:00Z</t:Start><t:End>2026-12-10T10:00:00Z</t:End></t:CalendarItem>"#;
    let events = events_of(items).await;
    assert_eq!(events[0].change_key, None);
}

async fn protocol_error_of(find: Find) {
    let (_, mut session) = exchange(find).await;
    let (from, to) = week();
    match ews::events(&mut session, &mut Bodies::default(), ACCOUNT, CALENDAR, from, to, now()).await {
        Err(Error::Protocol(_)) => {}
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_without_its_root_folder_is_a_protocol_error() {
    protocol_error_of(Find::NoRoot).await;
}

#[tokio::test]
async fn a_view_cut_short_of_its_last_item_is_a_protocol_error() {
    let items = meeting("AAMk8", "2026-12-10T09:00:00Z", "2026-12-10T10:00:00Z", "");
    protocol_error_of(Find::Cut(items)).await;
}

const APPOINTMENT: &str = "IPF.Appointment";

fn folder(id: &'static str, parent: &'static str, name: &'static str, class: &'static str) -> Folder {
    Folder {
        id,
        parent,
        name,
        class,
    }
}

/// The top of the mail is `top`, the default calendar `cal`, Deleted Items `bin`.
fn a_mailbox_of(tree: Vec<Folder>) -> Folders {
    Folders {
        known: vec![("msgfolderroot", "top"), ("calendar", "cal"), ("deleteditems", "bin")],
        tree,
        page: 0,
    }
}

/// Calendars of the user's around the default one, at the top and inside other calendars.
fn calendars_around_the_default() -> Vec<Folder> {
    vec![
        folder("work", "top", "Работа", APPOINTMENT),
        folder("cal", "top", "Календарь", APPOINTMENT),
        folder("home", "cal", "Дом", APPOINTMENT),
        folder("kids", "home", "Дети", APPOINTMENT),
        folder("bin", "top", "Удалённые", "IPF.Note"),
    ]
}

async fn calendars_of(folders: Folders) -> (Shared, depesha_core::Result<Vec<Calendar>>) {
    let (server, mut session) = exchange(Find::Items(String::new())).await;
    server.lock().unwrap().folders = folders;
    let calendars = ews::calendars(&mut session).await;
    (server, calendars)
}

async fn listed(folders: Folders) -> Vec<(String, String)> {
    let calendars = calendars_of(folders).await.1.unwrap();
    assert!(calendars.iter().all(|c| c.color.is_none() && c.ctag.is_none()));
    calendars.into_iter().map(|c| (c.href, c.name)).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|&(id, name)| (id.to_owned(), name.to_owned()))
        .collect()
}

#[tokio::test]
async fn the_default_calendar_comes_first_then_the_others_in_the_servers_order() {
    let found = listed(a_mailbox_of(calendars_around_the_default())).await;
    assert_eq!(
        found,
        pairs(&[
            ("cal", "Календарь"),
            ("work", "Работа"),
            ("home", "Дом"),
            ("kids", "Дети")
        ])
    );
}

#[tokio::test]
async fn a_calendar_in_deleted_items_is_left_out_even_inside_a_mail_folder_there() {
    let found = listed(a_mailbox_of(vec![
        folder("cal", "top", "Календарь", APPOINTMENT),
        folder("bin", "top", "Удалённые", "IPF.Note"),
        folder("gone", "bin", "Старый", APPOINTMENT),
        folder("sorted", "bin", "Разобрать", "IPF.Note"),
        folder("buried", "sorted", "Забытый", APPOINTMENT),
        folder("work", "top", "Работа", APPOINTMENT),
    ]))
    .await;
    assert_eq!(found, pairs(&[("cal", "Календарь"), ("work", "Работа")]));
}

#[tokio::test]
async fn a_folder_of_another_class_is_left_out() {
    let found = listed(a_mailbox_of(vec![
        folder("cal", "top", "Календарь", APPOINTMENT),
        folder("inbox", "top", "Входящие", "IPF.Note"),
        folder("plans", "top", "Календарь проекта", "IPF.Note"),
        folder("birthdays", "cal", "Дни рождения", "IPF.Appointment.Birthday"),
        folder("tasks", "top", "Задачи", "IPF.Task"),
        folder("work", "inbox", "Работа", APPOINTMENT),
    ]))
    .await;
    assert_eq!(found, pairs(&[("cal", "Календарь"), ("work", "Работа")]));
}

// A server whose mail folders list answers these, so a mailbox whose mail works lists its calendars.
#[tokio::test]
async fn the_calendars_are_asked_as_the_mail_folders_are() {
    let (server, calendars) = calendars_of(a_mailbox_of(calendars_around_the_default())).await;
    calendars.unwrap();
    let server = server.lock().unwrap();
    assert_eq!(server.ops, ["GetFolder", "GetFolder", "FindFolder"]);
    let asks: Vec<_> = server.folder_asks.iter().map(|r| Document::parse(r).unwrap()).collect();
    let get = &asks[0];
    assert_eq!(distinguished(get), ["msgfolderroot", "calendar", "deleteditems"]);
    assert_eq!(el(get, "BaseShape").and_then(|n| n.text()), Some("IdOnly"));
    assert!(el(get, "AdditionalProperties").is_none());

    let find = &asks[1];
    assert_eq!(
        el(find, "FindFolder").and_then(|n| n.attribute("Traversal")),
        Some("Deep")
    );
    assert!(el(find, "Restriction").is_none());
    let parents = el(find, "ParentFolderIds").unwrap();
    let parent: Vec<_> = parents
        .children()
        .filter(Node::is_element)
        .map(|n| (n.tag_name().name(), n.attribute("Id")))
        .collect();
    assert_eq!(parent, [("FolderId", Some("top"))]);
    let fields: Vec<_> = find
        .descendants()
        .filter(|n| n.tag_name().name() == "FieldURI")
        .filter_map(|n| n.attribute("FieldURI"))
        .collect();
    assert_eq!(
        fields,
        ["folder:ParentFolderId", "folder:DisplayName", "folder:FolderClass"]
    );
}

#[tokio::test]
async fn the_folders_are_read_page_by_page() {
    let (server, calendars) = calendars_of(Folders {
        page: 2,
        ..a_mailbox_of(calendars_around_the_default())
    })
    .await;
    let found: Vec<_> = calendars.unwrap().into_iter().map(|c| c.href).collect();
    assert_eq!(found, ["cal", "work", "home", "kids"]);
    let server = server.lock().unwrap();
    let offsets: Vec<String> = server.folder_asks[1..]
        .iter()
        .map(|r| {
            let doc = Document::parse(r).unwrap();
            el(&doc, "IndexedPageFolderView")
                .and_then(|v| v.attribute("Offset"))
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(offsets, ["0", "2", "4"]);
}

async fn protocol_error_of_calendars(folders: Folders) {
    match calendars_of(folders).await.1 {
        Err(Error::Protocol(_)) => {}
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_mailbox_without_the_top_of_the_mail_or_the_calendar_is_a_protocol_error() {
    for missing in ["msgfolderroot", "calendar"] {
        let mut folders = a_mailbox_of(calendars_around_the_default());
        folders.known.retain(|(name, _)| *name != missing);
        protocol_error_of_calendars(folders).await;
    }
}

#[tokio::test]
async fn a_default_calendar_missing_from_the_tree_is_a_protocol_error() {
    let mut tree = calendars_around_the_default();
    tree.retain(|f| f.id != "cal");
    protocol_error_of_calendars(a_mailbox_of(tree)).await;
}

#[tokio::test]
async fn every_meeting_carries_the_folder_it_was_asked_from() {
    let start = "2026-12-10T09:00:00Z";
    let end = "2026-12-10T10:00:00Z";
    let items = [meeting("m1", start, end, ""), meeting("m2", start, end, "")].concat();
    let (server, mut session) = exchange(Find::Items(items)).await;
    let (from, to) = week();
    let events = ews::events(&mut session, &mut Bodies::default(), ACCOUNT, "work", from, to, now())
        .await
        .unwrap();
    let carried: Vec<_> = events.iter().map(|e| (e.id.as_str(), e.calendar.as_deref())).collect();
    assert_eq!(carried, [("m1", Some("work")), ("m2", Some("work"))]);

    let server = server.lock().unwrap();
    let doc = Document::parse(&server.finds[0]).unwrap();
    let parents = el(&doc, "ParentFolderIds").unwrap();
    let ids: Vec<_> = parents
        .children()
        .filter(Node::is_element)
        .map(|n| (n.tag_name().name(), n.attribute("Id")))
        .collect();
    assert_eq!(ids, [("FolderId", Some("work"))]);
}

#[tokio::test]
async fn a_folder_id_is_escaped_in_the_request() {
    let (server, mut session) = exchange(Find::Items(String::new())).await;
    let (from, to) = week();
    let id = r#"AA&BB"CC<"#;
    ews::events(&mut session, &mut Bodies::default(), ACCOUNT, id, from, to, now())
        .await
        .unwrap();
    let server = server.lock().unwrap();
    let request = &server.finds[0];
    assert!(
        request.contains(r#"<t:FolderId Id="AA&amp;BB&quot;CC&lt;"/>"#),
        "{request}"
    );
    let doc = Document::parse(request).unwrap();
    let asked = el(&doc, "FolderId").and_then(|n| n.attribute("Id"));
    assert_eq!(asked, Some(id));
}

/// A text body as Outlook writes it for a Teams meeting: the agenda with a link of the wiki, then
/// the way into the call.
const TEAMS_BODY: &str = "Повестка: итоги квартала.\r\nВики: https://wiki.corp.example/q4\r\n________________\r\nСобрание Microsoft Teams\r\nПрисоединиться: <https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0>\r\n\r\n";

const TEAMS: &str = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0";

const START: &str = "2026-12-10T09:00:00Z";
const END: &str = "2026-12-10T10:00:00Z";

/// A mailbox whose calendar view holds `items`, with these text bodies by item id.
async fn exchange_with(items: &str, bodies: &[(&str, &str)]) -> (Shared, Session) {
    let (server, session) = exchange(Find::Items(items.to_owned())).await;
    server.lock().unwrap().bodies = bodies
        .iter()
        .map(|&(id, text)| (id.to_owned(), text.to_owned()))
        .collect();
    (server, session)
}

async fn read(session: &mut Session, bodies: &mut Bodies, calendar: &str) -> Vec<Event> {
    let (from, to) = week();
    ews::events(session, bodies, ACCOUNT, calendar, from, to, now())
        .await
        .unwrap()
}

/// The ids each `GetItem` asked for, in order.
fn asked_bodies(server: &Shared) -> Vec<Vec<String>> {
    let server = server.lock().unwrap();
    server
        .gets
        .iter()
        .map(|get| {
            let doc = Document::parse(get).unwrap();
            item_ids(&doc).into_iter().map(str::to_owned).collect()
        })
        .collect()
}

#[tokio::test]
async fn the_body_of_a_meeting_gives_its_link_and_description() {
    let items = [
        meeting("teams", START, END, "<t:Location>Переговорная 3</t:Location>"),
        meeting(
            "place",
            START,
            END,
            "<t:Location>Телемост https://telemost.yandex.ru/j/555</t:Location>",
        ),
        meeting("bare", START, END, ""),
    ]
    .concat();
    let bodies = [
        ("teams", TEAMS_BODY),
        ("place", "  Вики: https://wiki.corp.example/x\r\n"),
    ];
    let (server, mut session) = exchange_with(&items, &bodies).await;
    let events = read(&mut session, &mut Bodies::default(), CALENDAR).await;
    let got: Vec<_> = events
        .iter()
        .map(|e| (e.id.as_str(), e.link.as_deref(), e.description.as_deref()))
        .collect();
    let agenda = "Повестка: итоги квартала.\nВики: https://wiki.corp.example/q4\n________________\nСобрание Microsoft Teams\nПрисоединиться: <https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0>";
    assert_eq!(
        got,
        [
            ("teams", Some(TEAMS), Some(agenda)),
            // A link of the wiki is no way into the call; the place's link is.
            (
                "place",
                Some("https://telemost.yandex.ru/j/555"),
                Some("Вики: https://wiki.corp.example/x")
            ),
            ("bare", None, None),
        ]
    );

    let server = server.lock().unwrap();
    assert_eq!(server.ops, ["GetFolder", "FindItem", "GetItem"]);
    let doc = Document::parse(&server.gets[0]).unwrap();
    assert_eq!(el(&doc, "BaseShape").and_then(|n| n.text()), Some("IdOnly"));
    assert_eq!(el(&doc, "BodyType").and_then(|n| n.text()), Some("Text"));
    let fields: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "FieldURI")
        .filter_map(|n| n.attribute("FieldURI"))
        .collect();
    assert_eq!(fields, ["item:Body"]);
    // The link Teams writes into the meeting, asked by name: `JoinOnlineMeetingUrl` depends on the
    // server's version.
    let extended: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "ExtendedFieldURI")
        .map(|n| {
            (
                n.attribute("DistinguishedPropertySetId"),
                n.attribute("PropertyName"),
                n.attribute("PropertyType"),
            )
        })
        .collect();
    assert_eq!(
        extended,
        [(Some("PublicStrings"), Some("SkypeTeamsMeetingUrl"), Some("String"))]
    );
    assert_eq!(item_ids(&doc), ["teams", "place", "bare"]);
}

#[tokio::test]
async fn a_body_is_asked_again_only_for_a_new_version_of_its_meeting() {
    let one = meeting("one", START, END, "");
    let two = meeting("two", START, END, "");
    let (server, mut session) = exchange_with(&[one.clone(), two.clone()].concat(), &[("one", TEAMS_BODY)]).await;
    let mut bodies = Bodies::default();
    let first = read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(first[0].link.as_deref(), Some(TEAMS));

    // The same versions: what the bodies gave is kept, and no `GetItem` is asked.
    let again = read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(again, first);
    assert_eq!(asked_bodies(&server), [vec!["one", "two"]]);

    // A new version of one of them: only its body is asked.
    let changed = one.replace(r#"ChangeKey="CK-one""#, r#"ChangeKey="CK-one-2""#);
    server.lock().unwrap().find = Find::Items([changed.clone(), two.clone()].concat());
    let after = read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(after[0].link.as_deref(), Some(TEAMS));
    assert_eq!(after[0].description, first[0].description);
    assert_eq!(asked_bodies(&server), [vec!["one", "two"], vec!["one"]]);

    // A meeting missing from a read is forgotten: when it comes back, its body is asked again.
    server.lock().unwrap().find = Find::Items(two.clone());
    read(&mut session, &mut bodies, CALENDAR).await;
    server.lock().unwrap().find = Find::Items([changed, two].concat());
    read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(asked_bodies(&server), [vec!["one", "two"], vec!["one"], vec!["one"]]);
}

#[tokio::test]
async fn each_calendar_keeps_the_bodies_of_its_own_meetings() {
    let (server, mut session) = exchange_with(&meeting("one", START, END, ""), &[("one", TEAMS_BODY)]).await;
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    read(&mut session, &mut bodies, "work").await;
    read(&mut session, &mut bodies, CALENDAR).await;
    read(&mut session, &mut bodies, "work").await;
    assert_eq!(asked_bodies(&server), [vec!["one"], vec!["one"]]);
}

#[tokio::test]
async fn bodies_are_asked_a_hundred_at_a_time() {
    let items: String = (0..150).map(|n| meeting(&format!("m{n}"), START, END, "")).collect();
    let (server, mut session) = exchange_with(&items, &[]).await;
    let events = read(&mut session, &mut Bodies::default(), CALENDAR).await;
    assert_eq!(events.len(), 150);
    let sizes: Vec<usize> = asked_bodies(&server).iter().map(Vec::len).collect();
    assert_eq!(sizes, [100, 50]);
}

#[tokio::test]
async fn a_refused_get_item_fails_the_calendar() {
    let (server, mut session) = exchange_with(&meeting("one", START, END, ""), &[]).await;
    server.lock().unwrap().get_fault = Some("ErrorAccessDenied");
    let (from, to) = week();
    match ews::events(&mut session, &mut Bodies::default(), ACCOUNT, CALENDAR, from, to, now()).await {
        Err(Error::Ews { code, .. }) => assert_eq!(code, "ErrorAccessDenied"),
        other => panic!("expected an EWS error, got {other:?}"),
    }
}

/// A meeting deleted between the view and the read of the bodies stays as the view gave it.
#[tokio::test]
async fn a_meeting_gone_before_its_body_was_read_keeps_its_place_s_link() {
    let items = [
        meeting(
            "gone",
            START,
            END,
            "<t:Location>https://us02web.zoom.us/j/1</t:Location>",
        ),
        meeting("kept", START, END, ""),
    ]
    .concat();
    let (server, mut session) = exchange_with(&items, &[("gone", TEAMS_BODY), ("kept", TEAMS_BODY)]).await;
    server.lock().unwrap().refused = vec![("gone".to_owned(), "ErrorItemNotFound")];
    let mut bodies = Bodies::default();
    let events = read(&mut session, &mut bodies, CALENDAR).await;
    let got: Vec<_> = events
        .iter()
        .map(|e| (e.id.as_str(), e.link.as_deref(), e.description.is_some()))
        .collect();
    assert_eq!(
        got,
        [
            ("gone", Some("https://us02web.zoom.us/j/1"), false),
            ("kept", Some(TEAMS), true)
        ]
    );
    // Its body is asked again at the next read.
    read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(asked_bodies(&server), [vec!["gone", "kept"], vec!["gone"]]);
}

#[tokio::test]
async fn only_a_cancellation_is_taken_off_an_exchange_subject() {
    let items = [
        meeting("maybe", START, END, "<t:Subject>Под вопросом: релиз</t:Subject>"),
        meeting("updated", START, END, "<t:Subject>Updated: Обзор</t:Subject>"),
        meeting("bare", START, END, "<t:Subject>Canceled:</t:Subject>"),
    ]
    .concat();
    let titles: Vec<String> = events_of(&items).await.into_iter().map(|e| e.title).collect();
    assert_eq!(titles, ["Под вопросом: релиз", "Updated: Обзор", "Canceled:"]);
}

/// A meeting at these hours of a day of December 2026, UTC.
fn at(id: &str, day: u32, from: u32, to: u32) -> String {
    meeting(
        id,
        &format!("2026-12-{day:02}T{from:02}:00:00Z"),
        &format!("2026-12-{day:02}T{to:02}:00:00Z"),
        "",
    )
}

/// The hours `from` to `to` of a day of December 2026, UTC.
fn hours(day: u32, from: u32, to: u32) -> (DateTime<Utc>, DateTime<Utc>) {
    (
        Utc.with_ymd_and_hms(2026, 12, day, from, 0, 0).unwrap(),
        Utc.with_ymd_and_hms(2026, 12, day, to, 0, 0).unwrap(),
    )
}

async fn read_window(session: &mut Session, bodies: &mut Bodies, window: (DateTime<Utc>, DateTime<Utc>)) -> Vec<Event> {
    read_at(session, bodies, window, now()).await
}

async fn read_at(
    session: &mut Session,
    bodies: &mut Bodies,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    now: DateTime<Utc>,
) -> Vec<Event> {
    ews::events(session, bodies, ACCOUNT, CALENDAR, from, to, now)
        .await
        .unwrap()
}

/// The grid reads the week, the reminders the next two hours, then the grid the week again.
#[tokio::test]
async fn a_read_of_a_shorter_window_keeps_the_bodies_of_the_rest_of_the_week() {
    let tuesday = at("tuesday", 8, 15, 16);
    let noon = at("noon", 9, 12, 13);
    let friday = at("friday", 11, 9, 10);
    let week_items = [tuesday, noon.clone(), friday].concat();
    let (server, mut session) = exchange_with(&week_items, &[("noon", TEAMS_BODY)]).await;
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    server.lock().unwrap().find = Find::Items(noon);
    let soon = read_window(&mut session, &mut bodies, hours(9, 12, 14)).await;
    assert_eq!(soon[0].link.as_deref(), Some(TEAMS));
    server.lock().unwrap().find = Find::Items(week_items);
    let week = read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(week[1].link.as_deref(), Some(TEAMS));
    assert_eq!(asked_bodies(&server), [vec!["tuesday", "noon", "friday"]]);
}

#[tokio::test]
async fn a_meeting_missing_from_a_window_it_falls_in_is_forgotten() {
    let noon = at("noon", 9, 12, 13);
    let friday = at("friday", 11, 9, 10);
    let both = [noon.clone(), friday].concat();
    let (server, mut session) = exchange_with(&both, &[]).await;
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    // Friday's meeting is gone from the week, then the noon one from the next two hours.
    server.lock().unwrap().find = Find::Items(noon);
    read(&mut session, &mut bodies, CALENDAR).await;
    server.lock().unwrap().find = Find::Items(String::new());
    read_window(&mut session, &mut bodies, hours(9, 12, 14)).await;
    server.lock().unwrap().find = Find::Items(both);
    read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(asked_bodies(&server), [vec!["noon", "friday"], vec!["noon", "friday"]]);
}

/// The grid reads the week; a day later the reminders read the next two hours, then the grid the
/// week again.
#[tokio::test]
async fn the_past_days_of_the_week_keep_their_bodies_through_the_reminders() {
    let week_items = [
        at("monday", 7, 9, 10),
        at("tuesday", 8, 13, 14),
        at("noon", 9, 12, 13),
        at("friday", 11, 9, 10),
    ]
    .concat();
    let (server, mut session) = exchange_with(&week_items, &[]).await;
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    let thursday = now() + TimeDelta::days(1);
    server.lock().unwrap().find = Find::Items(String::new());
    read_at(&mut session, &mut bodies, hours(10, 12, 14), thursday).await;
    server.lock().unwrap().find = Find::Items(week_items);
    read_at(&mut session, &mut bodies, week(), thursday).await;
    assert_eq!(asked_bodies(&server), [vec!["monday", "tuesday", "noon", "friday"]]);
}

#[tokio::test]
async fn the_bodies_of_meetings_over_for_eight_days_are_forgotten() {
    // Over 8 days and 1 hour, and 7 days and 23 hours, before the reads.
    let old = at("old", 3, 10, 11);
    let recent = at("recent", 3, 12, 13);
    let both = [old, recent].concat();
    let days = (
        Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(),
        Utc.with_ymd_and_hms(2026, 12, 5, 0, 0, 0).unwrap(),
    );
    let later = Utc.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).unwrap();
    let (server, mut session) = exchange_with(&both, &[]).await;
    let mut bodies = Bodies::default();
    read_at(&mut session, &mut bodies, days, later).await;
    // A read keeps the bodies of the meetings it gave, however old.
    read_at(&mut session, &mut bodies, days, later).await;
    server.lock().unwrap().find = Find::Items(String::new());
    read_at(&mut session, &mut bodies, hours(11, 12, 14), later).await;
    server.lock().unwrap().find = Find::Items(both);
    read_at(&mut session, &mut bodies, days, later).await;
    assert_eq!(asked_bodies(&server), [vec!["old", "recent"], vec!["old"]]);
}

#[tokio::test]
async fn at_most_two_thousand_bodies_are_kept_and_the_earliest_ending_goes_first() {
    let first = Utc.with_ymd_and_hms(2026, 12, 9, 0, 0, 0).unwrap();
    let time = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    // A later id ends earlier: what goes is told by the end, not by the order asked.
    let items: String = (0..2001_i64)
        .map(|n| {
            let start = first + TimeDelta::minutes(2001 - n);
            meeting(
                &format!("m{n}"),
                &time(start),
                &time(start + TimeDelta::minutes(30)),
                "",
            )
        })
        .collect();
    let (server, mut session) = exchange_with(&items, &[]).await;
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    read(&mut session, &mut bodies, CALENDAR).await;
    let asked = asked_bodies(&server);
    assert_eq!(asked.iter().map(Vec::len).sum::<usize>(), 2002);
    assert_eq!(asked.last().map(Vec::as_slice), Some(["m2000".to_owned()].as_slice()));
}

#[tokio::test]
async fn a_meeting_whose_body_is_refused_keeps_its_place_s_link_and_the_calendar_reads() {
    let items = [
        meeting("first", START, END, ""),
        meeting(
            "broken",
            START,
            END,
            "<t:Location>https://us02web.zoom.us/j/1</t:Location>",
        ),
        meeting("last", START, END, ""),
    ]
    .concat();
    let bodies = [("first", TEAMS_BODY), ("broken", TEAMS_BODY), ("last", TEAMS_BODY)];
    let (server, mut session) = exchange_with(&items, &bodies).await;
    server.lock().unwrap().refused = vec![("broken".to_owned(), "ErrorCorruptData")];
    let mut bodies = Bodies::default();
    let events = read(&mut session, &mut bodies, CALENDAR).await;
    let got: Vec<_> = events
        .iter()
        .map(|e| (e.id.as_str(), e.link.as_deref(), e.description.is_some()))
        .collect();
    assert_eq!(
        got,
        [
            ("first", Some(TEAMS), true),
            ("broken", Some("https://us02web.zoom.us/j/1"), false),
            ("last", Some(TEAMS), true),
        ]
    );
    // The refusal is kept for this version of the meeting, its place's link with it.
    let again = read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(again, events);
    assert_eq!(asked_bodies(&server), [vec!["first", "broken", "last"]]);
}

#[tokio::test]
async fn a_lasting_refusal_is_asked_again_only_for_a_new_version_and_a_passing_one_every_time() {
    let denied = meeting("denied", START, END, "");
    let busy = meeting("busy", START, END, "");
    let (server, mut session) = exchange_with(&[denied.clone(), busy.clone()].concat(), &[]).await;
    server.lock().unwrap().refused = vec![
        ("denied".to_owned(), "ErrorAccessDenied"),
        ("busy".to_owned(), "ErrorServerBusy"),
    ];
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    read(&mut session, &mut bodies, CALENDAR).await;
    let changed = denied.replace(r#"ChangeKey="CK-denied""#, r#"ChangeKey="CK-denied-2""#);
    server.lock().unwrap().find = Find::Items([changed, busy].concat());
    read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(
        asked_bodies(&server),
        [vec!["denied", "busy"], vec!["busy"], vec!["denied", "busy"]]
    );
}

#[tokio::test]
async fn an_answer_for_fewer_meetings_than_asked_fails_the_calendar() {
    let items = [meeting("one", START, END, ""), meeting("two", START, END, "")].concat();
    let (server, mut session) = exchange_with(&items, &[]).await;
    server.lock().unwrap().get_short = true;
    let (from, to) = week();
    match ews::events(&mut session, &mut Bodies::default(), ACCOUNT, CALENDAR, from, to, now()).await {
        Err(Error::Protocol(_)) => {}
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn the_link_teams_writes_into_the_meeting_wins_whatever_its_host() {
    let items = [meeting("teams", START, END, ""), meeting("wrapped", START, END, "")].concat();
    // Safe Links puts its own host before every link of the body.
    let wrapped = "Присоединиться: <https://eur01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fteams.microsoft.com%2Fl%2Fmeetup-join%2F19%253ameeting_x%2540thread.v2%2F0&data=05%7C02&reserved=0>";
    let bodies = [("teams", "Zoom: https://zoom.us/j/1"), ("wrapped", wrapped)];
    let (server, mut session) = exchange_with(&items, &bodies).await;
    let intranet = "https://vks.corp.example/l/meetup-join/42";
    server.lock().unwrap().teams = vec![("teams".to_owned(), intranet.to_owned())];
    let events = read(&mut session, &mut Bodies::default(), CALENDAR).await;
    let links: Vec<_> = events.iter().map(|e| (e.id.as_str(), e.link.as_deref())).collect();
    assert_eq!(links, [("teams", Some(intranet)), ("wrapped", None)]);
}

/// The meeting is cancelled by its `IsCancelled` property alone.
const FLAGGED: &str = "<t:IsCancelled>true</t:IsCancelled>";
/// Flagged only by the cancelled bit of `AppointmentState`.
const STATE_FLAGGED: &str = "<t:IsCancelled>false</t:IsCancelled><t:AppointmentState>7</t:AppointmentState>";
const LIVE: &str = "<t:IsCancelled>false</t:IsCancelled><t:AppointmentState>3</t:AppointmentState>";

/// What `GetItem` gives of a meeting the user accepted: its kind, its folder, its times and its
/// flags.
fn removable(kind: &str, folder: &str, flags: &str) -> String {
    accepted_as(kind, folder, flags, "Accept")
}

fn accepted_as(kind: &str, folder: &str, flags: &str, mine: &str) -> String {
    format!(
        r#"<t:ParentFolderId Id="{folder}" ChangeKey="F"/><t:Start>{START}</t:Start><t:End>{END}</t:End>{flags}<t:CalendarItemType>{kind}</t:CalendarItemType><t:UID>uid-1</t:UID><t:MyResponseType>{mine}</t:MyResponseType>"#
    )
}

/// A mailbox whose items `GetItem` gives with these properties, by id.
async fn exchange_of(items: &[(&str, String)]) -> (Shared, Session) {
    let (server, session) = exchange(Find::Items(String::new())).await;
    server.lock().unwrap().items = items.iter().map(|(id, xml)| ((*id).to_owned(), xml.clone())).collect();
    (server, session)
}

fn calendars() -> Vec<Calendar> {
    vec![Calendar {
        href: CALENDAR.into(),
        name: "Календарь".into(),
        color: None,
        ctag: None,
    }]
}

/// Reads the meeting `id` and removes it, as the app does; `letter` is the `SEQUENCE` of a letter
/// of the mailbox that cancels it.
async fn remove(session: &mut Session, bodies: &mut Bodies, id: &str, letter: Option<u32>) -> depesha_core::Result<()> {
    match ews::find(session, ACCOUNT, &calendars(), id).await? {
        Some(found) => ews::remove(session, bodies, found, letter).await,
        None => Ok(()),
    }
}

/// An item a `DeleteItem` names: its element, its id and its `ChangeKey`.
type Named = (String, String, Option<String>);
/// A `DeleteItem`: its attributes, then the items it names.
type Deletion = (Vec<Option<String>>, Vec<Named>);

fn deleted(server: &Shared) -> Vec<Deletion> {
    let server = server.lock().unwrap();
    server
        .deletes
        .iter()
        .map(|request| {
            let doc = Document::parse(request).unwrap();
            let delete = el(&doc, "DeleteItem").unwrap();
            let how = ["DeleteType", "SendMeetingCancellations", "AffectedTaskOccurrences"]
                .map(|name| delete.attribute(name).map(str::to_owned))
                .to_vec();
            let items = el(&doc, "ItemIds")
                .unwrap()
                .children()
                .filter(Node::is_element)
                .map(|n| {
                    let id = n.attribute("Id").or_else(|| n.attribute("OccurrenceId")).unwrap();
                    (
                        n.tag_name().name().to_owned(),
                        id.to_owned(),
                        n.attribute("ChangeKey").map(str::to_owned),
                    )
                })
                .collect();
            (how, items)
        })
        .collect()
}

/// A meeting or a series goes into Deleted Items, where the user can still find it; Exchange
/// notes a deleted occurrence on its series. Nobody is told.
fn quietly() -> Vec<Option<String>> {
    ["MoveToDeletedItems", "SendToNone", "AllOccurrences"]
        .map(|v| Some(v.to_owned()))
        .to_vec()
}

fn by_own_id(id: &str) -> Vec<Deletion> {
    vec![(quietly(), vec![("ItemId".to_owned(), id.to_owned(), None)])]
}

fn with_series(id: &str) -> Vec<Deletion> {
    vec![(
        quietly(),
        vec![(
            "RecurringMasterItemId".to_owned(),
            id.to_owned(),
            Some(format!("CK-{id}")),
        )],
    )]
}

fn ops(server: &Shared) -> Vec<String> {
    server.lock().unwrap().ops.clone()
}

/// An exception is an occurrence its organizer changed or cancelled alone.
#[tokio::test]
async fn a_flagged_single_meeting_or_exception_is_removed_by_its_own_id() {
    for kind in ["Single", "Exception"] {
        let (server, mut session) = exchange_of(&[("one", removable(kind, CALENDAR, FLAGGED))]).await;
        remove(&mut session, &mut Bodies::default(), "one", None).await.unwrap();
        assert_eq!(ops(&server), ["GetFolder", "GetItem", "DeleteItem"], "{kind}");
        assert_eq!(deleted(&server), by_own_id("one"), "{kind}");
        let server = server.lock().unwrap();
        let doc = Document::parse(&server.gets[0]).unwrap();
        assert_eq!(el(&doc, "BaseShape").and_then(|n| n.text()), Some("IdOnly"));
        let fields: Vec<_> = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "FieldURI")
            .filter_map(|n| n.attribute("FieldURI"))
            .collect();
        for field in [
            "calendar:CalendarItemType",
            "item:ParentFolderId",
            "calendar:IsCancelled",
            "calendar:AppointmentState",
            "calendar:UID",
            "calendar:MyResponseType",
        ] {
            assert!(fields.contains(&field), "{field}");
        }
        assert!(doc.descendants().any(|n| n.attribute("PropertyId") == Some("33281")));
        assert_eq!(item_ids(&doc), ["one"]);
    }
}

/// An occurrence carries the flag of its series: a single occurrence cancelled alone becomes an
/// exception.
#[tokio::test]
async fn an_occurrence_flagged_by_its_series_is_removed_with_it() {
    let (server, mut session) = exchange_of(&[("occ", removable("Occurrence", CALENDAR, STATE_FLAGGED))]).await;
    remove(&mut session, &mut Bodies::default(), "occ", None).await.unwrap();
    assert_eq!(deleted(&server), with_series("occ"));
}

#[tokio::test]
async fn a_live_meeting_is_left_and_said_so() {
    for kind in ["Single", "Occurrence", "Exception"] {
        let (server, mut session) = exchange_of(&[("one", removable(kind, CALENDAR, LIVE))]).await;
        let e = remove(&mut session, &mut Bodies::default(), "one", None)
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Said(Say::CalendarChanged)), "{kind}: {e}");
        assert_eq!(ops(&server), ["GetFolder", "GetItem"], "{kind}");
    }
}

/// A letter about one occurrence is not indexed, so a cancelling letter cancels the series.
#[tokio::test]
async fn a_meeting_cancelled_by_a_letter_goes_with_what_the_letter_cancels() {
    for (kind, want) in [
        ("Single", by_own_id("one")),
        ("Occurrence", with_series("one")),
        ("Exception", with_series("one")),
    ] {
        let (server, mut session) = exchange_of(&[("one", removable(kind, CALENDAR, LIVE))]).await;
        remove(&mut session, &mut Bodies::default(), "one", Some(0))
            .await
            .unwrap();
        assert_eq!(deleted(&server), want, "{kind}");
    }
}

/// A cancellation sent to one removed attendee carries the organizer's meeting's UID too.
#[tokio::test]
async fn a_letter_does_not_cancel_the_organizer_s_meeting() {
    let mine = accepted_as("Single", CALENDAR, LIVE, "Organizer");
    let (server, mut session) = exchange_of(&[("one", mine)]).await;
    let e = remove(&mut session, &mut Bodies::default(), "one", Some(0))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Said(Say::CalendarChanged)), "{e}");
    assert!(deleted(&server).is_empty());
}

/// A view gives occurrences, never the series itself.
#[tokio::test]
async fn a_series_named_by_its_own_id_is_refused() {
    let (server, mut session) = exchange_of(&[("series", removable("RecurringMaster", CALENDAR, FLAGGED))]).await;
    let e = remove(&mut session, &mut Bodies::default(), "series", Some(0))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Protocol(_)), "{e}");
    assert!(deleted(&server).is_empty());
}

/// The id comes from the plugin: a meeting in Deleted Items or another folder stays.
#[tokio::test]
async fn a_meeting_outside_the_calendars_of_the_mailbox_is_left() {
    let elsewhere = removable("Single", "AAMkBin=", FLAGGED);
    let nowhere =
        removable("Single", CALENDAR, FLAGGED).replace(r#"<t:ParentFolderId Id="AAMkCal=" ChangeKey="F"/>"#, "");
    for xml in [elsewhere, nowhere] {
        let (server, mut session) = exchange_of(&[("one", xml)]).await;
        let e = remove(&mut session, &mut Bodies::default(), "one", Some(0))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{e}");
        assert!(deleted(&server).is_empty());
    }
}

#[tokio::test]
async fn a_meeting_gone_already_is_removed() {
    let (server, mut session) = exchange_of(&[]).await;
    server.lock().unwrap().refused = vec![("gone".to_owned(), "ErrorItemNotFound")];
    remove(&mut session, &mut Bodies::default(), "gone", None)
        .await
        .unwrap();
    assert_eq!(ops(&server), ["GetFolder", "GetItem"]);

    let (server, mut session) = exchange_of(&[("late", removable("Single", CALENDAR, FLAGGED))]).await;
    server.lock().unwrap().undeletable = vec![("late".to_owned(), "ErrorItemNotFound")];
    remove(&mut session, &mut Bodies::default(), "late", None)
        .await
        .unwrap();
    assert_eq!(ops(&server), ["GetFolder", "GetItem", "DeleteItem"]);
}

#[tokio::test]
async fn a_refused_removal_is_an_ews_error_with_its_code() {
    let (server, mut session) = exchange_of(&[("one", removable("Single", CALENDAR, FLAGGED))]).await;
    server.lock().unwrap().undeletable = vec![("one".to_owned(), "ErrorAccessDenied")];
    match remove(&mut session, &mut Bodies::default(), "one", None).await {
        Err(Error::Ews { code, .. }) => assert_eq!(code, "ErrorAccessDenied"),
        other => panic!("expected an EWS error, got {other:?}"),
    }
}

/// The id comes from the plugin: an item that is not a meeting, a letter say, stays where it is.
#[tokio::test]
async fn only_a_meeting_is_removed() {
    let (server, mut session) = exchange_of(&[]).await;
    server.lock().unwrap().letters = vec!["letter".to_owned()];
    match remove(&mut session, &mut Bodies::default(), "letter", Some(0)).await {
        Err(Error::Protocol(_)) => {}
        other => panic!("expected a protocol error, got {other:?}"),
    }
    assert_eq!(ops(&server), ["GetFolder", "GetItem"]);
}

#[tokio::test]
async fn a_removed_meeting_s_body_is_forgotten() {
    let (server, mut session) = exchange_with(&meeting("one", START, END, ""), &[("one", TEAMS_BODY)]).await;
    server.lock().unwrap().items = vec![("one".to_owned(), removable("Single", CALENDAR, FLAGGED))];
    let mut bodies = Bodies::default();
    read(&mut session, &mut bodies, CALENDAR).await;
    remove(&mut session, &mut bodies, "one", None).await.unwrap();
    // The fake still lists it: its body is asked again, after the `GetItem` of the removal.
    read(&mut session, &mut bodies, CALENDAR).await;
    assert_eq!(asked_bodies(&server), [vec!["one"], vec!["one"], vec!["one"]]);
}

/// Run again, the removal could find the meeting in Deleted Items, out of the calendars.
#[tokio::test]
async fn a_removal_without_an_answer_is_unconfirmed_and_not_sent_again() {
    let (server, mut session) = exchange_of(&[("one", removable("Single", CALENDAR, FLAGGED))]).await;
    server.lock().unwrap().silent_deletes = true;
    let e = remove(&mut session, &mut Bodies::default(), "one", None)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Said(Say::CalendarUnconfirmed)), "{e}");
    assert_eq!(ops(&server), ["GetFolder", "GetItem", "DeleteItem"]);
    assert_eq!(server.lock().unwrap().deletes.len(), 1);
}
