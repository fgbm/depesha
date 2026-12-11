//! The calendars of a CalDAV mailbox and their meetings for a window. A fake server on a local
//! socket answers the way Yandex does, as far as that is known; no stand needed.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use depesha_calendar::caldav::{Auth, CalDav, Calendar, google};
use depesha_calendar::{Event, Mine};
use depesha_core::http::Url;
use depesha_core::{Error, ErrorKind, Say};
use roxmltree::Document;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const PRINCIPAL: &str = "/principals/users/me%40yandex.ru/";
const HOME: &str = "/calendars/me%40yandex.ru/";
const EVENTS: &str = "/calendars/me%40yandex.ru/events-1/";
const WORK: &str = "/calendars/me%40yandex.ru/events-2/";
const TODOS: &str = "/calendars/me%40yandex.ru/todos-3/";
const SHARED: &str = "/calendars/shared/";
const TEAM: &str = "/calendars/shared/team/";
const ELSEWHERE: &str = "http://elsewhere.example/calendars/me/";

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
    /// Requests to this path, or every request when none, are answered with this status.
    refuse: Option<(u16, Option<&'static str>)>,
    /// The body of a refused request; `{authorization}` in it stands for the request's
    /// `Authorization`, as a server that echoes the request back.
    refusal: &'static str,
    /// How many requests a connection answers; it drops the next one unanswered, as a server
    /// whose keep-alive ran out just as the request came. No limit when none.
    answers: Option<usize>,
    /// How many requests the whole server answers; it drops every later one unanswered, on a
    /// fresh connection too. No limit when none.
    served: Option<usize>,
    /// The href of `current-user-principal`, written as it is, instead of the fake's own.
    principal: Option<String>,
    /// The hrefs of `calendar-home-set`, written as they are, instead of the fake's own.
    homes: Option<Vec<String>>,
    /// More collections the fake lists: the request path and the multistatus.
    more: Vec<(&'static str, String)>,
    /// Answers to a `PROPFIND` that asks for one property, before `more`: the request path, the
    /// property and the multistatus.
    props: Vec<(&'static str, &'static str, String)>,
    /// The first answer is broken XML: an unknown entity, then the end cut off.
    garbled: bool,
    /// The first answer is a multistatus without `current-user-principal`.
    silent: bool,
    report: String,
    /// The calendar objects `GET`, `PUT` and `DELETE` reach.
    objects: Vec<Object>,
    /// Another client changes an object just after a `GET` of it.
    changed_after_read: bool,
    /// A `GET` of an object is answered without its ETag.
    etagless: bool,
    requests: Vec<Request>,
    connections: usize,
}

/// A calendar object with its ETag, which a `PUT` changes.
struct Object {
    path: String,
    etag: String,
    ics: String,
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    depth: Option<String>,
    authorization: Option<String>,
    if_match: Option<String>,
    content_type: Option<String>,
    schedule_reply: Option<String>,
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

fn calendar_at(href: &str, name: Option<&str>) -> String {
    let name = name
        .map(|n| format!("<D:displayname>{n}</D:displayname>"))
        .unwrap_or_default();
    response(
        href,
        &found(&format!(
            "<D:resourcetype><D:collection/><C:calendar/></D:resourcetype>{name}"
        )),
    )
}

fn answer(fake: &Fake, req: &Request) -> (u16, String, String) {
    let none = String::new;
    if let Some((status, at)) = fake.refuse
        && at.is_none_or(|at| at == req.path)
    {
        let echoed = req.authorization.as_deref().unwrap_or_default();
        return (status, none(), fake.refusal.replace("{authorization}", echoed));
    }
    let first = fake.requests.is_empty();
    if fake.garbled && first {
        return (
            207,
            none(),
            r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/&secret;</D:href>"#.to_owned(),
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
    if req.method == "PROPFIND"
        && let Some((_, _, list)) = fake
            .props
            .iter()
            .find(|(at, asked, _)| *at == path && req.body.contains(asked))
    {
        return (207, none(), list.clone());
    }
    if req.method == "PROPFIND"
        && let Some((_, list)) = fake.more.iter().find(|(at, _)| *at == path)
    {
        return (207, none(), list.clone());
    }
    match (req.method.as_str(), path) {
        ("PROPFIND", "/.well-known/caldav") => (301, PRINCIPAL.to_owned(), none()),
        ("PROPFIND", "/" | PRINCIPAL) if req.body.contains("current-user-principal") => {
            let principal = format!(
                "<D:current-user-principal><D:href>{}</D:href></D:current-user-principal>",
                fake.principal.clone().unwrap_or_else(|| fake.href(path, PRINCIPAL))
            );
            (
                207,
                none(),
                multistatus(&[response(&fake.href(path, path), &found(&principal))]),
            )
        }
        ("PROPFIND", PRINCIPAL) => {
            let homes = fake.homes.clone().unwrap_or_else(|| vec![fake.href(PRINCIPAL, HOME)]);
            let hrefs: String = homes.iter().map(|h| format!("<D:href>{h}</D:href>")).collect();
            let home = format!("<C:calendar-home-set>{hrefs}</C:calendar-home-set>");
            (
                207,
                none(),
                multistatus(&[response(&fake.href(PRINCIPAL, PRINCIPAL), &found(&home))]),
            )
        }
        ("PROPFIND", HOME) => (207, none(), listing(fake)),
        ("REPORT", EVENTS) => (207, none(), fake.report.clone()),
        _ => (404, none(), none()),
    }
}

/// The answer to a `GET`, a `PUT` or a `DELETE` of an object, with its headers: a write with an
/// `If-Match` of another ETag is refused with 412. None for a refused request or another method.
fn object(fake: &mut Fake, req: &Request) -> Option<(u16, String, String)> {
    let refused = fake.refuse.is_some_and(|(_, at)| at.is_none_or(|at| at == req.path));
    if refused || !matches!(req.method.as_str(), "GET" | "PUT" | "DELETE") {
        return None;
    }
    let Some(n) = fake.objects.iter().position(|o| o.path == req.path) else {
        return Some((404, String::new(), String::new()));
    };
    let stale = req.if_match.as_ref().is_some_and(|m| *m != fake.objects[n].etag);
    Some(match req.method.as_str() {
        "GET" => {
            let (changes, etagless) = (fake.changed_after_read, fake.etagless);
            let o = &mut fake.objects[n];
            let etag = if etagless {
                String::new()
            } else {
                format!("ETag: {}\r\n", o.etag)
            };
            let answer = (200, etag, o.ics.clone());
            if changes {
                o.etag = format!("\"{}-theirs\"", o.etag.trim_matches('"'));
            }
            answer
        }
        _ if stale => (412, String::new(), String::new()),
        "PUT" => {
            let o = &mut fake.objects[n];
            o.ics.clone_from(&req.body);
            o.etag = format!("\"{}-put\"", o.etag.trim_matches('"'));
            (204, String::new(), String::new())
        }
        _ => {
            fake.objects.remove(n);
            (204, String::new(), String::new())
        }
    })
}

async fn connection(stream: TcpStream, fake: Shared) {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    for answered in 0.. {
        let mut start = String::new();
        if r.read_line(&mut start).await.unwrap_or(0) == 0 {
            return;
        }
        let drops = {
            let fake = fake.lock().unwrap();
            fake.answers.is_some_and(|n| answered >= n) || fake.served.is_some_and(|n| fake.requests.len() >= n)
        };
        if drops {
            return;
        }
        let mut words = start.split_whitespace();
        let method = words.next().unwrap_or_default().to_owned();
        let path = words.next().unwrap_or_default().to_owned();
        let (mut len, mut depth, mut authorization) = (0, None, None);
        let (mut if_match, mut content_type, mut schedule_reply) = (None, None, None);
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
                "if-match" => if_match = Some(value),
                "content-type" => content_type = Some(value),
                "schedule-reply" => schedule_reply = Some(value),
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
            if_match,
            content_type,
            schedule_reply,
            body: String::from_utf8(body).unwrap(),
        };
        let (status, headers, reply) = {
            let mut fake = fake.lock().unwrap();
            let answer = object(&mut fake, &request).unwrap_or_else(|| {
                let (status, location, reply) = answer(&fake, &request);
                let location = if location.is_empty() {
                    String::new()
                } else {
                    format!("Location: {location}\r\n")
                };
                (status, location, reply)
            });
            fake.requests.push(request);
            answer
        };
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/xml; charset=utf-8\r\n{headers}Content-Length: {}\r\n\r\n",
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
        refusal: "",
        answers: None,
        served: None,
        principal: None,
        homes: None,
        more: Vec::new(),
        props: Vec::new(),
        garbled: false,
        silent: false,
        report: String::new(),
        objects: Vec::new(),
        changed_after_read: false,
        etagless: false,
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
    calendars_as(&aladdin(), setup).await
}

async fn calendars_as(auth: &Auth, setup: impl FnOnce(&mut Fake)) -> (Shared, depesha_core::Result<Vec<Calendar>>) {
    let (fake, base) = server(setup).await;
    let mut dav = CalDav::new(&base, auth, None).unwrap();
    let found = dav.calendars().await;
    (fake, found)
}

/// What a fake set up by `setup` gives for the calendar `EVENTS` over `fortnight`.
async fn events_of(setup: impl FnOnce(&mut Fake)) -> (Shared, depesha_core::Result<Vec<Event>>) {
    let (fake, base) = server(setup).await;
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    let (from, to) = fortnight();
    let found = dav.events(EVENTS, from, to, "acc", &["me@yandex.ru".to_owned()]).await;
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

fn bare_refusal(e: &Error, code: u16) -> bool {
    matches!(e, Error::Said(Say::CalendarHttp { status, reason: None }) if *status == code)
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
        let (_, got) = calendars_of(|f| f.refuse = Some((status, None))).await;
        assert_eq!(got.unwrap_err().kind(), ErrorKind::Auth, "{status}");
        for at in ["/", PRINCIPAL, HOME] {
            let (_, got) = calendars_of(|f| f.refuse = Some((status, Some(at)))).await;
            assert_eq!(got.unwrap_err().kind(), ErrorKind::Auth, "{status} at {at}");
        }
    }
    let (_, got) = events_of(|f| f.refuse = Some((401, Some(EVENTS)))).await;
    assert_eq!(got.unwrap_err().kind(), ErrorKind::Auth);
}

/// One calendar the user lost access to must not hold the whole mailbox as a wrong password.
#[tokio::test]
async fn a_refused_calendar_is_not_a_refused_login() {
    let (_, got) = events_of(|f| f.refuse = Some((403, Some(EVENTS)))).await;
    let e = got.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Other, "{e}");
    assert!(bare_refusal(&e, 403), "{e}");
}

// Google answers 403 to a bearer when its project has the CalDAV API off or does not take the
// scope; a mailbox held as refused would look like one whose grant was revoked.
#[tokio::test]
async fn a_403_refuses_the_login_of_a_password_but_not_of_a_bearer() {
    let bearer = Auth::Bearer("ya29.token".into());
    for at in ["/", PRINCIPAL, HOME] {
        let (_, got) = calendars_as(&bearer, |f| f.refuse = Some((403, Some(at)))).await;
        let e = got.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Other, "{at}: {e}");
        assert!(bare_refusal(&e, 403), "{at}: {e}");
        let (_, got) = calendars_as(&bearer, |f| f.refuse = Some((401, Some(at)))).await;
        assert_eq!(got.unwrap_err().kind(), ErrorKind::Auth, "401 at {at}");
        let (_, got) = calendars_of(|f| f.refuse = Some((403, Some(at)))).await;
        assert_eq!(got.unwrap_err().kind(), ErrorKind::Auth, "Basic at {at}");
    }
}

// What Google answers when the project of the OAuth client has the CalDAV API off, with the
// request's `Authorization` echoed in a field of its own.
const GOOGLE_API_OFF: &str = r#"{
  "error": {
    "code": 403,
    "message": "CalDAV API has not been used in project 123456789012 before or it is disabled. Enable it by visiting https://console.developers.google.com/apis/api/caldav.googleapis.com/overview?project=123456789012 then retry. If you enabled this API recently, wait a few minutes for the action to propagate to our systems and retry.",
    "errors": [
      {
        "message": "CalDAV API has not been used in project 123456789012 before or it is disabled.",
        "domain": "usageLimits",
        "reason": "accessNotConfigured",
        "extendedHelp": "https://console.developers.google.com",
        "debugInfo": "{authorization}"
      }
    ],
    "status": "PERMISSION_DENIED"
  }
}"#;

#[tokio::test]
async fn a_refusal_under_a_bearer_says_the_reason_google_gives() {
    let bearer = Auth::Bearer("ya29.token".into());
    let (_, got) = calendars_as(&bearer, |f| {
        f.refuse = Some((403, None));
        f.refusal = GOOGLE_API_OFF;
    })
    .await;
    let e = got.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Other, "{e}");
    let Error::Said(Say::CalendarHttp { status, reason }) = &e else {
        panic!("{e}");
    };
    assert_eq!(*status, 403);
    assert_eq!(
        reason.as_deref(),
        Some("CalDAV API has not been used in project 123456789012 before or it is disabled.")
    );
    assert!(!e.to_string().contains("ya29"), "{e}");

    let (_, got) = calendars_as(&bearer, |f| {
        f.refuse = Some((403, None));
        f.refusal = "<html><body><h1>403 Forbidden</h1><p>{authorization}</p></body></html>";
    })
    .await;
    let e = got.unwrap_err();
    assert!(bare_refusal(&e, 403), "{e}");
    assert!(!e.to_string().contains("ya29"), "{e}");
}

