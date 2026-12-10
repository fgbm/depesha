//! The calendars of a CalDAV mailbox (RFC 4791) and their meetings for a window, over the core's
//! HTTP client.

use chrono::{DateTime, Utc};
use depesha_core::http::{self, Connection, Response, Url};
use depesha_core::{Error, Result, mailbox_tag};
use roxmltree::{Document, Node};
use serde::Serialize;

use crate::{Event, events_in};

/// Yandex Calendar: the user is the full address, the password an app password of the «Calendar» kind.
pub const YANDEX: &str = "https://caldav.yandex.ru/";

const DAV: &str = "DAV:";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE: &str = "http://apple.com/ns/ical/";
const CALENDARSERVER: &str = "http://calendarserver.org/ns/";

// Yandex may send `/` on to the principal's own path.
const REDIRECTS: usize = 3;

const PRINCIPAL: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;

const HOME_SET: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>"#;

const LIST: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/" xmlns:cs="http://calendarserver.org/ns/"><d:prop><d:resourcetype/><d:displayname/><a:calendar-color/><c:supported-calendar-component-set/><cs:getctag/></d:prop></d:propfind>"#;

/// How every request of a session logs in.
pub enum Auth {
    Basic { user: String, password: String },
    Bearer(String),
}

/// A collection of the mailbox that may hold meetings (`VEVENT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct Calendar {
    /// The path on the session's server, percent-encoded as the server wrote it.
    pub href: String,
    pub name: String,
    /// As the server wrote it, e.g. `#0071BBFF`.
    pub color: Option<String>,
    /// Changes whenever anything in the calendar does.
    pub ctag: Option<String>,
}

/// A session with the server under one base URL, over one connection that is opened again once it breaks.
pub struct CalDav {
    base: Url,
    pinned: Option<String>,
    authorization: String,
    conn: Option<Connection>,
}

// An answer and the path that gave it after redirects: the hrefs in it are relative to that path.
struct Reply {
    path: String,
    status: u16,
    body: String,
}

impl CalDav {
    /// `trusted_cert` pins the server's certificate as for IMAP. A login never goes over plain
    /// HTTP to another machine: that is [`Error::NoTls`].
    pub fn new(base: &str, auth: &Auth, trusted_cert: Option<String>) -> Result<Self> {
        let base = Url::parse(base)?;
        if !base.https && !is_local(&base.host) {
            return Err(Error::NoTls);
        }
        let authorization = match auth {
            Auth::Basic { user, password } => http::basic(user, password),
            Auth::Bearer(token) => format!("Bearer {token}"),
        };
        Ok(Self {
            base,
            pinned: trusted_cert,
            authorization,
            conn: None,
        })
    }

    /// Every collection of the mailbox that may hold meetings; those of tasks alone are left out.
    pub async fn calendars(&mut self) -> Result<Vec<Calendar>> {
        let principal = self.principal().await?;
        let reply = checked(self.call("PROPFIND", &principal, "0", HOME_SET).await?)?;
        let doc = multistatus(&reply.body)?;
        let home = responses(&doc)
            .find_map(|r| prop(r, CALDAV, "calendar-home-set"))
            .and_then(|set| child(set, DAV, "href"))
            .map(text);
        let home = self.here(&reply.path, &home.ok_or_else(|| missing("calendar-home-set"))?)?;
        let reply = checked(self.call("PROPFIND", &home, "1", LIST).await?)?;
        let doc = multistatus(&reply.body)?;
        let mut calendars = Vec::new();
        let mut left_out = 0_usize;
        for r in responses(&doc) {
            match self.calendar(r, &reply.path) {
                Some(c) => calendars.push(c),
                None => left_out += 1,
            }
        }
        tracing::debug!(
            "CalDAV: {} calendars of meetings, {left_out} other collections left out",
            calendars.len()
        );
        Ok(calendars)
    }

