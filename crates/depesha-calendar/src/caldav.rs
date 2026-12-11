//! The calendars of a CalDAV mailbox (RFC 4791) and their meetings for a window, over the core's
//! HTTP client.

use chrono::{DateTime, Utc};
use depesha_core::http::{self, Connection, Response, Url};
use depesha_core::{Error, Result, Say, mailbox_tag};
use roxmltree::{Document, Node};
use serde::Serialize;

use crate::ical::{Cut, cut, event_of};
use crate::{Event, cancelled_by, events_in};

/// Yandex Calendar: the user is the full address, the password an app password of the «Calendar» kind.
pub const YANDEX: &str = "https://caldav.yandex.ru/";

/// What the calendar's own sign-in at Google asks for: Google's CalDAV guide names no scope, and reading needs this one.
pub const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly openid email";

/// The scope of [`GOOGLE_SCOPE`] a grant must hold, since Google lets the user untick it.
pub const GOOGLE_NEEDED: &str = "https://www.googleapis.com/auth/calendar.readonly";

/// The CalDAV principal of a Google mailbox, whose primary calendar is named by its address.
pub fn google(email: &str) -> String {
    format!(
        "https://apidata.googleusercontent.com/caldav/v2/{}/user",
        http::percent(email.trim())
    )
}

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
pub struct Calendar {
    /// The percent-encoded CalDAV path on the session's server, or the EWS folder id.
    pub href: String,
    pub name: String,
    /// As the server wrote it, e.g. `#0071BBFF`.
    pub color: Option<String>,
    /// Changes whenever anything in the calendar does.
    pub ctag: Option<String>,
}

/// A meeting read from its calendar object for a removal by [`CalDav::remove`].
#[derive(Debug)]
pub struct Found {
    /// As [`CalDav::events`] gives it, at the version just read.
    pub event: Event,
    path: String,
    key: Option<String>,
    etag: Option<String>,
    ics: Vec<u8>,
    me: Vec<String>,
}

/// A session with the server under one base URL, over one connection that is opened again once it breaks.
pub struct CalDav {
    base: Url,
    at_principal: bool,
    pinned: Option<String>,
    authorization: String,
    bearer: bool,
    conn: Option<Connection>,
}

// An answer and the path that gave it after redirects: the hrefs in it are relative to that path.
struct Reply {
    path: String,
    status: u16,
    body: String,
}

