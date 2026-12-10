//! The calendars of a CalDAV mailbox and their meetings for a window. A fake server on a local
//! socket answers the way Yandex does, as far as that is known; no stand needed.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use depesha_calendar::Mine;
use depesha_calendar::caldav::{Auth, CalDav, Calendar};
use depesha_core::{Error, ErrorKind};
use roxmltree::Document;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const PRINCIPAL: &str = "/principals/users/me%40yandex.ru/";
const HOME: &str = "/calendars/me%40yandex.ru/";
const EVENTS: &str = "/calendars/me%40yandex.ru/events-1/";
const WORK: &str = "/calendars/me%40yandex.ru/events-2/";
const TODOS: &str = "/calendars/me%40yandex.ru/todos-3/";

/// `Aladdin:open sesame`, the example of RFC 7617.
const BASIC: &str = "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==";

/// How the fake writes an href.
#[derive(Clone, Copy)]
enum Hrefs {
    Path,
    Url,
    /// Relative to the path the request went to.
    Relative,
}

struct Fake {
    hrefs: Hrefs,
    /// `http://127.0.0.1:port`.
    origin: String,
    /// What `/` answers with instead: a status and a `Location`, none when empty.
    root: Option<(u16, String)>,
    /// Every request is answered with this status.
    refuse: Option<u16>,
    home_gone: bool,
    /// The first answer is cut off in the middle of its XML.
    garbled: bool,
    /// The first answer is a multistatus without `current-user-principal`.
    silent: bool,
    report: String,
    requests: Vec<Request>,
    connections: usize,
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    depth: Option<String>,
    authorization: Option<String>,
    body: String,
}

type Shared = Arc<Mutex<Fake>>;

impl Fake {
    fn href(&self, from: &str, to: &str) -> String {
        match self.hrefs {
            Hrefs::Path => to.to_owned(),
            Hrefs::Url => format!("{}{to}", self.origin),
            Hrefs::Relative => relative(from, to),
        }
    }
}

/// `to` relative to the collection `from`, with `../` where it climbs.
fn relative(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.trim_end_matches('/').split('/').collect();
    let to: Vec<&str> = to.split('/').collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    format!("{}{}", "../".repeat(from.len() - common), to[common..].join("/"))
}

fn multistatus(responses: &[String]) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:ICAL="http://apple.com/ns/ical/" xmlns:CS="http://calendarserver.org/ns/">{}</D:multistatus>"#,
        responses.concat()
    )
}

fn response(href: &str, propstats: &str) -> String {
    format!("<D:response><D:href>{href}</D:href>{propstats}</D:response>")
}

fn propstat(status: &str, props: &str) -> String {
    format!("<D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 {status}</D:status></D:propstat>")
}

fn found(props: &str) -> String {
    propstat("200 OK", props)
}

fn listing(fake: &Fake) -> String {
    let calendar = "<D:resourcetype><D:collection/><C:calendar/></D:resourcetype>";
    multistatus(&[
        response(
            &fake.href(HOME, HOME),
            &found("<D:resourcetype><D:collection/></D:resourcetype><D:displayname>me</D:displayname>"),
        ),
        response(
            &fake.href(HOME, EVENTS),
            &found(&format!(
                r#"{calendar}<D:displayname>Мои события</D:displayname><ICAL:calendar-color>#0071BBFF</ICAL:calendar-color><C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set><CS:getctag>ctag-1</CS:getctag>"#
            )),
        ),
        response(
            &fake.href(HOME, WORK),
            &format!(
                "{}{}",
                found(&format!(
                    "{calendar}<D:displayname>Работа</D:displayname><CS:getctag>ctag-2</CS:getctag>"
                )),
                propstat(
                    "404 Not Found",
                    "<ICAL:calendar-color/><C:supported-calendar-component-set/>"
                )
            ),
        ),
        response(
            &fake.href(HOME, TODOS),
            &found(&format!(
                r#"{calendar}<D:displayname>Дела</D:displayname><C:supported-calendar-component-set><C:comp name="VTODO"/></C:supported-calendar-component-set>"#
            )),
        ),
    ])
}