    /// The meetings of the calendar at `calendar` that overlap the window from `from` to `to`; `me`
    /// are the addresses of the mailbox's owner.
    pub async fn events(
        &mut self,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        account_id: &str,
        me: &[String],
    ) -> Result<Vec<Event>> {
        let path = self.here(&self.base.path, calendar)?;
        let reply = checked(self.call("REPORT", &path, "1", &query(from, to)).await?)?;
        let doc = multistatus(&reply.body)?;
        let mut events = Vec::new();
        for r in responses(&doc) {
            let href = child(r, DAV, "href").and_then(|h| resolve(&self.base, &reply.path, &text(h)));
            let data = prop(r, CALDAV, "calendar-data").map(text);
            match (href, data) {
                (Some(href), Some(ics)) => events.extend(events_in(&ics, account_id, &href, me, from, to)),
                _ => tracing::debug!(
                    account = %mailbox_tag(account_id),
                    status = failure(r),
                    "CalDAV: a calendar object left out"
                ),
            }
        }
        Ok(events)
    }

    // The principal from the base URL, or from the well-known address (RFC 6764) when the base
    // knows no WebDAV.
    async fn principal(&mut self) -> Result<String> {
        let base = self.base.path.clone();
        let mut reply = self.call("PROPFIND", &base, "0", PRINCIPAL).await?;
        if matches!(reply.status, 404 | 405) {
            reply = self.call("PROPFIND", "/.well-known/caldav", "0", PRINCIPAL).await?;
        }
        let reply = checked(reply)?;
        let doc = multistatus(&reply.body)?;
        let principal = responses(&doc)
            .find_map(|r| prop(r, DAV, "current-user-principal"))
            .and_then(|p| child(p, DAV, "href"))
            .map(text);
        self.here(
            &reply.path,
            &principal.ok_or_else(|| missing("current-user-principal"))?,
        )
    }

    fn calendar(&self, r: Node<'_, '_>, path: &str) -> Option<Calendar> {
        child(prop(r, DAV, "resourcetype")?, CALDAV, "calendar")?;
        // No set given means every kind of component.
        if let Some(set) = prop(r, CALDAV, "supported-calendar-component-set")
            && !children(set, CALDAV, "comp")
                .any(|c| c.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case("VEVENT")))
        {
            return None;
        }
        let href = resolve(&self.base, path, &text(child(r, DAV, "href")?))?;
        let filled = |ns, name| {
            prop(r, ns, name)
                .map(text)
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
        };
        let name = filled(DAV, "displayname").unwrap_or_else(|| {
            href.trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned()
        });
        Some(Calendar {
            href,
            name,
            color: filled(APPLE, "calendar-color"),
            ctag: filled(CALENDARSERVER, "getctag"),
        })
    }

    // An href the server gave, as a path on this server.
    fn here(&self, path: &str, href: &str) -> Result<String> {
        resolve(&self.base, path, href).ok_or_else(|| Error::Protocol("CalDAV: an href on another server".into()))
    }

    // Follows redirects within the server only: the login must not go elsewhere.
    async fn call(&mut self, method: &str, path: &str, depth: &str, body: &str) -> Result<Reply> {
        let mut path = path.to_owned();
        for _ in 0..=REDIRECTS {
            let resp = self.send(method, &path, depth, body).await?;
            if !matches!(resp.status, 301 | 302 | 307 | 308) {
                return Ok(Reply {
                    path,
                    status: resp.status,
                    body: resp.text(),
                });
            }
            let location = resp
                .header_all("Location")
                .into_iter()
                .next()
                .ok_or_else(|| Error::Protocol("CalDAV: a redirect without Location".into()))?;
            path = resolve(&self.base, &path, &location)
                .ok_or_else(|| Error::Protocol("CalDAV: a redirect to another server".into()))?;
        }
        Err(Error::Protocol("CalDAV: too many redirects".into()))
    }

    async fn send(&mut self, method: &str, path: &str, depth: &str, body: &str) -> Result<Response> {
        let headers = [
            ("Authorization", self.authorization.clone()),
            ("Content-Type", "application/xml; charset=utf-8".to_owned()),
            ("Depth", depth.to_owned()),
        ];
        let conn = match self.conn.take() {
            Some(c) if !c.is_closed() => c,
            _ => Connection::open(&self.base, self.pinned.as_deref()).await?,
        };
        let conn = self.conn.insert(conn);
        let resp = conn.send(method, path, &headers, body.as_bytes().to_vec()).await;
        if resp.is_err() {
            self.conn = None;
        }
        resp
    }
}