// What a 403 refuses under a password. Finding the calendars needs the login itself; a single
// calendar may be closed to the user while the rest of the mailbox stays open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Forbidden {
    Login,
    Calendar,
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
            at_principal: false,
            pinned: trusted_cert,
            authorization,
            bearer: matches!(auth, Auth::Bearer(_)),
            conn: None,
        })
    }

    /// A session whose base URL is the user's principal, as [`google`] gives it: Google answers
    /// `current-user-principal` there with 404 (edouard-claude/penelope#409), so only
    /// `calendar-home-set` is asked.
    pub fn at_principal(principal: &str, auth: &Auth, trusted_cert: Option<String>) -> Result<Self> {
        Ok(Self {
            at_principal: true,
            ..Self::new(principal, auth, trusted_cert)?
        })
    }

    /// Every collection of the mailbox that may hold meetings; those of tasks alone are left out.
    pub async fn calendars(&mut self) -> Result<Vec<Calendar>> {
        let principal = self.principal().await?;
        let reply = self.call("PROPFIND", &principal, "0", HOME_SET).await?;
        let reply = self.checked(reply, Forbidden::Login)?;
        let doc = multistatus(&reply.body)?;
        let hrefs: Vec<String> = responses(&doc)
            .filter_map(|r| prop(r, CALDAV, "calendar-home-set"))
            .flat_map(|set| children(set, DAV, "href"))
            .map(text)
            .collect();
        if hrefs.is_empty() {
            return Err(missing("calendar-home-set"));
        }
        let mut homes: Vec<String> = Vec::new();
        for home in hrefs.iter().filter_map(|h| resolve(&self.base, &reply.path, h)) {
            if !homes.contains(&home) {
                homes.push(home);
            }
        }
        if homes.is_empty() {
            return Err(elsewhere());
        }
        let mut calendars = Vec::new();
        let mut left_out = 0_usize;
        let mut first_failure = None;
        let mut skipped: Vec<&str> = Vec::new();
        for home in &homes {
            // A home that gives no answer fails the whole list: a list cut short by a passing fault
            // would stand until the session reads it again.
            let reply = self.call("PROPFIND", home, "1", LIST).await?;
            match self.home(reply) {
                Ok((found, others)) => {
                    calendars.extend(found);
                    left_out += others;
                }
                Err(e) => {
                    skipped.push(e.tag());
                    if first_failure.is_none() {
                        first_failure = Some(e);
                    }
                }
            }
        }
        // A home that answers with a failure does not hide the calendars of the homes that answered.
        if skipped.len() == homes.len()
            && let Some(e) = first_failure
        {
            return Err(e);
        }
        if !skipped.is_empty() {
            tracing::debug!(
                "CalDAV: {} of {} homes skipped: {}",
                skipped.len(),
                homes.len(),
                skipped.join(", ")
            );
        }
        tracing::debug!(
            "CalDAV: {} calendars of meetings in {} homes, {left_out} other collections left out",
            calendars.len(),
            homes.len()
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
        let reply = self.call("REPORT", &path, "1", &query(from, to)).await?;
        let reply = self.checked(reply, Forbidden::Calendar)?;
        let doc = multistatus(&reply.body)?;
        let mut events = Vec::new();
        for r in responses(&doc) {
            let href = child(r, DAV, "href").and_then(|h| resolve(&self.base, &reply.path, &text(h)));
            let data = prop(r, CALDAV, "calendar-data").map(text);
            let etag = prop(r, DAV, "getetag")
                .map(|e| text(e).trim().to_owned())
                .filter(|e| !e.is_empty());
            match (href, data) {
                (Some(href), Some(ics)) => events.extend(
                    events_in(&ics, account_id, &href, me, from, to)
                        .into_iter()
                        .map(|e| Event {
                            change_key: etag.clone(),
                            ..e
                        }),
                ),
                _ => tracing::debug!(
                    account = %mailbox_tag(account_id),
                    status = failure(r),
                    "CalDAV: a calendar object left out"
                ),
            }
        }
        for event in &mut events {
            event.calendar = Some(calendar.to_owned());
        }
        Ok(events)
    }

    /// Reads the meeting `id`, an [`Event::id`] of one of `calendars`, for its removal; none when
    /// its object is gone. `version` is its [`Event::change_key`]: an object read at another
    /// version is [`Say::CalendarChanged`], as is an object that no longer holds the meeting.
    pub async fn find(
        &mut self,
        calendars: &[Calendar],
        id: &str,
        version: Option<&str>,
        account_id: &str,
        me: &[String],
    ) -> Result<Option<Found>> {
        let (href, key) = match id.split_once('#') {
            Some((href, key)) => (href, Some(key)),
            None => (id, None),
        };
        let path = self.here(&self.base.path, href)?;
        // The id comes from the plugin: a collection or anything outside the mailbox's calendars
        // stays.
        let calendar = calendars
            .iter()
            .find(|c| resolve(&self.base, &self.base.path, &c.href).is_some_and(|calendar| holds(&calendar, &path)))
            .ok_or_else(|| Error::Protocol("CalDAV: the meeting is in no calendar of the mailbox".into()))?;
        let version = version.map(header_safe).transpose()?;
        let resp = self.send("GET", &path, &[], &[]).await?;
        let Some(resp) = self.settled(resp)? else {
            return Ok(None);
        };
        let etag = resp.header_all("ETag").into_iter().next();
        let etag = etag.as_deref().map(header_safe).transpose()?.map(str::to_owned);
        if let (Some(version), Some(etag)) = (version, &etag)
            && !same_version(version, etag)
        {
            return Err(Error::Said(Say::CalendarChanged));
        }
        // A server may answer a GET without an ETag: the write then holds to the version the
        // plugin saw.
        let etag = etag.or_else(|| version.map(str::to_owned));
        let ics = resp.body.to_vec();
        let event = event_of(&String::from_utf8_lossy(&ics), account_id, href, me, key)
            .ok_or(Error::Said(Say::CalendarChanged))?;
        Ok(Some(Found {
            event: Event {
                change_key: etag.clone(),
                calendar: Some(calendar.href.clone()),
                ..event
            },
            path,
            key: key.map(str::to_owned),
            etag,
            ics,
            me: me.to_vec(),
        }))
    }

    /// Takes the meeting `found` off the server when [`cancelled_by`] holds it cancelled, at the
    /// version it was read at; `letter` is as there. A meeting held live is
    /// [`Say::CalendarChanged`]. The object keeps every `VEVENT` the listing holds live: an
    /// occurrence cancelled alone (its overriding `VEVENT` is, its series is not) leaves its series
    /// by an `EXDATE`; a cancelled series leaves with its cancelled overrides, and its live ones
    /// stay as they are; an object with nothing live left is deleted. `VEVENT`s of more than one
    /// UID in one object are refused, as is the delete of an object that holds more than
    /// meetings, and an object gone already is no error.
    pub async fn remove(&mut self, found: Found, letter: Option<u32>) -> Result<()> {
        if cancelled_by(&found.event, letter).is_none() {
            return Err(Error::Said(Say::CalendarChanged));
        }
        let version = found.etag.as_deref();
        match cut(&found.ics, found.key.as_deref(), &found.me, letter) {
            Cut::Edit(ics) => self.put(&found.path, version, ics).await,
            Cut::Whole => self.delete(&found.path, version).await,
            Cut::Refuse => Err(Error::Protocol(
                "CalDAV: the meeting cannot be taken out of its object".into(),
            )),
        }
    }

    async fn delete(&mut self, path: &str, version: Option<&str>) -> Result<()> {
        let resp = self.write("DELETE", path, &write_headers(version), Vec::new()).await?;
        self.settled(resp).map(drop)
    }

    async fn put(&mut self, path: &str, version: Option<&str>, ics: Vec<u8>) -> Result<()> {
        let mut headers = write_headers(version);
        headers.push(("Content-Type", "text/calendar; charset=utf-8".to_owned()));
        let resp = self.write("PUT", path, &headers, ics).await?;
        self.settled(resp).map(drop)
    }

    // What the read or a write of an object came to: its answer, or none when the object is gone
    // (404, 410), which a removal wants anyway.
    fn settled(&self, resp: Response) -> Result<Option<Response>> {
        match resp.status {
            200..=299 => Ok(Some(resp)),
            404 | 410 => Ok(None),
            412 => Err(Error::Said(Say::CalendarChanged)),
            status => Err(self.refusal(status, &resp.text(), Forbidden::Calendar)),
        }
    }

    // The calendars in the answer of a home, and how many other collections it holds.
    fn home(&self, reply: Reply) -> Result<(Vec<Calendar>, usize)> {
        let reply = self.checked(reply, Forbidden::Login)?;
        let doc = multistatus(&reply.body)?;
        let mut calendars = Vec::new();
        let mut others = 0;
        for r in responses(&doc) {
            match self.calendar(r, &reply.path) {
                Some(c) => calendars.push(c),
                None => others += 1,
            }
        }
        Ok((calendars, others))
    }

    // The base URL of a session at the principal; else the principal the base URL names, or the
    // well-known address (RFC 6764) when the base knows no WebDAV.
    async fn principal(&mut self) -> Result<String> {
        let base = encoded(&self.base.path);
        if self.at_principal {
            return Ok(base);
        }
        let mut reply = self.call("PROPFIND", &base, "0", PRINCIPAL).await?;
        if matches!(reply.status, 404 | 405) {
            reply = self.call("PROPFIND", "/.well-known/caldav", "0", PRINCIPAL).await?;
        }
        let reply = self.checked(reply, Forbidden::Login)?;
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
        let name = filled(DAV, "displayname")
            .unwrap_or_else(|| decoded(href.trim_end_matches('/').rsplit('/').next().unwrap_or_default()));
        Some(Calendar {
            href,
            name,
            color: filled(APPLE, "calendar-color"),
            ctag: filled(CALENDARSERVER, "getctag"),
        })
    }

    // An href the server gave, as a path on this server.
    fn here(&self, path: &str, href: &str) -> Result<String> {
        resolve(&self.base, path, href).ok_or_else(elsewhere)
    }

    fn checked(&self, reply: Reply, forbidden: Forbidden) -> Result<Reply> {
        match reply.status {
            200..=299 => Ok(reply),
            status => Err(self.refusal(status, &reply.body, forbidden)),
        }
    }

    // A bearer is refused with 401 (RFC 6750 §3.1), and a 403 under it refuses the resource:
    // Google answers so when its project has the CalDAV API off or does not take the scope, and
    // its JSON body says which. Held as a refused login, that would look like a revoked grant.
    fn refusal(&self, status: u16, body: &str, forbidden: Forbidden) -> Error {
        match status {
            401 => Error::Auth("CalDAV: HTTP 401".into()),
            403 if forbidden == Forbidden::Login && !self.bearer => Error::Auth("CalDAV: HTTP 403".into()),
            // 500 is the server's own fault and may well repeat, as on EWS.
            429 | 502..=504 => Error::Said(Say::CalendarUnavailable { status }),
            status => Error::Said(Say::calendar_http(status, body)),
        }
    }

    // Follows redirects within the server only: the login must not go elsewhere.
    async fn call(&mut self, method: &str, path: &str, depth: &str, body: &str) -> Result<Reply> {
        let headers = [
            ("Content-Type", "application/xml; charset=utf-8".to_owned()),
            ("Depth", depth.to_owned()),
        ];
        let mut path = path.to_owned();
        for _ in 0..=REDIRECTS {
            let resp = self.send(method, &path, &headers, body.as_bytes()).await?;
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

    // A read: PROPFIND, REPORT or GET.
    async fn send(
        &mut self,
        method: &str,
        path: &str,
        own: &[(&'static str, String)],
        body: &[u8],
    ) -> Result<Response> {
        let headers = self.headers(own);
        let kept = self.conn.take().filter(|c| !c.is_closed());
        let reused = kept.is_some();
        let mut conn = match kept {
            Some(c) => c,
            None => Connection::open(&self.base, self.pinned.as_deref()).await?,
        };
        let mut resp = conn.send(method, path, &headers, body.to_vec()).await;
        // A server may close a kept-alive connection just as the request goes out. A read changes
        // nothing, so one more try on a new connection is safe; a write goes through `write`.
        if reused && resp.as_ref().is_err_and(dropped) {
            conn = Connection::open(&self.base, self.pinned.as_deref()).await?;
            resp = conn.send(method, path, &headers, body.to_vec()).await;
        }
        if resp.is_ok() {
            self.conn = Some(conn);
        }
        resp
    }

    // A write goes once, on the connection the read before it used, and is never sent again here:
    // done twice, it would meet its own change. A failure before its body went out whole is an
    // ordinary one, and a removal run again reads the object first. A request without a body
    // never counts as gone out, so a DELETE that fails is such a failure too: the read finds the
    // object gone, or reads its version afresh. Only a body that went out and got no answer leaves
    // it unknown whether the object changed.
    async fn write(
        &mut self,
        method: &str,
        path: &str,
        own: &[(&'static str, String)],
        body: Vec<u8>,
    ) -> Result<Response> {
        let headers = self.headers(own);
        let mut conn = match self.conn.take().filter(|c| !c.is_closed()) {
            Some(c) => c,
            None => Connection::open(&self.base, self.pinned.as_deref()).await?,
        };
        match conn.send(method, path, &headers, body).await {
            Ok(resp) => {
                self.conn = Some(conn);
                Ok(resp)
            }
            Err(e) if !conn.request_went_out() => Err(e),
            Err(e) => {
                tracing::debug!(
                    kind = e.kind().as_str(),
                    tag = e.tag(),
                    "CalDAV: a {method} got no answer"
                );
                Err(Error::Said(Say::CalendarUnconfirmed))
            }
        }
    }

    fn headers(&self, own: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
        let mut headers = vec![("Authorization", self.authorization.clone())];
        headers.extend_from_slice(own);
        headers
    }
}

// Directly inside the collection `calendar`, as a calendar object is. Compared decoded: a server
// may write `@` in one href and `%40` in another. Dots that `resolve` left encoded would name the
// collection or its parent once the server decodes them, and a server may read `\` as `/`. A raw
// `?` starts a query and a raw `;` parameters a server may cut off the path: either could make
// the request reach the collection.
fn holds(calendar: &str, path: &str) -> bool {
    if path.contains(['?', ';']) {
        return false;
    }
    let path = decoded(path);
    !path.contains('\\')
        && path
            .strip_prefix(decoded(calendar).trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|name| !matches!(name, "" | "." | "..") && !name.contains('/'))
}

// `Schedule-Reply: F` (RFC 6638 §8.1): an attendee who takes a cancelled meeting off must not
// have the server send its organizer a decline.
fn write_headers(version: Option<&str>) -> Vec<(&'static str, String)> {
    let mut headers = vec![("Schedule-Reply", "F".to_owned())];
    headers.extend(version.map(|v| ("If-Match", v.to_owned())));
    headers
}

// A version goes into a header, where a line break would start a header of its own.
fn header_safe(version: &str) -> Result<&str> {
    if version.chars().any(char::is_control) {
        return Err(Error::Protocol("CalDAV: a version holds a control character".into()));
    }
    Ok(version)
}

// RFC 7232 §2.3.2, the weak comparison: a version is the same whether either tag is weak. The
// quotes are left out as well, in case a server writes `getetag` without them.
fn same_version(a: &str, b: &str) -> bool {
    let opaque = |tag: &str| {
        let tag = tag.trim();
        tag.strip_prefix("W/").unwrap_or(tag).trim_matches('"').to_owned()
    };
    opaque(a) == opaque(b)
}

// Not a timeout: a server that hangs on the request would be waited for twice.
fn dropped(e: &Error) -> bool {
    matches!(e, Error::Closed | Error::Io(_))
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

fn missing(prop: &str) -> Error {
    Error::Protocol(format!("CalDAV: the answer has no {prop}"))
}

fn elsewhere() -> Error {
    Error::Protocol("CalDAV: an href on another server".into())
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
// the path of the request. None for another scheme, host or port. The result is a request path.
fn resolve(base: &Url, path: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let full = if href.starts_with("//") {
        Some(format!("{}:{href}", if base.https { "https" } else { "http" }))
    } else {
        // RFC 3986 §3.1: the scheme is case-insensitive.
        ["http://", "https://"].into_iter().find_map(|scheme| {
            let rest = href.get(scheme.len()..)?;
            href.get(..scheme.len())?
                .eq_ignore_ascii_case(scheme)
                .then(|| format!("{scheme}{rest}"))
        })
    };
    let resolved = if let Some(full) = full {
        let url = Url::parse(&full).ok()?;
        if url.https != base.https || url.host != base.host || url.port != base.port {
            return None;
        }
        url.path
    } else if href.starts_with('/') {
        href.to_owned()
    } else {
        format!("{}{href}", &path[..=path.rfind('/')?])
    };
    Some(encoded(&without_dots(&resolved)))
}

// RFC 3986 §3.3 and §3.4: every byte a path or a query may not hold as it is becomes `%XX`. An
// `%XX` already there stays, so a path is never encoded twice.
fn encoded(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = path.as_bytes();
    let mut out = String::with_capacity(path.len());
    for (i, &b) in bytes.iter().enumerate() {
        let escape = b == b'%'
            && bytes
                .get(i + 1..i + 3)
                .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit));
        if escape || b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/?".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0xF)]));
        }
    }
    out
}

// `%XX` back to its byte; bytes that are not UTF-8 show as U+FFFD.
fn decoded(s: &str) -> String {
    let hex = |b: &u8| char::from(*b).to_digit(16);
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        rest = tail;
        if b == b'%'
            && let [high, low, after @ ..] = tail
            && let (Some(high), Some(low)) = (hex(high), hex(low))
            && let Ok(byte) = u8::try_from(high * 16 + low)
        {
            out.push(byte);
            rest = after;
        } else {
            out.push(b);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    // The fake server of `tests/caldav.rs` speaks plain HTTP, so `HTTPS://` is checked here.
    #[test]
    fn takes_a_url_whose_scheme_is_in_capitals() {
        let base = Url::parse(YANDEX).unwrap();
        let href = "HTTPS://CalDAV.Yandex.ru/calendars/me%40yandex.ru/";
        assert_eq!(resolve(&base, "/", href).as_deref(), Some("/calendars/me%40yandex.ru/"));
        assert_eq!(resolve(&base, "/", "HTTP://caldav.yandex.ru/calendars/"), None);
    }

    // The address is one segment of the path, and the client sends that path as it is.
    #[test]
    fn a_google_principal_holds_the_address_as_one_encoded_segment() {
        let url = google(" a.b+c@gmail.com ");
        assert_eq!(
            url,
            "https://apidata.googleusercontent.com/caldav/v2/a.b%2Bc%40gmail.com/user"
        );
        let odd = Url::parse(&google("x/y%z ?@gmail.com")).unwrap();
        assert_eq!(odd.path, "/caldav/v2/x%2Fy%25z%20%3F%40gmail.com/user");
        for path in [Url::parse(&url).unwrap().path, odd.path] {
            assert_eq!(encoded(&path), path);
        }
    }

    #[test]
    fn the_google_scope_holds_the_scope_it_needs_and_the_address() {
        let scopes: Vec<&str> = GOOGLE_SCOPE.split_whitespace().collect();
        for needed in [GOOGLE_NEEDED, "openid", "email"] {
            assert!(scopes.contains(&needed), "{needed}");
        }
    }

    // The fake cannot make the client's three-minute timeout short.
    #[test]
    fn sends_again_on_a_dropped_link_but_not_on_a_timeout() {
        assert!(dropped(&Error::Closed));
        assert!(dropped(&Error::Io(std::io::ErrorKind::ConnectionReset.into())));
        assert!(!dropped(&Error::Timeout("HTTP answer")));
    }
}