fn answer(fake: &Fake, req: &Request) -> (u16, String, String) {
    let none = String::new;
    if let Some(status) = fake.refuse {
        return (status, none(), none());
    }
    let first = fake.requests.is_empty();
    if fake.garbled && first {
        return (
            207,
            none(),
            r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/</D:href>"#.to_owned(),
        );
    }
    if fake.silent && first {
        return (
            207,
            none(),
            multistatus(&[response("/", &found("<D:displayname>x</D:displayname>"))]),
        );
    }
    let path = req.path.as_str();
    if path == "/"
        && let Some((status, location)) = &fake.root
    {
        return (*status, location.clone(), none());
    }
    match (req.method.as_str(), path) {
        ("PROPFIND", "/.well-known/caldav") => (301, PRINCIPAL.to_owned(), none()),
        ("PROPFIND", "/" | PRINCIPAL) if req.body.contains("current-user-principal") => {
            let principal = format!(
                "<D:current-user-principal><D:href>{}</D:href></D:current-user-principal>",
                fake.href(path, PRINCIPAL)
            );
            (
                207,
                none(),
                multistatus(&[response(&fake.href(path, path), &found(&principal))]),
            )
        }
        ("PROPFIND", PRINCIPAL) => {
            let home = format!(
                "<C:calendar-home-set><D:href>{}</D:href></C:calendar-home-set>",
                fake.href(PRINCIPAL, HOME)
            );
            (
                207,
                none(),
                multistatus(&[response(&fake.href(PRINCIPAL, PRINCIPAL), &found(&home))]),
            )
        }
        ("PROPFIND", HOME) if fake.home_gone => (404, none(), none()),
        ("PROPFIND", HOME) => (207, none(), listing(fake)),
        ("REPORT", EVENTS) => (207, none(), fake.report.clone()),
        _ => (404, none(), none()),
    }
}

async fn connection(stream: TcpStream, fake: Shared) {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    loop {
        let mut start = String::new();
        if r.read_line(&mut start).await.unwrap_or(0) == 0 {
            return;
        }
        let mut words = start.split_whitespace();
        let method = words.next().unwrap_or_default().to_owned();
        let path = words.next().unwrap_or_default().to_owned();
        let (mut len, mut depth, mut authorization) = (0, None, None);
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            let value = value.trim().to_owned();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => len = value.parse().unwrap(),
                "depth" => depth = Some(value),
                "authorization" => authorization = Some(value),
                _ => {}
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).await.unwrap();
        let request = Request {
            method,
            path,
            depth,
            authorization,
            body: String::from_utf8(body).unwrap(),
        };
        let (status, location, reply) = {
            let mut fake = fake.lock().unwrap();
            let answer = answer(&fake, &request);
            fake.requests.push(request);
            answer
        };
        let location = if location.is_empty() {
            String::new()
        } else {
            format!("Location: {location}\r\n")
        };
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/xml; charset=utf-8\r\n{location}Content-Length: {}\r\n\r\n",
            reply.len()
        );
        if w.write_all(format!("{head}{reply}").as_bytes()).await.is_err() {
            return;
        }
    }
}

/// A fake server set up by `setup`, and its base URL.
async fn server(setup: impl FnOnce(&mut Fake)) -> (Shared, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut fake = Fake {
        hrefs: Hrefs::Path,
        origin: origin.clone(),
        root: None,
        refuse: None,
        home_gone: false,
        garbled: false,
        silent: false,
        report: String::new(),
        requests: Vec::new(),
        connections: 0,
    };
    setup(&mut fake);
    let shared = Arc::new(Mutex::new(fake));
    let fake = shared.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            fake.lock().unwrap().connections += 1;
            tokio::spawn(connection(stream, fake.clone()));
        }
    });
    (shared, format!("{origin}/"))
}

fn aladdin() -> Auth {
    Auth::Basic {
        user: "Aladdin".into(),
        password: "open sesame".into(),
    }
}