#[tokio::test]
async fn a_passing_outage_is_a_network_error() {
    for status in [502, 503, 504] {
        let (_, got) = events_of(|f| f.refuse = Some((status, Some(EVENTS)))).await;
        let e = got.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Network, "{status}: {e}");
        assert!(
            matches!(e, Error::Said(Say::CalendarUnavailable { status: s }) if s == status),
            "{status}: {e}"
        );
    }
}

/// The next ask does not come sooner, as it does for a server cut off.
#[tokio::test]
async fn a_server_that_asks_to_wait_is_rate_limited() {
    let (_, got) = events_of(|f| f.refuse = Some((429, Some(EVENTS)))).await;
    let e = got.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::RateLimited, "{e}");
    assert!(
        matches!(e, Error::Said(Say::CalendarUnavailable { status: 429 })),
        "{e}"
    );
}

#[tokio::test]
async fn a_failure_of_the_server_is_not_a_passing_one() {
    let (_, got) = events_of(|f| f.refuse = Some((500, Some(EVENTS)))).await;
    assert_eq!(got.unwrap_err().kind(), ErrorKind::Other);
}

/// `NotFound` reads «письмо не найдено».
#[tokio::test]
async fn a_missing_home_is_not_a_missing_letter() {
    let (_, got) = calendars_of(|f| f.refuse = Some((404, Some(HOME)))).await;
    let e = got.unwrap_err();
    assert!(bare_refusal(&e, 404), "{e}");
}

#[tokio::test]
async fn a_bad_answer_is_a_protocol_error() {
    let (_, got) = calendars_of(|f| f.garbled = true).await;
    let e = got.unwrap_err();
    assert_eq!(e.tag(), "protocol");
    assert!(!e.to_string().contains("secret"), "the text quotes the answer: {e}");
    let (_, got) = calendars_of(|f| f.silent = true).await;
    assert_eq!(got.unwrap_err().tag(), "protocol");
}

#[tokio::test]
async fn sends_again_when_the_server_drops_a_kept_connection() {
    let (fake, got) = calendars_of(|f| f.answers = Some(1)).await;
    assert_eq!(got.unwrap(), yandex_calendars());
    assert_eq!(paths(&fake), ["/", PRINCIPAL, HOME]);
    assert_eq!(fake.lock().unwrap().connections, 3, "one connection per request");
}

