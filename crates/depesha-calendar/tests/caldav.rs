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
    /// The first answer is broken XML: an unknown entity, then the end cut off.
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
        refusal: "",
        answers: None,
        served: None,
        principal: None,
        homes: None,
        more: Vec::new(),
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

// Google's principal is a path with the address in it, sent as `google` wrote it.
#[tokio::test]
async fn asks_google_at_the_principal_of_the_address() {
    const AT_GOOGLE: &str = "/caldav/v2/a.b%2Bc%40gmail.com/user";
    let (fake, origin) = server(|f| {
        let principal = format!("<D:current-user-principal><D:href>{PRINCIPAL}</D:href></D:current-user-principal>");
        f.more
            .push((AT_GOOGLE, multistatus(&[response(AT_GOOGLE, &found(&principal))])));
    })
    .await;
    let path = Url::parse(&google("a.b+c@gmail.com")).unwrap().path;
    assert_eq!(path, AT_GOOGLE);
    let base = format!("{}{path}", origin.trim_end_matches('/'));
    let mut dav = CalDav::new(&base, &Auth::Bearer("ya29.token".into()), None).unwrap();
    assert_eq!(dav.calendars().await.unwrap(), yandex_calendars());
    assert_eq!(paths(&fake), [AT_GOOGLE, PRINCIPAL, HOME]);
    let fake = fake.lock().unwrap();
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