async fn calendars_of(setup: impl FnOnce(&mut Fake)) -> (Shared, depesha_core::Result<Vec<Calendar>>) {
    let (fake, base) = server(setup).await;
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    let found = dav.calendars().await;
    (fake, found)
}

fn yandex_calendars() -> Vec<Calendar> {
    vec![
        Calendar {
            href: EVENTS.into(),
            name: "Мои события".into(),
            color: Some("#0071BBFF".into()),
            ctag: Some("ctag-1".into()),
        },
        Calendar {
            href: WORK.into(),
            name: "Работа".into(),
            color: None,
            ctag: Some("ctag-2".into()),
        },
    ]
}

fn paths(fake: &Shared) -> Vec<String> {
    fake.lock().unwrap().requests.iter().map(|r| r.path.clone()).collect()
}

#[tokio::test]
async fn finds_the_calendars_of_a_mailbox() {
    let (fake, found) = calendars_of(|_| {}).await;
    assert_eq!(found.unwrap(), yandex_calendars());
    let fake = fake.lock().unwrap();
    let asked: Vec<(&str, &str, Option<&str>)> = fake
        .requests
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str(), r.depth.as_deref()))
        .collect();
    assert_eq!(
        asked,
        [
            ("PROPFIND", "/", Some("0")),
            ("PROPFIND", PRINCIPAL, Some("0")),
            ("PROPFIND", HOME, Some("1")),
        ]
    );
    assert!(fake.requests.iter().all(|r| r.authorization.as_deref() == Some(BASIC)));
    assert!(fake.requests[2].body.contains("calendar-color"));
    assert!(fake.requests[2].body.contains("getctag"));
    assert_eq!(fake.connections, 1, "one connection for the whole session");
}

#[tokio::test]
async fn takes_hrefs_written_as_urls_or_relative_paths() {
    for hrefs in [Hrefs::Url, Hrefs::Relative] {
        let (fake, found) = calendars_of(|f| f.hrefs = hrefs).await;
        assert_eq!(found.unwrap(), yandex_calendars());
        assert_eq!(paths(&fake), ["/", PRINCIPAL, HOME]);
    }
}

#[tokio::test]
async fn follows_a_redirect_within_the_server() {
    for status in [301, 302, 307, 308] {
        let (fake, found) = calendars_of(|f| f.root = Some((status, PRINCIPAL.into()))).await;
        assert_eq!(found.unwrap(), yandex_calendars(), "{status}");
        assert_eq!(paths(&fake), ["/", PRINCIPAL, PRINCIPAL, HOME]);
    }
    let (fake, base) = server(|_| {}).await;
    let origin = fake.lock().unwrap().origin.clone();
    fake.lock().unwrap().root = Some((301, format!("{origin}{PRINCIPAL}")));
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    assert_eq!(dav.calendars().await.unwrap(), yandex_calendars());
}

#[tokio::test]
async fn refuses_a_redirect_to_another_server() {
    let (fake, base) = server(|_| {}).await;
    let port = fake.lock().unwrap().origin.rsplit(':').next().unwrap().to_owned();
    for location in [
        "http://elsewhere.example/principals/".to_owned(),
        format!("https://127.0.0.1:{port}/"),
        "http://127.0.0.1:1/".to_owned(),
    ] {
        fake.lock().unwrap().root = Some((302, location.clone()));
        fake.lock().unwrap().requests.clear();
        let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
        let e = dav.calendars().await.unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{location}: {e}");
        assert_eq!(paths(&fake), ["/"], "{location}");
    }
}

#[tokio::test]
async fn gives_up_on_a_redirect_loop() {
    let (fake, found) = calendars_of(|f| f.root = Some((302, "/".into()))).await;
    assert!(matches!(found.unwrap_err(), Error::Protocol(_)));
    assert_eq!(paths(&fake).len(), 4, "the first request and three redirects");
}