#[tokio::test]
async fn does_not_send_again_on_a_fresh_connection() {
    let (fake, got) = calendars_of(|f| f.answers = Some(0)).await;
    let e = got.unwrap_err();
    assert!(e.link_lost(), "{e}");
    assert_eq!(fake.lock().unwrap().connections, 1);
}

#[tokio::test]
async fn sends_again_only_once() {
    let (fake, got) = calendars_of(|f| f.served = Some(1)).await;
    let e = got.unwrap_err();
    assert!(e.link_lost(), "{e}");
    assert_eq!(paths(&fake), ["/"]);
    assert_eq!(
        fake.lock().unwrap().connections,
        2,
        "the kept connection and one fresh one"
    );
}

#[tokio::test]
async fn skips_a_refused_home_when_another_one_answers() {
    for homes in [[HOME, SHARED], [SHARED, HOME]] {
        let (fake, got) = calendars_of(|f| {
            f.homes = Some(homes.map(Into::into).to_vec());
            f.refuse = Some((403, Some(SHARED)));
        })
        .await;
        assert_eq!(got.unwrap(), yandex_calendars(), "{homes:?}");
        assert_eq!(paths(&fake), ["/", PRINCIPAL, homes[0], homes[1]]);
    }
}

/// A list cut short would stand until the session reads it again.
#[tokio::test]
async fn fails_when_a_home_is_lost_to_the_network() {
    let (fake, got) = calendars_of(|f| {
        f.homes = Some(vec![HOME.into(), SHARED.into()]);
        f.served = Some(3);
    })
    .await;
    let e = got.unwrap_err();
    assert!(e.link_lost(), "{e}");
    assert_eq!(paths(&fake), ["/", PRINCIPAL, HOME]);
}

#[tokio::test]
async fn fails_as_the_first_home_when_no_home_answers() {
    const LOST: &str = "/calendars/lost/";
    const GONE: &str = "/calendars/gone/";
    let (fake, got) = calendars_of(|f| f.homes = Some(vec![LOST.into(), GONE.into()])).await;
    let e = got.unwrap_err();
    assert!(bare_refusal(&e, 404), "{e}");
    assert_eq!(paths(&fake), ["/", PRINCIPAL, LOST, GONE]);

    let (_, got) = calendars_of(|f| {
        f.homes = Some(vec![LOST.into(), SHARED.into()]);
        f.refuse = Some((403, Some(SHARED)));
    })
    .await;
    let e = got.unwrap_err();
    assert!(bare_refusal(&e, 404), "{e}");
}

#[tokio::test]
async fn lists_every_home_of_the_mailbox() {
    let (fake, got) = calendars_of(|f| {
        f.homes = Some(vec![HOME.into(), SHARED.into()]);
        f.more
            .push((SHARED, multistatus(&[calendar_at(TEAM, Some("Команда"))])));
    })
    .await;
    let mut want = yandex_calendars();
    want.push(Calendar {
        href: TEAM.into(),
        name: "Команда".into(),
        color: None,
        ctag: None,
    });
    assert_eq!(got.unwrap(), want);
    assert_eq!(paths(&fake), ["/", PRINCIPAL, HOME, SHARED]);
}

#[tokio::test]
async fn goes_to_no_other_server_for_the_principal_or_a_home() {
    let (fake, got) = calendars_of(|f| f.principal = Some("http://elsewhere.example/principals/me/".into())).await;
    assert!(matches!(got.unwrap_err(), Error::Protocol(_)));
    assert_eq!(paths(&fake), ["/"]);

    let (fake, got) = calendars_of(|f| f.homes = Some(vec![ELSEWHERE.into()])).await;
    assert!(matches!(got.unwrap_err(), Error::Protocol(_)));
    assert_eq!(paths(&fake), ["/", PRINCIPAL]);

    let (fake, got) = calendars_of(|f| f.homes = Some(vec![ELSEWHERE.into(), HOME.into()])).await;
    assert_eq!(got.unwrap(), yandex_calendars());
    assert_eq!(paths(&fake), ["/", PRINCIPAL, HOME]);
}

#[tokio::test]
async fn skips_a_calendar_or_a_meeting_on_another_server() {
    let (_, got) = calendars_of(|f| {
        f.homes = Some(vec![SHARED.into()]);
        f.more.push((
            SHARED,
            multistatus(&[
                calendar_at("http://elsewhere.example/calendars/shared/x/", Some("Чужой")),
                calendar_at(TEAM, Some("Команда")),
            ]),
        ));
    })
    .await;
    let names: Vec<String> = got.unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["Команда"]);

    let elsewhere = response(
        "http://elsewhere.example/calendars/me/single.ics",
        &found(&format!("<C:calendar-data>{}</C:calendar-data>", escape(SINGLE))),
    );
    let (_, got) = events_of(|f| f.report = multistatus(&[elsewhere])).await;
    assert!(got.unwrap().is_empty());
}

#[tokio::test]
async fn an_empty_calendar_has_no_meetings() {
    let (_, got) = events_of(|f| f.report = multistatus(&[])).await;
    assert!(got.unwrap().is_empty());
}

#[tokio::test]
async fn a_calendar_without_a_name_is_named_by_its_href() {
    let (_, got) = calendars_of(|f| {
        f.homes = Some(vec![SHARED.into()]);
        f.more.push((SHARED, multistatus(&[calendar_at(TEAM, None)])));
    })
    .await;
    let names: Vec<String> = got.unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["team"]);
}

#[tokio::test]
async fn names_a_calendar_by_its_href_decoded() {
    const FAMILY: &str = "/cal/%D0%A1%D0%B5%D0%BC%D1%8C%D1%8F/";
    const BROKEN: &str = "/cal/a%FFb/";
    let (_, got) = calendars_of(|f| {
        f.homes = Some(vec![SHARED.into()]);
        f.more.push((
            SHARED,
            multistatus(&[calendar_at(FAMILY, None), calendar_at(BROKEN, None)]),
        ));
    })
    .await;
    let got: Vec<(String, String)> = got.unwrap().into_iter().map(|c| (c.href, c.name)).collect();
    assert_eq!(
        got,
        [
            (FAMILY.to_owned(), "Семья".to_owned()),
            (BROKEN.to_owned(), "a\u{FFFD}b".to_owned())
        ]
    );
}

#[tokio::test]
async fn percent_encodes_the_base_path() {
    let (fake, base) = server(|_| {}).await;
    let mut dav = CalDav::new(&format!("{base}dav/Мой дом/"), &aladdin(), None).unwrap();
    assert_eq!(dav.calendars().await.unwrap(), yandex_calendars());
    assert_eq!(paths(&fake)[0], "/dav/%D0%9C%D0%BE%D0%B9%20%D0%B4%D0%BE%D0%BC/");
}

#[tokio::test]
async fn percent_encodes_an_href_once() {
    const HOUSE: &str = "/calendars/%D0%9C%D0%BE%D0%B9%20%D0%B4%D0%BE%D0%BC/";
    const BENCH: &str = "/calendars/work%20bench/";
    let (fake, got) = calendars_of(|f| {
        f.homes = Some(vec!["/calendars/Мой дом/".into(), BENCH.into()]);
        f.more
            .push((HOUSE, multistatus(&[calendar_at("/calendars/Мой дом/Встречи/", None)])));
        f.more.push((BENCH, multistatus(&[])));
    })
    .await;
    let calendars = got.unwrap();
    assert_eq!(paths(&fake), ["/", PRINCIPAL, HOUSE, BENCH]);
    assert_eq!(
        calendars,
        [Calendar {
            href: format!("{HOUSE}%D0%92%D1%81%D1%82%D1%80%D0%B5%D1%87%D0%B8/"),
            name: "Встречи".into(),
            color: None,
            ctag: None,
        }]
    );
}