fn is_local(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

fn query(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let at = "%Y%m%dT%H%M%SZ";
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{}" end="{}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#,
        from.format(at),
        to.format(at),
    )
}

fn checked(reply: Reply) -> Result<Reply> {
    match reply.status {
        200 | 207 => Ok(reply),
        s @ (401 | 403) => Err(Error::Auth(format!("CalDAV: HTTP {s}"))),
        404 => Err(Error::NotFound),
        s => Err(Error::Protocol(format!("CalDAV: HTTP {s}"))),
    }
}

fn missing(prop: &str) -> Error {
    Error::Protocol(format!("CalDAV: the answer has no {prop}"))
}

fn multistatus(body: &str) -> Result<Document<'_>> {
    // Only where it broke: the parser's words may quote the answer.
    let doc =
        Document::parse(body).map_err(|e| Error::Protocol(format!("CalDAV: the answer is not XML at {}", e.pos())))?;
    if !doc.root_element().has_tag_name((DAV, "multistatus")) {
        return Err(Error::Protocol("CalDAV: the answer is not a multistatus".into()));
    }
    Ok(doc)
}

fn responses<'a, 'i>(doc: &'a Document<'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    children(doc.root_element(), DAV, "response")
}

fn children<'a, 'i>(node: Node<'a, 'i>, ns: &'static str, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(move |n| n.has_tag_name((ns, name)))
}

fn child<'a, 'i>(node: Node<'a, 'i>, ns: &'static str, name: &'static str) -> Option<Node<'a, 'i>> {
    children(node, ns, name).next()
}

// CDATA and escaped text alike, in all their pieces.
fn text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}

// `HTTP/1.1 404 Not Found`.
fn status(node: Node<'_, '_>) -> Option<u16> {
    child(node, DAV, "status")?
        .text()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

fn success(status: Option<u16>) -> bool {
    status.is_none_or(|s| (200..300).contains(&s))
}

// A property of a response in a `propstat` that succeeded; none when the response failed as a whole.
fn prop<'a, 'i>(response: Node<'a, 'i>, ns: &'static str, name: &'static str) -> Option<Node<'a, 'i>> {
    if !success(status(response)) {
        return None;
    }
    children(response, DAV, "propstat")
        .filter(|p| success(status(*p)))
        .filter_map(|p| child(p, DAV, "prop"))
        .find_map(|p| child(p, ns, name))
}

// The status a response failed with, as a whole or in one of its `propstat`s.
fn failure(response: Node<'_, '_>) -> u16 {
    status(response)
        .into_iter()
        .chain(children(response, DAV, "propstat").filter_map(status))
        .find(|s| !(200..300).contains(s))
        .unwrap_or_default()
}

// RFC 3986 §5.2 for the forms servers write: a URL, an absolute path or a relative one, against
// the path of the request. None for another scheme, host or port. Percent-encoding stays as it was.
fn resolve(base: &Url, path: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let scheme = if base.https { "https:" } else { "http:" };
    let full = if href.starts_with("//") {
        Some(format!("{scheme}{href}"))
    } else if href.starts_with("http://") || href.starts_with("https://") {
        Some(href.to_owned())
    } else {
        None
    };
    if let Some(full) = full {
        let url = Url::parse(&full).ok()?;
        let same = url.https == base.https && url.host == base.host && url.port == base.port;
        return same.then(|| without_dots(&url.path));
    }
    if href.starts_with('/') {
        return Some(without_dots(href));
    }
    let dir = &path[..=path.rfind('/')?];
    Some(without_dots(&format!("{dir}{href}")))
}

// RFC 3986 §5.2.4 on a path that starts with `/`.
fn without_dots(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').collect();
    let last = segments.len() - 1;
    let mut out: Vec<&str> = Vec::with_capacity(segments.len());
    for (i, segment) in segments.into_iter().enumerate() {
        match segment {
            "." | ".." => {
                if segment == ".." && out.len() > 1 {
                    out.pop();
                }
                if i == last {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    out.join("/")
}