#[tokio::test]
async fn looks_at_the_well_known_address_when_the_base_has_no_dav() {
    for status in [404, 405] {
        let (fake, found) = calendars_of(|f| f.root = Some((status, String::new()))).await;
        assert_eq!(found.unwrap(), yandex_calendars(), "{status}");
        assert_eq!(paths(&fake), ["/", "/.well-known/caldav", PRINCIPAL, PRINCIPAL, HOME]);
    }
}

#[tokio::test]
async fn a_refused_login_is_an_auth_error() {
    for status in [401, 403] {
        let (_, found) = calendars_of(|f| f.refuse = Some(status)).await;
        assert_eq!(found.unwrap_err().kind(), ErrorKind::Auth, "{status}");
    }
}

#[tokio::test]
async fn a_missing_home_is_not_found() {
    let (_, found) = calendars_of(|f| f.home_gone = true).await;
    assert!(matches!(found.unwrap_err(), Error::NotFound));
}

#[tokio::test]
async fn a_bad_answer_is_a_protocol_error() {
    let (_, found) = calendars_of(|f| f.garbled = true).await;
    assert_eq!(found.unwrap_err().tag(), "protocol");
    let (_, found) = calendars_of(|f| f.silent = true).await;
    assert_eq!(found.unwrap_err().tag(), "protocol");
}

#[tokio::test]
async fn never_sends_a_login_over_plain_http_to_another_machine() {
    for base in ["http://caldav.example.org/", "http://192.168.1.10:8080/dav/"] {
        let e = CalDav::new(base, &aladdin(), None).err().unwrap();
        assert!(matches!(e, Error::NoTls), "{base}: {e}");
        let e = CalDav::new(base, &Auth::Bearer("t".into()), None).err().unwrap();
        assert!(matches!(e, Error::NoTls), "{base}: {e}");
    }
    for base in [
        "https://caldav.example.org/",
        "http://localhost:1/",
        "http://127.0.0.1:1/",
    ] {
        assert!(CalDav::new(base, &aladdin(), None).is_ok(), "{base}");
    }
}

#[tokio::test]
async fn sends_the_bearer_token() {
    let (fake, base) = server(|_| {}).await;
    let mut dav = CalDav::new(&base, &Auth::Bearer("ya29.token".into()), None).unwrap();
    assert_eq!(dav.calendars().await.unwrap(), yandex_calendars());
    let fake = fake.lock().unwrap();
    assert_eq!(fake.requests.len(), 3);
    assert!(
        fake.requests
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer ya29.token"))
    );
}

const SINGLE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Yandex LLC//Yandex Calendar//EN\r\n\
    BEGIN:VEVENT\r\nUID:single@yandex.ru\r\nDTSTART:20261208T090000Z\r\nDTEND:20261208T100000Z\r\n\
    SUMMARY:Обед & кофе <у окна>\r\nORGANIZER;CN=Анна:mailto:anna@yandex.ru\r\n\
    ATTENDEE;PARTSTAT=ACCEPTED:mailto:me@yandex.ru\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// Mondays at 10:00 in Moscow; the one of December 14 is moved to Tuesday at noon.