#[tokio::test]
async fn takes_a_scheme_written_in_capitals() {
    let (fake, base) = server(|_| {}).await;
    let origin = fake.lock().unwrap().origin.replacen("http://", "HTTP://", 1);
    fake.lock().unwrap().root = Some((301, format!("{origin}{PRINCIPAL}")));
    fake.lock().unwrap().principal = Some(format!("{origin}{PRINCIPAL}"));
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    assert_eq!(dav.calendars().await.unwrap(), yandex_calendars());
    assert_eq!(paths(&fake), ["/", PRINCIPAL, PRINCIPAL, HOME]);
}

#[test]
fn never_sends_a_login_over_plain_http_to_another_machine() {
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

// Google's principal is the address `google` writes, sent as it is. It answers
// `current-user-principal` in a 404 propstat (edouard-claude/penelope#409), so a session that
// asks for it fails.
#[tokio::test]
async fn asks_google_for_the_home_at_the_principal_of_the_address() {
    const AT_GOOGLE: &str = "/caldav/v2/a.b%2Bc%40gmail.com/user";
    const GOOGLE_HOME: &str = "/caldav/v2/a.b%2Bc%40gmail.com/";
    const PRIMARY: &str = "/caldav/v2/a.b%2Bc%40gmail.com/events/";
    let (fake, origin) = server(|f| {
        let principal = propstat("404 Not Found", "<D:current-user-principal/>");
        let home = found(&format!(
            "<C:calendar-home-set><D:href>{GOOGLE_HOME}</D:href></C:calendar-home-set>"
        ));
        let primary = found(
            r#"<D:resourcetype><D:collection/><C:calendar/></D:resourcetype><D:displayname>a.b+c@gmail.com</D:displayname><C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set>"#,
        );
        f.props.push((
            AT_GOOGLE,
            "current-user-principal",
            multistatus(&[response(AT_GOOGLE, &principal)]),
        ));
        f.props
            .push((AT_GOOGLE, "calendar-home-set", multistatus(&[response(AT_GOOGLE, &home)])));
        f.more.push((
            GOOGLE_HOME,
            multistatus(&[
                response(GOOGLE_HOME, &found("<D:resourcetype><D:collection/></D:resourcetype>")),
                response(PRIMARY, &primary),
            ]),
        ));
    })
    .await;
    let path = Url::parse(&google("a.b+c@gmail.com")).unwrap().path;
    assert_eq!(path, AT_GOOGLE);
    let base = format!("{}{path}", origin.trim_end_matches('/'));
    let bearer = Auth::Bearer("ya29.token".into());
    let mut dav = CalDav::at_principal(&base, &bearer, None).unwrap();
    let primary = Calendar {
        href: PRIMARY.into(),
        name: "a.b+c@gmail.com".into(),
        color: None,
        ctag: None,
    };
    assert_eq!(dav.calendars().await.unwrap(), [primary]);
    {
        let mut fake = fake.lock().unwrap();
        let asked: Vec<(&str, &str, Option<&str>)> = fake
            .requests
            .iter()
            .map(|r| (r.method.as_str(), r.path.as_str(), r.depth.as_deref()))
            .collect();
        assert_eq!(
            asked,
            [("PROPFIND", AT_GOOGLE, Some("0")), ("PROPFIND", GOOGLE_HOME, Some("1"))]
        );
        assert!(fake.requests[0].body.contains("calendar-home-set"));
        assert!(!fake.requests[0].body.contains("current-user-principal"));
        assert!(
            fake.requests
                .iter()
                .all(|r| r.authorization.as_deref() == Some("Bearer ya29.token"))
        );
        fake.requests.clear();
    }

    let e = CalDav::new(&base, &bearer, None)
        .unwrap()
        .calendars()
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Protocol(m) if m.contains("current-user-principal")),
        "{e}"
    );
    assert_eq!(paths(&fake), [AT_GOOGLE]);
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

/// A meeting of the window the server refused to give.
fn withheld(uid: &str) -> String {
    let ics = SINGLE
        .replace("single@", &format!("{uid}@"))
        .replace("Обед & кофе <у окна>", "Не показывать");
    format!("<C:calendar-data>{}</C:calendar-data>", escape(&ics))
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
                propstat("404 Not Found", &withheld("gone"))
            ),
        ),
        format!(
            "<D:response><D:href>{EVENTS}hidden.ics</D:href>{}<D:status>HTTP/1.1 403 Forbidden</D:status></D:response>",
            found(&withheld("hidden"))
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
    assert!(events.iter().all(|e| e.title != "Не показывать"));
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

/// The href as the caller gave it, so that it matches `Calendar::href`.
#[tokio::test]
async fn a_meeting_carries_its_calendar() {
    let (_, got) = events_of(|f| f.report = report()).await;
    let events = got.unwrap();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|e| e.calendar.as_deref() == Some(EVENTS)));

    let (fake, base) = server(|f| f.report = report()).await;
    let calendar = format!("{}{EVENTS}", fake.lock().unwrap().origin);
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    let (from, to) = fortnight();
    let events = dav.events(&calendar, from, to, "acc", &[]).await.unwrap();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|e| e.calendar.as_deref() == Some(calendar.as_str())));
}

#[tokio::test]
async fn a_meeting_carries_the_etag_of_its_object() {
    let (_, got) = events_of(|f| f.report = report()).await;
    let keys: Vec<(bool, Option<String>)> = got
        .unwrap()
        .into_iter()
        .map(|e| (e.id.contains("single.ics"), e.change_key))
        .collect();
    assert_eq!(keys.len(), 3);
    for (single, key) in keys {
        let want = if single { "\"1\"" } else { "\"2\"" };
        assert_eq!(key.as_deref(), Some(want));
    }
}

fn single_at() -> String {
    format!("{EVENTS}single.ics")
}

/// The object of `SINGLE` once its organizer called the meeting off.
fn cancelled_single() -> String {
    SINGLE.replace("SUMMARY:", "STATUS:CANCELLED\r\nSUMMARY:")
}

/// A fake that keeps `ics` at `path` under the ETag `"7"`.
async fn keeping(path: &str, ics: &str, setup: impl FnOnce(&mut Fake)) -> (Shared, CalDav) {
    let object = Object {
        path: path.to_owned(),
        etag: "\"7\"".into(),
        ics: ics.to_owned(),
    };
    let (fake, base) = server(|f| {
        f.objects.push(object);
        setup(f);
    })
    .await;
    (fake, CalDav::new(&base, &aladdin(), None).unwrap())
}

/// Each request as its method, its path and its `If-Match`.
fn writes(fake: &Shared) -> Vec<(String, String, Option<String>)> {
    let fake = fake.lock().unwrap();
    fake.requests
        .iter()
        .map(|r| (r.method.clone(), r.path.clone(), r.if_match.clone()))
        .collect()
}

fn request(method: &str, path: &str, if_match: Option<&str>) -> (String, String, Option<String>) {
    (method.to_owned(), path.to_owned(), if_match.map(str::to_owned))
}

/// Reads the meeting `id` and removes it, as the app does; `letter` is the `SEQUENCE` of a letter
/// of the mailbox that cancels it.
async fn remove(dav: &mut CalDav, id: &str, version: Option<&str>, letter: Option<u32>) -> depesha_core::Result<()> {
    let me = ["me@yandex.ru".to_owned()];
    match dav.find(&yandex_calendars(), id, version, "acc", &me).await? {
        Some(found) => dav.remove(found, letter).await,
        None => Ok(()),
    }
}

fn changed(e: &Error) -> bool {
    matches!(e, Error::Said(Say::CalendarChanged))
}

#[tokio::test]
async fn a_cancelled_meeting_is_read_then_deleted_at_the_version_read() {
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |_| {}).await;
    remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap();
    assert_eq!(
        writes(&fake),
        [
            request("GET", &single_at(), None),
            request("DELETE", &single_at(), Some("\"7\""))
        ]
    );
    let fake = fake.lock().unwrap();
    assert!(fake.objects.is_empty());
    assert_eq!(fake.requests[0].schedule_reply, None);
    assert_eq!(
        fake.requests[1].schedule_reply.as_deref(),
        Some("F"),
        "no decline to the organizer"
    );
}

