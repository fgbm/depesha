//! The meetings of an Exchange calendar for a window: one `FindItem` with a `CalendarView`.
//! A fake Exchange on a local socket; no stand needed.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use depesha_calendar::{Event, Mine, ews};
use depesha_core::Error;
use depesha_core::account::{Credentials, EwsConfig};
use depesha_core::calendar::{Party, Wall};
use depesha_core::ews::Session;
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

struct Server {
    find: Find,
    /// Every operation asked for, in order.
    ops: Vec<String>,
    /// Each `FindItem` as it came, envelope and all, to parse with its namespaces.
    finds: Vec<String>,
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

fn answer(server: &mut Server, request: &str) -> String {
    let doc = Document::parse(request).expect("request XML");
    let op = el(&doc, "Body").and_then(|b| b.first_element_child()).unwrap();
    let op = op.tag_name().name();
    server.ops.push(op.to_owned());
    let message = match op {
        // `ews::connect` logs in by reading the inbox.
        "GetFolder" => ok(
            op,
            r#"<m:Folders><t:Folder><t:FolderId Id="I"/></t:Folder></m:Folders>"#,
        ),
        "FindItem" => {
            server.finds.push(request.to_owned());
            match &server.find {
                Find::Items(items) => ok(op, &root("true", items)),
                Find::Cut(items) => ok(op, &root("false", items)),
                Find::NoRoot => ok(op, ""),
                Find::Refused(code) => err(op, code),
            }
        }
        other => panic!("unexpected EWS operation {other}"),
    };
    wrap(op, &message)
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
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/xml; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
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
        ops: Vec::new(),
        finds: Vec::new(),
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

async fn events_of(items: &str) -> Vec<Event> {
    let (_, mut session) = exchange(Find::Items(items.to_owned())).await;
    let (from, to) = week();
    ews::events(&mut session, ACCOUNT, from, to).await.unwrap()
}

/// A `CalendarItem` with its id, subject and times; `more` holds the rest of its properties.
fn meeting(id: &str, start: &str, end: &str, more: &str) -> String {
    format!(
        r#"<t:CalendarItem><t:ItemId Id="{id}" ChangeKey="CK-{id}"/><t:Start>{start}</t:Start><t:End>{end}</t:End>{more}</t:CalendarItem>"#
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
    let events = ews::events(&mut session, ACCOUNT, from, to).await.unwrap();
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
    assert_eq!(folder[0].tag_name().name(), "DistinguishedFolderId");
    assert_eq!(folder[0].attribute("Id"), Some("calendar"));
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
            "calendar:UID",
        ]
    );
    assert!(el(&doc, "Restriction").is_none() && el(&doc, "IndexedPageItemView").is_none());
}

#[tokio::test]
async fn a_meeting_parses_into_an_event() {
    let items = meeting(
        "AAMk1",
        "2026-12-09T07:00:00Z",
        "2026-12-09T08:30:00Z",
        &format!(
            "<t:Subject>Планёрка &amp; итоги</t:Subject><t:UID>040000008200E00074C5B7101A82E008</t:UID><t:IsAllDayEvent>false</t:IsAllDayEvent><t:Location>Переговорная 3</t:Location><t:IsCancelled>false</t:IsCancelled><t:MyResponseType>Accept</t:MyResponseType>{}",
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
            calendar: None,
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
    assert_eq!(events[0].title, "Отменено: Обзор");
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
    match ews::events(&mut session, ACCOUNT, from, to).await {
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
            calendar: None,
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
    match ews::events(&mut session, ACCOUNT, from, to).await {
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