const WEEKLY: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Yandex LLC//Yandex Calendar//EN\r\n\
    BEGIN:VTIMEZONE\r\nTZID:Europe/Moscow\r\nBEGIN:STANDARD\r\nDTSTART:19700101T000000\r\n\
    TZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\nTZNAME:MSK\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
    BEGIN:VEVENT\r\nUID:weekly@yandex.ru\r\nDTSTART;TZID=Europe/Moscow:20261102T100000\r\n\
    DTEND;TZID=Europe/Moscow:20261102T110000\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\nSUMMARY:Планёрка\r\n\
    END:VEVENT\r\nBEGIN:VEVENT\r\nUID:weekly@yandex.ru\r\nRECURRENCE-ID;TZID=Europe/Moscow:20261214T100000\r\n\
    DTSTART;TZID=Europe/Moscow:20261215T120000\r\nDTEND;TZID=Europe/Moscow:20261215T130000\r\n\
    SUMMARY:Планёрка\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn report() -> String {
    multistatus(&[
        response(
            &format!("{EVENTS}single.ics"),
            &found(&format!(
                r#"<D:getetag>"1"</D:getetag><C:calendar-data>{}</C:calendar-data>"#,
                escape(SINGLE)
            )),
        ),
        response(
            &format!("{EVENTS}weekly.ics"),
            &found(&format!(
                r#"<D:getetag>"2"</D:getetag><C:calendar-data><![CDATA[{WEEKLY}]]></C:calendar-data>"#
            )),
        ),
        response(
            &format!("{EVENTS}gone.ics"),
            &format!(
                "{}{}",
                found(r#"<D:getetag>"3"</D:getetag>"#),
                propstat("404 Not Found", "<C:calendar-data/>")
            ),
        ),
        format!(
            "<D:response><D:href>{EVENTS}hidden.ics</D:href><D:status>HTTP/1.1 403 Forbidden</D:status></D:response>"
        ),
    ])
}

/// Two weeks from Monday, December 7, in Moscow (UTC+3).
fn fortnight() -> (DateTime<Utc>, DateTime<Utc>) {
    (
        Utc.with_ymd_and_hms(2026, 12, 6, 21, 0, 0).unwrap(),
        Utc.with_ymd_and_hms(2026, 12, 20, 21, 0, 0).unwrap(),
    )
}

#[tokio::test]
async fn reads_the_meetings_of_a_window() {
    let (fake, base) = server(|f| f.report = report()).await;
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    let (from, to) = fortnight();
    let me = ["Me@Yandex.ru".to_owned()];
    let mut events = dav.events(EVENTS, from, to, "acc", &me).await.unwrap();
    events.sort_by(|a, b| a.id.cmp(&b.id));
    let got: Vec<(String, &str, &str)> = events
        .iter()
        .map(|e| {
            let w = &e.start;
            let at = format!("{:04}{:02}{:02} {:02}:{:02}", w.year, w.month, w.day, w.hour, w.minute);
            (at, e.title.as_str(), e.id.as_str())
        })
        .collect();
    let single = format!("{EVENTS}single.ics");
    let weekly = format!("{EVENTS}weekly.ics");
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(
        (got[0].0.as_str(), got[0].1, got[0].2),
        ("20261208 09:00", "Обед & кофе <у окна>", single.as_str())
    );
    assert_eq!((got[1].0.as_str(), got[1].1), ("20261207 10:00", "Планёрка"));
    assert_eq!((got[2].0.as_str(), got[2].1), ("20261215 12:00", "Планёрка"));
    assert!(got[1].2.starts_with(&format!("{weekly}#")) && got[2].2.starts_with(&format!("{weekly}#")));
    assert_eq!(events[0].mine, Mine::Accepted);
    assert_eq!(events[1].start.offset, Some(3 * 3600));
    assert!(events.iter().all(|e| e.account_id == "acc"));

    let fake = fake.lock().unwrap();
    assert_eq!(fake.requests.len(), 1);
    let req = &fake.requests[0];
    assert_eq!(
        (req.method.as_str(), req.path.as_str(), req.depth.as_deref()),
        ("REPORT", EVENTS, Some("1"))
    );
    let doc = Document::parse(&req.body).unwrap();
    let caldav = "urn:ietf:params:xml:ns:caldav";
    let filters: Vec<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name((caldav, "comp-filter")))
        .filter_map(|n| n.attribute("name"))
        .collect();
    assert_eq!(filters, ["VCALENDAR", "VEVENT"]);
    let range = doc
        .descendants()
        .find(|n| n.has_tag_name((caldav, "time-range")))
        .unwrap();
    assert_eq!(
        (range.attribute("start"), range.attribute("end")),
        (Some("20261206T210000Z"), Some("20261220T210000Z"))
    );
    assert!(doc.descendants().any(|n| n.has_tag_name(("DAV:", "getetag"))));
    assert!(doc.descendants().any(|n| n.has_tag_name((caldav, "calendar-data"))));
}