#[tokio::test]
async fn a_meeting_read_without_a_version_is_deleted_at_the_version_of_its_read() {
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |_| {}).await;
    remove(&mut dav, &single_at(), None, None).await.unwrap();
    assert_eq!(writes(&fake)[1], request("DELETE", &single_at(), Some("\"7\"")));
}

/// A server may answer a `GET` without an ETag: the write then holds to the version the plugin
/// saw, and goes unconditioned only when there is none.
#[tokio::test]
async fn a_read_without_an_etag_writes_at_the_version_the_plugin_saw() {
    for version in [Some("\"7\""), None] {
        let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |f| f.etagless = true).await;
        remove(&mut dav, &single_at(), version, None).await.unwrap();
        assert_eq!(
            writes(&fake),
            [
                request("GET", &single_at(), None),
                request("DELETE", &single_at(), version)
            ],
            "{version:?}"
        );
    }
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |f| f.etagless = true).await;
    let e = remove(&mut dav, &single_at(), Some("\"6\""), None).await.unwrap_err();
    assert!(changed(&e), "{e}");
    assert_eq!(writes(&fake)[1], request("DELETE", &single_at(), Some("\"6\"")));
    assert_eq!(fake.lock().unwrap().objects.len(), 1);
}

/// RFC 7232 §2.3.2: a weak tag names the same version.
#[tokio::test]
async fn a_version_is_compared_as_a_weak_tag() {
    for version in ["W/\"7\"", "7", " \"7\" "] {
        let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |_| {}).await;
        remove(&mut dav, &single_at(), Some(version), None).await.unwrap();
        assert!(fake.lock().unwrap().objects.is_empty(), "{version}");
    }
}

#[tokio::test]
async fn a_meeting_changed_since_the_plugin_saw_it_is_left_and_said_so() {
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |_| {}).await;
    let e = remove(&mut dav, &single_at(), Some("\"6\""), None).await.unwrap_err();
    assert!(changed(&e), "{e}");
    assert_eq!(writes(&fake), [request("GET", &single_at(), None)]);
    assert_eq!(fake.lock().unwrap().objects.len(), 1);
}

#[tokio::test]
async fn a_meeting_changed_between_its_read_and_its_removal_is_left_and_said_so() {
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |f| f.changed_after_read = true).await;
    let e = remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap_err();
    assert!(changed(&e), "{e}");
    assert_eq!(writes(&fake).len(), 2, "not sent again");
    assert_eq!(fake.lock().unwrap().objects.len(), 1);
}

#[tokio::test]
async fn a_version_with_a_line_break_is_refused_before_any_request() {
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |_| {}).await;
    let e = remove(&mut dav, &single_at(), Some("\"7\"\r\nX-More: 1"), None)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Protocol(_)), "{e}");
    assert!(fake.lock().unwrap().requests.is_empty());
}

#[tokio::test]
async fn a_live_meeting_is_left_and_said_so() {
    let (fake, mut dav) = keeping(&single_at(), SINGLE, |_| {}).await;
    let e = remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap_err();
    assert!(changed(&e), "{e}");
    assert_eq!(writes(&fake), [request("GET", &single_at(), None)]);
}

/// The letter check of the listing: an older version than the meeting's cancels nothing.
#[tokio::test]
async fn a_meeting_cancelled_by_a_letter_is_deleted() {
    let (fake, mut dav) = keeping(&single_at(), SINGLE, |_| {}).await;
    remove(&mut dav, &single_at(), Some("\"7\""), Some(0)).await.unwrap();
    assert_eq!(writes(&fake)[1], request("DELETE", &single_at(), Some("\"7\"")));

    let newer = SINGLE.replace("SUMMARY:", "SEQUENCE:2\r\nSUMMARY:");
    let (fake, mut dav) = keeping(&single_at(), &newer, |_| {}).await;
    let e = remove(&mut dav, &single_at(), Some("\"7\""), Some(1))
        .await
        .unwrap_err();
    assert!(changed(&e), "{e}");
    assert_eq!(writes(&fake).len(), 1);
}

/// RFC 4791 §4.1 gives an object one UID, and a letter is about one UID: an object of two is
/// never written, cancelled or not.
#[tokio::test]
async fn an_object_of_meetings_of_two_uids_is_left() {
    let one = "BEGIN:VEVENT\r\nUID:one@yandex.ru\r\nDTSTART:20261208T090000Z\r\nDTEND:20261208T100000Z\r\n\
        STATUS:CANCELLED\r\nSUMMARY:Первая\r\nEND:VEVENT\r\n";
    let two = one.replace("one@", "two@").replace("Первая", "Вторая");
    let live = two.replace("STATUS:CANCELLED\r\n", "");
    for other in [two, live] {
        let (fake, mut dav) = keeping(&single_at(), &calendar_object(&[one, &other]), |_| {}).await;
        let e = remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{e}");
        assert_eq!(writes(&fake), [request("GET", &single_at(), None)]);
    }
}

#[tokio::test]
async fn a_meeting_gone_already_is_removed() {
    let (fake, base) = server(|_| {}).await;
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap();
    let occurrence = format!("{EVENTS}series.ics#20261214T100000");
    remove(&mut dav, &occurrence, Some("\"7\""), None).await.unwrap();
    let series = format!("{EVENTS}series.ics");
    assert_eq!(
        writes(&fake),
        [request("GET", &single_at(), None), request("GET", &series, None)]
    );

    let (_, mut dav) = keeping(&single_at(), SINGLE, |f| f.refuse = Some((410, None))).await;
    remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap();
}

#[tokio::test]
async fn a_refused_removal_is_the_calendar_s_refusal() {
    let (_, mut dav) = keeping(&single_at(), &cancelled_single(), |f| f.refuse = Some((403, None))).await;
    let e = remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap_err();
    assert!(bare_refusal(&e, 403), "{e}");
}

/// The id comes from the plugin: a collection, an object outside the mailbox's calendars or on
/// another server is never touched, nor dots or a backslash the server would decode, nor a query
/// or path parameters a server may answer for the collection.
#[tokio::test]
async fn only_an_object_of_a_calendar_of_the_mailbox_is_removed() {
    let (fake, base) = server(|_| {}).await;
    let mut dav = CalDav::new(&base, &aladdin(), None).unwrap();
    for id in [
        EVENTS.to_owned(),
        EVENTS.trim_end_matches('/').to_owned(),
        HOME.to_owned(),
        format!("{HOME}loose.ics"),
        format!("{EVENTS}inner/deep.ics"),
        format!("{TODOS}task.ics"),
        format!("http://elsewhere.example{EVENTS}single.ics"),
        format!("{EVENTS}../events-2/"),
        format!("{EVENTS}%2E"),
        format!("{EVENTS}%2e"),
        format!("{EVENTS}%2E%2E"),
        format!("{EVENTS}%2e%2E"),
        format!("{EVENTS}%2E%2E#20261214T100000"),
        format!("{EVENTS}..%5Cevents-2%5Cx.ics"),
        format!("{EVENTS}single.ics?export"),
        format!("{EVENTS}?export"),
        format!("{EVENTS}single.ics?x#20261214T100000"),
        format!("{EVENTS}single.ics;x=1"),
        format!("{EVENTS};x"),
    ] {
        let e = remove(&mut dav, &id, Some("\"7\""), Some(0)).await.unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{id}: {e}");
    }
    assert!(fake.lock().unwrap().requests.is_empty());
    let encoded_otherwise = format!("{}single.ics", EVENTS.replace("%40", "@"));
    remove(&mut dav, &encoded_otherwise, None, None).await.unwrap();
}

const MOSCOW: &str = "BEGIN:VTIMEZONE\r\nTZID:Europe/Moscow\r\nBEGIN:STANDARD\r\nDTSTART:19700101T000000\r\n\
    TZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\nTZNAME:MSK\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";

fn calendar_object(parts: &[&str]) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Yandex LLC//Yandex Calendar//EN\r\n{}END:VCALENDAR\r\n",
        parts.concat()
    )
}

/// A series with the occurrence `key` alone cancelled: the object, its `DTSTART` line, the
/// override of the cancelled occurrence and the `EXDATE` line that is to replace it.
struct Cancelled {
    ics: String,
    key: &'static str,
    start: &'static str,
    gone: String,
    exdate: String,
}

const MOSCOW_START: &str = "DTSTART;TZID=Europe/Mos\r\n cow:20261102T100000\r\n";

/// Mondays at 10:00 in Moscow, its `DTSTART` folded, with an alarm and a date left out. Another
/// organizes it.
fn moscow_master() -> String {
    format!(
        "BEGIN:VEVENT\r\nUID:series@yandex.ru\r\n{MOSCOW_START}DTEND;TZID=Europe/Moscow:20261102T110000\r\n\
         RRULE:FREQ=WEEKLY;BYDAY=MO\r\nEXDATE;TZID=Europe/Moscow:20261109T100000\r\n\
         ORGANIZER:mailto:boss@yandex.ru\r\n\
         SUMMARY:Планёрка отдела качества, которую ведёт руководитель по понедельникам с \r\n утра\r\n\
         BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Скоро\r\nEND:VALARM\r\nEND:VEVENT\r\n"
    )
}

/// The occurrence of December 21 of `moscow_master`, moved to Tuesday.
const MOSCOW_MOVED: &str = "BEGIN:VEVENT\r\nUID:series@yandex.ru\r\nRECURRENCE-ID;TZID=Europe/Moscow:20261221T100000\r\n\
    DTSTART;TZID=Europe/Moscow:20261222T100000\r\nDTEND;TZID=Europe/Moscow:20261222T110000\r\n\
    ORGANIZER:mailto:boss@yandex.ru\r\nSUMMARY:Планёрка, перенесена\r\nEND:VEVENT\r\n";

/// `moscow_master` with `MOSCOW_MOVED`; the occurrence of December 14 is cancelled.
fn moscow_series() -> Cancelled {
    let gone = "BEGIN:VEVENT\r\nUID:series@yandex.ru\r\nRECURRENCE-ID;TZID=Europe/Moscow:20261214T100000\r\n\
        DTSTART;TZID=Europe/Moscow:20261214T100000\r\nDTEND;TZID=Europe/Moscow:20261214T110000\r\n\
        STATUS:CANCELLED\r\nORGANIZER:mailto:boss@yandex.ru\r\nSUMMARY:Планёрка\r\nEND:VEVENT\r\n";
    Cancelled {
        ics: calendar_object(&[MOSCOW, &moscow_master(), gone, MOSCOW_MOVED]),
        key: "20261214T100000",
        start: MOSCOW_START,
        gone: gone.into(),
        exdate: "EXDATE;TZID=Europe/Moscow:20261214T100000\r\n".into(),
    }
}

/// Every day of a leave; that of December 9 is cancelled.
fn leave() -> Cancelled {
    let start = "DTSTART;VALUE=DATE:20261207\r\n";
    let master = format!(
        "BEGIN:VEVENT\r\nUID:leave@yandex.ru\r\n{start}DTEND;VALUE=DATE:20261208\r\n\
         RRULE:FREQ=DAILY;COUNT=10\r\nSUMMARY:Отпуск\r\nEND:VEVENT\r\n"
    );
    let gone = "BEGIN:VEVENT\r\nUID:leave@yandex.ru\r\nRECURRENCE-ID;VALUE=DATE:20261209\r\n\
        DTSTART;VALUE=DATE:20261209\r\nDTEND;VALUE=DATE:20261210\r\nSTATUS:CANCELLED\r\n\
        SUMMARY:Отпуск\r\nEND:VEVENT\r\n";
    Cancelled {
        ics: calendar_object(&[&master, gone]),
        key: "20261209",
        start,
        gone: gone.into(),
        exdate: "EXDATE;VALUE=DATE:20261209\r\n".into(),
    }
}

/// Mondays at 07:00 UTC; that of December 14 is cancelled.
fn utc_series() -> Cancelled {
    let start = "DTSTART:20261207T070000Z\r\n";
    let master = format!(
        "BEGIN:VEVENT\r\nUID:sync@example.org\r\n{start}DTEND:20261207T080000Z\r\nRRULE:FREQ=WEEKLY\r\n\
         SUMMARY:Sync\r\nEND:VEVENT\r\n"
    );
    let gone = "BEGIN:VEVENT\r\nUID:sync@example.org\r\nRECURRENCE-ID:20261214T070000Z\r\n\
        DTSTART:20261214T070000Z\r\nDTEND:20261214T080000Z\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n";
    Cancelled {
        ics: calendar_object(&[&master, gone]),
        key: "20261214T070000Z",
        start,
        gone: gone.into(),
        exdate: "EXDATE:20261214T070000Z\r\n".into(),
    }
}

/// An Outlook zone of a long quoted name: the `EXDATE` is folded at 75 octets.
fn outlook_series() -> Cancelled {
    let zone = "BEGIN:VTIMEZONE\r\nTZID:Russian Standard Time (Moscow, St. Petersburg, Volgograd)\r\n\
        BEGIN:STANDARD\r\nDTSTART:16010101T000000\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\n\
        END:STANDARD\r\nEND:VTIMEZONE\r\n";
    let tzid = "TZID=\"Russian Standard Time (Moscow, St. Petersburg, Volgograd)\"";
    let start = "DTSTART;TZID=\"Russian Standard Time (Moscow, St. Petersburg, Volgograd)\":20261102T100000\r\n";
    let master = format!(
        "BEGIN:VEVENT\r\nUID:outlook@corp.example\r\n{start}DTEND;{tzid}:20261102T110000\r\n\
         RRULE:FREQ=WEEKLY;BYDAY=MO\r\nSUMMARY:Обзор\r\nEND:VEVENT\r\n"
    );
    let gone = "BEGIN:VEVENT\r\nUID:outlook@corp.example\r\n\
        RECURRENCE-ID;TZID=\"Russian Standard Time (Moscow, St. Petersburg, Volgograd)\":20261214T100000\r\n\
        DTSTART;TZID=\"Russian Standard Time (Moscow, St. Petersburg, Volgograd)\":20261214T100000\r\n\
        STATUS:CANCELLED\r\nEND:VEVENT\r\n";
    let line = format!("EXDATE;{tzid}:20261214T100000");
    assert!(line.len() > 75 && line.is_ascii());
    Cancelled {
        ics: calendar_object(&[zone, &master, gone]),
        key: "20261214T100000",
        start,
        gone: gone.into(),
        exdate: format!("{}\r\n {}\r\n", &line[..75], &line[75..]),
    }
}

/// Mondays at 07:00:30 UTC: the name of an occurrence keeps the minute, its `EXDATE` the second.
fn seconds_series() -> Cancelled {
    let start = "DTSTART:20261207T070030Z\r\n";
    let master = format!(
        "BEGIN:VEVENT\r\nUID:seconds@example.org\r\n{start}DTEND:20261207T080000Z\r\nRRULE:FREQ=WEEKLY\r\n\
         SUMMARY:Sync\r\nEND:VEVENT\r\n"
    );
    let gone = "BEGIN:VEVENT\r\nUID:seconds@example.org\r\nRECURRENCE-ID:20261214T070030Z\r\n\
        DTSTART:20261214T070030Z\r\nDTEND:20261214T080000Z\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n";
    Cancelled {
        ics: calendar_object(&[&master, gone]),
        key: "20261214T070000Z",
        start,
        gone: gone.into(),
        exdate: "EXDATE:20261214T070030Z\r\n".into(),
    }
}

/// Zones without a `VTIMEZONE`, the override's another than the series': the `EXDATE` keeps the
/// override's.
fn foreign_zone_series() -> Cancelled {
    let start = "DTSTART;TZID=W. Europe Standard Time:20261207T100000\r\n";
    let master = format!(
        "BEGIN:VEVENT\r\nUID:zone@corp.example\r\n{start}DTEND;TZID=W. Europe Standard Time:20261207T110000\r\n\
         RRULE:FREQ=WEEKLY\r\nSUMMARY:Weekly\r\nEND:VEVENT\r\n"
    );
    let gone = "BEGIN:VEVENT\r\nUID:zone@corp.example\r\nRECURRENCE-ID;TZID=Europe/Berlin:20261214T100000\r\n\
        DTSTART;TZID=Europe/Berlin:20261214T100000\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n";
    Cancelled {
        ics: calendar_object(&[&master, gone]),
        key: "20261214T100000",
        start,
        gone: gone.into(),
        exdate: "EXDATE;TZID=Europe/Berlin:20261214T100000\r\n".into(),
    }
}

fn series_at() -> String {
    format!("{EVENTS}series.ics")
}

fn occurrence(key: &str) -> String {
    format!("{}#{key}", series_at())
}

#[tokio::test]
async fn an_occurrence_cancelled_alone_leaves_its_series_by_the_exdate_of_its_recurrence_id() {
    let cases = [
        moscow_series(),
        leave(),
        utc_series(),
        outlook_series(),
        seconds_series(),
        foreign_zone_series(),
    ];
    for case in cases {
        let (fake, mut dav) = keeping(&series_at(), &case.ics, |_| {}).await;
        let id = occurrence(case.key);
        remove(&mut dav, &id, Some("\"7\""), None).await.unwrap();
        assert_eq!(
            writes(&fake),
            [
                request("GET", &series_at(), None),
                request("PUT", &series_at(), Some("\"7\""))
            ],
            "{}",
            case.key
        );
        let fake = fake.lock().unwrap();
        let put = &fake.requests[1];
        assert_eq!(put.content_type.as_deref(), Some("text/calendar; charset=utf-8"));
        assert_eq!(put.schedule_reply.as_deref(), Some("F"));
        let want = case
            .ics
            .replace(&case.gone, "")
            .replacen(case.start, &format!("{}{}", case.start, case.exdate), 1);
        assert_eq!(put.body, want, "{}", case.key);
        let (from, to) = fortnight();
        let left = depesha_calendar::events_in(&put.body, "acc", &series_at(), &[], from, to);
        assert!(!left.is_empty(), "{}", case.key);
        assert!(
            left.iter().all(|e| e.id != id && !e.cancelled),
            "{}: {left:?}",
            case.key
        );
    }
}

#[tokio::test]
async fn the_moved_occurrence_and_the_rest_of_the_series_stay() {
    let case = moscow_series();
    let (fake, mut dav) = keeping(&series_at(), &case.ics, |_| {}).await;
    remove(&mut dav, &occurrence(case.key), None, None).await.unwrap();
    let fake = fake.lock().unwrap();
    assert_eq!(fake.requests[1].if_match.as_deref(), Some("\"7\""), "the version read");
    // December in Moscow.
    let from = Utc.with_ymd_and_hms(2026, 11, 30, 21, 0, 0).unwrap();
    let to = Utc.with_ymd_and_hms(2026, 12, 31, 21, 0, 0).unwrap();
    let left = depesha_calendar::events_in(&fake.objects[0].ics, "acc", &series_at(), &[], from, to);
    let starts: Vec<(u32, &str)> = left.iter().map(|e| (e.start.day, e.title.as_str())).collect();
    let title = "Планёрка отдела качества, которую ведёт руководитель по понедельникам с утра";
    assert_eq!(starts, [(7, title), (22, "Планёрка, перенесена"), (28, title)]);
}

/// The ids of the meetings of `ics` in December that the grid shows live; `letter` is as for
/// `cancelled_by`.
fn live(ics: &str, letter: Option<u32>) -> Vec<String> {
    let from = Utc.with_ymd_and_hms(2026, 11, 30, 21, 0, 0).unwrap();
    let to = Utc.with_ymd_and_hms(2026, 12, 31, 21, 0, 0).unwrap();
    let me = ["me@yandex.ru".to_owned()];
    depesha_calendar::events_in(ics, "acc", &series_at(), &me, from, to)
        .into_iter()
        .filter(|e| depesha_calendar::cancelled_by(e, letter).is_none())
        .map(|e| e.id)
        .collect()
}

/// The series cancelled, an occurrence with or without an override of its own goes with the
/// series and its cancelled overrides. CalDAV keeps no deleted object: the moved occurrence the
/// grid shows live stays as it was, in an object of overrides alone (RFC 4791 §4.1). Cancelled
/// too, it goes with the object.
#[tokio::test]
async fn a_cancelled_series_leaves_its_live_moved_occurrence() {
    let case = moscow_series();
    let off = case.ics.replacen(
        "RRULE:FREQ=WEEKLY;BYDAY=MO\r\n",
        "RRULE:FREQ=WEEKLY;BYDAY=MO\r\nSTATUS:CANCELLED\r\n",
        1,
    );
    assert_eq!(live(&off, None), [occurrence("20261221T100000")]);
    for key in [case.key, "20261207T100000"] {
        let (fake, mut dav) = keeping(&series_at(), &off, |_| {}).await;
        remove(&mut dav, &occurrence(key), Some("\"7\""), None).await.unwrap();
        assert_eq!(
            writes(&fake),
            [
                request("GET", &series_at(), None),
                request("PUT", &series_at(), Some("\"7\""))
            ],
            "{key}"
        );
        let fake = fake.lock().unwrap();
        assert_eq!(fake.requests[1].body, calendar_object(&[MOSCOW, MOSCOW_MOVED]), "{key}");
        assert_eq!(live(&fake.objects[0].ics, None), live(&off, None), "{key}");
    }

    let moved_off = MOSCOW_MOVED.replace("SUMMARY:", "STATUS:CANCELLED\r\nSUMMARY:");
    let all_off = off.replace(MOSCOW_MOVED, &moved_off);
    let (fake, mut dav) = keeping(&series_at(), &all_off, |_| {}).await;
    remove(&mut dav, &occurrence(case.key), Some("\"7\""), None)
        .await
        .unwrap();
    assert_eq!(
        writes(&fake),
        [
            request("GET", &series_at(), None),
            request("DELETE", &series_at(), Some("\"7\""))
        ]
    );
}

/// CalDAV keeps no deleted object: a live series is never deleted for one of its occurrences.
#[tokio::test]
async fn an_occurrence_of_a_live_series_is_left_and_said_so() {
    let case = moscow_series();
    let unflagged = case.ics.replace(&case.gone, "");
    for (ics, key) in [(case.ics.as_str(), "20261207T100000"), (unflagged.as_str(), case.key)] {
        let (fake, mut dav) = keeping(&series_at(), ics, |_| {}).await;
        let e = remove(&mut dav, &occurrence(key), Some("\"7\""), None)
            .await
            .unwrap_err();
        assert!(changed(&e), "{key}: {e}");
        assert_eq!(writes(&fake), [request("GET", &series_at(), None)], "{key}");
    }
}

/// A letter about one occurrence is not indexed, so a cancelling letter cancels the series.
#[tokio::test]
async fn an_occurrence_cancelled_by_a_letter_takes_its_series_with_it() {
    let case = moscow_series();
    let unflagged = case.ics.replace(&case.gone, "");
    for (ics, key) in [(case.ics.as_str(), "20261207T100000"), (unflagged.as_str(), case.key)] {
        let (fake, mut dav) = keeping(&series_at(), ics, |_| {}).await;
        remove(&mut dav, &occurrence(key), Some("\"7\""), Some(0))
            .await
            .unwrap();
        assert_eq!(
            writes(&fake)[1],
            request("DELETE", &series_at(), Some("\"7\"")),
            "{key}"
        );
    }
}

/// A letter cancels each `VEVENT` whose version it covers, at the version the grid holds it at.
/// An override without its series in the object is held at its own, and one newer than the
/// letter stays. With its series there, it is held at the series' version (Google numbers a
/// moved occurrence on its own), and the grid shows it cancelled with the series.
#[tokio::test]
async fn a_letter_cancels_the_versions_it_covers() {
    let older = "BEGIN:VEVENT\r\nUID:series@yandex.ru\r\nRECURRENCE-ID;TZID=Europe/Moscow:20261214T100000\r\n\
        DTSTART;TZID=Europe/Moscow:20261214T100000\r\nDTEND;TZID=Europe/Moscow:20261214T110000\r\n\
        SEQUENCE:1\r\nORGANIZER:mailto:boss@yandex.ru\r\nSUMMARY:Планёрка\r\nEND:VEVENT\r\n";
    let newer = MOSCOW_MOVED.replace("SUMMARY:", "SEQUENCE:3\r\nSUMMARY:");
    let overrides = calendar_object(&[MOSCOW, older, &newer]);
    assert_eq!(live(&overrides, Some(2)), [occurrence("20261221T100000")]);
    let (fake, mut dav) = keeping(&series_at(), &overrides, |_| {}).await;
    remove(&mut dav, &occurrence("20261214T100000"), Some("\"7\""), Some(2))
        .await
        .unwrap();
    assert_eq!(
        writes(&fake),
        [
            request("GET", &series_at(), None),
            request("PUT", &series_at(), Some("\"7\""))
        ]
    );
    assert_eq!(
        fake.lock().unwrap().requests[1].body,
        calendar_object(&[MOSCOW, &newer])
    );

    let master = moscow_master().replacen("SUMMARY:", "SEQUENCE:1\r\nSUMMARY:", 1);
    let series = calendar_object(&[MOSCOW, &master, &newer]);
    assert!(live(&series, Some(2)).is_empty());
    let (fake, mut dav) = keeping(&series_at(), &series, |_| {}).await;
    remove(&mut dav, &occurrence("20261207T100000"), Some("\"7\""), Some(2))
        .await
        .unwrap();
    assert_eq!(writes(&fake)[1], request("DELETE", &series_at(), Some("\"7\"")));
}

/// The series cancelled by its server and its moved occurrence, numbered on its own, by the
/// letter of the series' version: the grid shows them all cancelled, and the object goes whatever
/// occurrence the removal names. Put back without its series, the moved one would be held at its
/// own version, above the letter's, and come back live.
#[tokio::test]
async fn a_cancelled_series_goes_whole_with_the_moved_occurrence_its_letter_cancels() {
    let master = "BEGIN:VEVENT\r\nUID:sync@example.org\r\nDTSTART:20261207T070000Z\r\nDTEND:20261207T080000Z\r\n\
        RRULE:FREQ=WEEKLY\r\nSEQUENCE:2\r\nSTATUS:CANCELLED\r\nORGANIZER:mailto:boss@example.org\r\n\
        SUMMARY:Sync\r\nEND:VEVENT\r\n";
    let moved = "BEGIN:VEVENT\r\nUID:sync@example.org\r\nRECURRENCE-ID:20261221T070000Z\r\n\
        DTSTART:20261222T070000Z\r\nDTEND:20261222T080000Z\r\nSEQUENCE:3\r\n\
        ORGANIZER:mailto:boss@example.org\r\nSUMMARY:Sync, moved\r\nEND:VEVENT\r\n";
    let ics = calendar_object(&[master, moved]);
    assert!(live(&ics, Some(2)).is_empty());
    assert_eq!(
        live(&calendar_object(&[moved]), Some(2)),
        [occurrence("20261221T070000Z")]
    );
    for key in ["20261214T070000Z", "20261221T070000Z"] {
        let (fake, mut dav) = keeping(&series_at(), &ics, |_| {}).await;
        remove(&mut dav, &occurrence(key), Some("\"7\""), Some(2))
            .await
            .unwrap();
        assert_eq!(
            writes(&fake),
            [
                request("GET", &series_at(), None),
                request("DELETE", &series_at(), Some("\"7\""))
            ],
            "{key}"
        );
    }
}

/// A task is no meeting, and the object's delete would take it along. RFC 4791 §4.1 keeps it out
/// of an object of meetings, but a server may not.
#[tokio::test]
async fn an_object_with_a_task_beside_the_cancelled_meeting_is_left() {
    let task = "BEGIN:VTODO\r\nUID:task@yandex.ru\r\nSUMMARY:Купить хлеб\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let ics = cancelled_single().replace("END:VCALENDAR\r\n", task);
    let (fake, mut dav) = keeping(&single_at(), &ics, |_| {}).await;
    let e = remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap_err();
    assert!(matches!(e, Error::Protocol(_)), "{e}");
    assert_eq!(writes(&fake), [request("GET", &single_at(), None)]);
    assert_eq!(fake.lock().unwrap().objects.len(), 1);
}

/// An `EXDATE` would leave the occurrences after or before it in the series.
#[tokio::test]
async fn an_override_of_a_range_of_occurrences_is_left() {
    let case = moscow_series();
    for range in ["RANGE=THISANDFUTURE", "RANGE=THISANDPRIOR", "range=thisandprior"] {
        let ics = case.ics.replace(
            "RECURRENCE-ID;TZID=Europe/Moscow:20261214T100000",
            &format!("RECURRENCE-ID;TZID=Europe/Moscow;{range}:20261214T100000"),
        );
        let (fake, mut dav) = keeping(&series_at(), &ics, |_| {}).await;
        let e = remove(&mut dav, &occurrence(case.key), Some("\"7\""), None)
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{range}: {e}");
        assert_eq!(writes(&fake), [request("GET", &series_at(), None)], "{range}");
    }
}

/// RFC 5545 §3.8.4.4: a `RECURRENCE-ID` takes the value type of its series' `DTSTART`, and an
/// `EXDATE` of a date leaves out no occurrence of a series of times, nor one of a time of a series
/// of dates.
#[tokio::test]
async fn an_override_named_by_another_value_type_than_its_series_is_left() {
    let moscow = moscow_series();
    let by_date = moscow.ics.replace(
        "RECURRENCE-ID;TZID=Europe/Moscow:20261214T100000",
        "RECURRENCE-ID;VALUE=DATE:20261214",
    );
    let leave = leave();
    let by_time = leave
        .ics
        .replace("RECURRENCE-ID;VALUE=DATE:20261209", "RECURRENCE-ID:20261209T000000");
    for (ics, key) in [(by_date, moscow.key), (by_time, leave.key)] {
        let (fake, mut dav) = keeping(&series_at(), &ics, |_| {}).await;
        let e = remove(&mut dav, &occurrence(key), Some("\"7\""), None)
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Protocol(_)), "{key}: {e}");
        assert_eq!(writes(&fake), [request("GET", &series_at(), None)], "{key}");
    }
}

/// A write that went out may have been done: sent again, it would meet its own change.
#[tokio::test]
async fn a_write_is_not_sent_again_once_it_went_out() {
    let case = leave();
    let (fake, mut dav) = keeping(&series_at(), &case.ics, |f| f.answers = Some(1)).await;
    let e = remove(&mut dav, &occurrence(case.key), Some("\"7\""), None)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Said(Say::CalendarUnconfirmed)), "{e}");
    assert_eq!(e.kind(), ErrorKind::Network);
    assert_eq!(paths(&fake), [series_at()]);
    assert_eq!(fake.lock().unwrap().connections, 1);
}

/// A request without a body never counts as gone out: a DELETE that fails is an ordinary failure,
/// and the read of a removal run again finds the object gone or as it is. The read goes again on
/// a dropped kept connection; the DELETE does not.
#[tokio::test]
async fn a_delete_that_fails_is_not_taken_for_one_the_server_may_have_made() {
    let (fake, mut dav) = keeping(&single_at(), &cancelled_single(), |f| {
        f.report = report();
        f.answers = Some(1);
    })
    .await;
    let (from, to) = fortnight();
    dav.events(EVENTS, from, to, "acc", &[]).await.unwrap();
    let e = remove(&mut dav, &single_at(), Some("\"7\""), None).await.unwrap_err();
    assert!(!matches!(e, Error::Said(_)), "{e}");
    assert_eq!(e.kind(), ErrorKind::Network);
    assert_eq!(paths(&fake), [EVENTS.to_owned(), single_at()]);
    let fake = fake.lock().unwrap();
    assert_eq!(fake.connections, 2);
    assert_eq!(fake.objects.len(), 1);
}
