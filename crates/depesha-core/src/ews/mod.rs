//! Exchange Web Services: on-premises Exchange that publishes only OWA and EWS,
//! without IMAP and SMTP. The cache stays the same as for IMAP: EWS item ids get
//! UIDs (`store::ews_*`), folders get IMAP-like names (`INBOX`, `INBOX/Работа`).

mod changes;
mod ops;
#[cfg(test)]
mod tests;

pub use changes::sync_folder;
pub use ops::*;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use roxmltree::{Document, Node};

use crate::account::{Credentials, EwsConfig};
use crate::avatar::Receiver;
use crate::http::{Connection, Url};

use crate::autodetect::{Note, Source};
use crate::say::Say;
use crate::{Error, Result};

const SOAP_HEAD: &str = r#"<?xml version="1.0" encoding="utf-8"?><soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types" xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages">"#;

/// Exchange 2013 SP1 and later; older servers get the 2010 SP2 schema.
const VERSIONS: [&str; 2] = ["Exchange2013_SP1", "Exchange2010_SP2"];

/// How requests log in. Basic and Bearer go with every request; NTLM logs in the
/// connection once, with a handshake (`ntlm_login`).
enum Auth {
    Header(String),
    /// `NTLM` or `Negotiate`: the scheme the server offered.
    Ntlm(&'static str),
}

struct Failure {
    error: Error,
    /// The request went out in full and no answer settles it: the server may have carried it out.
    unsettled: bool,
}

impl Failure {
    /// The server refused the request, or it never went out.
    fn settled(error: Error) -> Self {
        Self {
            error,
            unsettled: false,
        }
    }
}

/// An EWS connection with its login; a broken connection is simply opened again.
pub struct Session {
    url: Url,
    pinned: Option<String>,
    creds: Credentials,
    auth: Auth,
    /// Routes requests to the mailbox's server behind a load balancer.
    anchor: String,
    conn: Option<Connection>,
    /// The NTLM handshake was done on `conn`.
    conn_ready: bool,
    version: usize,
    /// Whose `Authentication-Results` the headers it fetches are believed by (#108).
    receiver: Receiver,
    /// Set once a streaming request of this session was answered with 200: it has worked.
    worked: Arc<AtomicBool>,
    /// The changes of folders are not asked for until then: the last asking took its time and failed.
    no_changes_until: Option<Instant>,
}

impl Session {
    /// The flag `wait_for_changes` sets when the stream opens.
    pub fn worked(&self) -> Arc<AtomicBool> {
        self.worked.clone()
    }

    /// Names who received the mail this session fetches (#108).
    pub fn set_receiver(&mut self, receiver: Receiver) {
        self.receiver = receiver;
    }

    fn headers(&self) -> Vec<(&'static str, String)> {
        let mut h = vec![
            ("Content-Type", "text/xml; charset=utf-8".into()),
            ("Accept", "text/xml".into()),
            ("X-AnchorMailbox", self.anchor.clone()),
        ];
        if let Auth::Header(v) = &self.auth {
            h.push(("Authorization", v.clone()));
        }
        h
    }

    /// Sends one request on the session's connection, logging it in first under NTLM.
    async fn send(&mut self, body: Vec<u8>) -> Result<crate::http::Response> {
        let mut headers = self.headers();
        // A connection that is gone or was closed is opened afresh, and the NTLM login with it is forgotten.
        let conn = match self.conn.take() {
            Some(c) if !c.is_closed() => c,
            _ => {
                self.conn_ready = false;
                Connection::open(&self.url, self.pinned.as_deref()).await?
            }
        };
        let conn = self.conn.insert(conn);
        if let Auth::Ntlm(scheme) = self.auth
            && !self.conn_ready
        {
            match ntlm_login(conn, scheme, &self.creds, &self.url, &headers).await? {
                Ok(authorization) => headers.push(("Authorization", authorization)),
                // No challenge: the server refused the login outright.
                Err(resp) => return Ok(resp),
            }
        }
        conn.send("POST", &self.url.path, &headers, body).await
    }

    fn envelope(&self, body: &str) -> Vec<u8> {
        format!(
            "{SOAP_HEAD}<soap:Header><t:RequestServerVersion Version=\"{}\"/></soap:Header><soap:Body>{body}</soap:Body></soap:Envelope>",
            VERSIONS[self.version]
        )
        .into_bytes()
    }

    /// Sends one SOAP request and returns the answer's XML.
    pub async fn call(&mut self, body: &str) -> Result<String> {
        self.exchange(body).await.map_err(|f| f.error)
    }

    /// Goes round again only after an answer that says the server refused the request unread.
    async fn exchange(&mut self, body: &str) -> std::result::Result<String, Failure> {
        // A logged-in NTLM connection the server forgot gets one fresh handshake.
        let mut relogged = false;
        loop {
            let envelope = self.envelope(body);
            let was_ready = self.conn_ready;
            let resp = match self.send(envelope).await {
                Ok(r) => r,
                Err(error) => {
                    let unsettled = self.conn.take().is_some_and(|c| c.request_went_out());
                    return Err(Failure { error, unsettled });
                }
            };
            if resp.status != 401 && matches!(self.auth, Auth::Ntlm(_)) {
                self.conn_ready = true;
            }
            match resp.status {
                200 => return Ok(resp.text()),
                401 => {
                    let challenges = resp.header_all("WWW-Authenticate");
                    match self.auth {
                        Auth::Ntlm(_) if was_ready && !relogged => {
                            relogged = true;
                            self.conn_ready = false;
                            continue;
                        }
                        Auth::Ntlm(scheme) => return Err(Failure::settled(ntlm_refused(scheme))),
                        Auth::Header(_) => {}
                    }
                    // Basic is off: Windows login instead, unless this is OAuth.
                    if self.creds.bearer().is_none()
                        && !offers(&challenges, "Basic")
                        && let Some(scheme) = ntlm_scheme(&challenges)
                    {
                        self.auth = Auth::Ntlm(scheme);
                        self.conn_ready = false;
                        continue;
                    }
                    return Err(Failure::settled(unauthorized(&challenges)));
                }
                // SOAP faults come with 500. Without one it is some other part of the server that
                // gave up, and that says nothing about the request.
                500 => {
                    let text = resp.text();
                    let e = fault(&text);
                    if matches!(&e, Error::Ews { code, .. } if code == "ErrorInvalidServerVersion")
                        && self.version + 1 < VERSIONS.len()
                    {
                        self.version += 1;
                        continue;
                    }
                    return Err(Failure {
                        unsettled: !is_fault(&text),
                        error: e,
                    });
                }
                s @ (502..=504) => {
                    return Err(Failure {
                        error: Error::Said(Say::EwsUnavailable { status: s }),
                        // A gateway gave up on the server behind it; 503 turns a request away.
                        unsettled: s != 503,
                    });
                }
                s => {
                    return Err(Failure {
                        error: Error::Said(Say::EwsHttp { status: s }),
                        // Cloudflare lost the server behind it.
                        unsettled: matches!(s, 520..=524),
                    });
                }
            }
        }
    }

    /// Opens a separate connection for a long answer (streaming notifications);
    /// the connection must live as long as the stream is read.
    async fn stream(&mut self, body: &str) -> Result<(Connection, crate::http::Stream)> {
        let mut conn = Connection::open(&self.url, self.pinned.as_deref()).await?;
        let envelope = self.envelope(body);
        let mut headers = self.headers();
        if let Auth::Ntlm(scheme) = self.auth {
            match ntlm_login(&mut conn, scheme, &self.creds, &self.url, &headers).await? {
                Ok(authorization) => headers.push(("Authorization", authorization)),
                Err(_) => return Err(ntlm_refused(scheme)),
            }
        }
        let stream = conn.send_streaming("POST", &self.url.path, &headers, envelope).await?;
        Ok((conn, stream))
    }
}

/// The first two legs of an NTLM login on `conn`: an empty request with the
/// Negotiate message, then the server's Challenge. Returns the `Authorization`
/// header for the real request, or the server's answer when it sent no challenge.
async fn ntlm_login(
    conn: &mut Connection,
    scheme: &str,
    creds: &Credentials,
    url: &Url,
    headers: &[(&'static str, String)],
) -> Result<std::result::Result<String, crate::http::Response>> {
    let (client, negotiate) = crate::ntlm::Client::new();
    let mut first = headers.to_vec();
    first.push(("Authorization", format!("{scheme} {}", BASE64.encode(negotiate))));
    let resp = conn.send("POST", &url.path, &first, Vec::new()).await?;
    let prefix = format!("{scheme} ");
    let challenge = resp
        .header_all("WWW-Authenticate")
        .iter()
        .flat_map(|h| h.split(','))
        .find_map(|c| {
            c.trim()
                .strip_prefix(&prefix)
                .and_then(|t| BASE64.decode(t.trim()).ok())
        });
    let Some(challenge) = challenge else {
        return Ok(Err(resp));
    };
    let login = crate::ntlm::Login::new(&creds.username, creds.password());
    let auth = client.authenticate(&challenge, &login, &url.host, conn.peer_cert.as_deref())?;
    Ok(Ok(format!("{scheme} {}", BASE64.encode(auth))))
}

/// Taken from the `WWW-Authenticate` headers of a 401 response.
fn schemes(challenges: &[String]) -> Vec<String> {
    challenges
        .iter()
        .flat_map(|c| c.split(','))
        .filter_map(|c| c.split_whitespace().next())
        .filter(|s| !s.contains('='))
        .map(str::to_owned)
        .collect()
}

fn offers(challenges: &[String], scheme: &str) -> bool {
    schemes(challenges).iter().any(|s| s.eq_ignore_ascii_case(scheme))
}

/// NTLM, or Negotiate, which takes a bare NTLM token too.
fn ntlm_scheme(challenges: &[String]) -> Option<&'static str> {
    if offers(challenges, "NTLM") {
        Some("NTLM")
    } else if offers(challenges, "Negotiate") {
        Some("Negotiate")
    } else {
        None
    }
}

fn ntlm_refused(scheme: &str) -> Error {
    Error::Said(if scheme == "Negotiate" {
        Say::EwsKerberos
    } else {
        Say::EwsWrongLogin
    })
}

/// Connects and checks the login with a cheap request (the inbox folder).
pub async fn connect(config: &EwsConfig, creds: &Credentials, email: &str) -> Result<Session> {
    let url = Url::parse(&config.url)?;
    let authorization = match creds.bearer() {
        Some(token) => format!("Bearer {token}"),
        None => {
            if !url.https && !is_local(&url.host) {
                return Err(Error::NoTls);
            }
            basic(creds)
        }
    };
    let mut session = Session {
        url,
        pinned: config.trusted_cert.clone(),
        creds: creds.clone(),
        auth: Auth::Header(authorization),
        anchor: email.to_owned(),
        conn: None,
        conn_ready: false,
        version: 0,
        receiver: Receiver::default(),
        worked: Arc::new(AtomicBool::new(false)),
        no_changes_until: None,
    };
    let text = session
        .call(r#"<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds><t:DistinguishedFolderId Id="inbox"/></m:FolderIds></m:GetFolder>"#)
        .await?;
    let doc = parse(&text)?;
    responses(&doc).into_iter().next().ok_or_else(no_answer)??;
    Ok(session)
}

fn is_local(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

fn basic(creds: &Credentials) -> String {
    format!(
        "Basic {}",
        BASE64.encode(format!("{}:{}", creds.username, creds.password()))
    )
}

/// 401: a wrong password, or none of our login methods is offered.
fn unauthorized(challenges: &[String]) -> Error {
    let schemes = schemes(challenges);
    let ours = schemes.iter().any(|s| {
        ["Basic", "Bearer", "NTLM", "Negotiate"]
            .iter()
            .any(|o| s.eq_ignore_ascii_case(o))
    });
    if !schemes.is_empty() && !ours {
        let mut offered = schemes;
        offered.dedup();
        return Error::HttpAuth(offered.join(", "));
    }
    Error::Said(Say::EwsWrongLogin)
}

fn no_answer() -> Error {
    Error::Said(Say::EwsEmptyAnswer)
}

/// An answer's XML; text that is not XML is a protocol error.
pub fn parse(text: &str) -> Result<Document<'_>> {
    Document::parse(text).map_err(|e| Error::Protocol(format!("EWS XML: {e}")))
}

/// A SOAP fault as an error: `faultcode`/`ResponseCode`, its message and back-off.
fn fault(text: &str) -> Error {
    let Ok(doc) = Document::parse(text) else {
        return Error::Ews {
            code: "HTTP500".into(),
            message: text.chars().take(200).collect(),
            back_off: None,
        };
    };
    let root = doc.root_element();
    let code = desc(root, "ResponseCode")
        .and_then(|n| n.text())
        .or_else(|| desc(root, "faultcode").and_then(|n| n.text()))
        .unwrap_or("Fault")
        .trim()
        .trim_start_matches("a:")
        .to_owned();
    let message = desc(root, "Message")
        .and_then(|n| n.text())
        .or_else(|| desc(root, "faultstring").and_then(|n| n.text()))
        .unwrap_or_default()
        .trim()
        .to_owned();
    Error::Ews {
        code,
        message,
        back_off: back_off(root),
    }
}

fn is_fault(text: &str) -> bool {
    Document::parse(text).is_ok_and(|doc| desc(doc.root_element(), "Fault").is_some())
}

/// `BackOffMilliseconds` of the `MessageXml` a throttled request comes back with:
/// how long Exchange wants the client to wait before the next request.
fn back_off(n: Node) -> Option<std::time::Duration> {
    n.descendants()
        .find(|v| {
            v.is_element() && v.tag_name().name() == "Value" && v.attribute("Name") == Some("BackOffMilliseconds")
        })
        .and_then(|v| v.text())
        .and_then(|t| t.trim().parse().ok())
        .map(std::time::Duration::from_millis)
}

/// Every `*ResponseMessage` of the answer, an error for those that failed.
pub(crate) fn responses<'a, 'i>(doc: &'a Document<'i>) -> Vec<Result<Node<'a, 'i>>> {
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name().ends_with("ResponseMessage"))
        .map(|n| match n.attribute("ResponseClass") {
            Some("Error") => Err(Error::Ews {
                code: text(n, "ResponseCode").unwrap_or("Error").to_owned(),
                message: text(n, "MessageText").unwrap_or_default().to_owned(),
                back_off: back_off(n),
            }),
            _ => Ok(n),
        })
        .collect()
}

/// The only response message, or its error.
pub fn single<'a, 'i>(doc: &'a Document<'i>) -> Result<Node<'a, 'i>> {
    responses(doc).into_iter().next().ok_or_else(no_answer)?
}

/// The first child element of this local name, whatever its namespace prefix.
pub fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

pub(crate) fn children<'a, 'i: 'a>(n: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

pub(crate) fn desc<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.descendants().find(|c| c.is_element() && c.tag_name().name() == name)
}

/// The text of the child element of this local name.
pub fn text<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(n, name).and_then(|c| c.text())
}

/// Text made safe for an XML attribute or element; control characters XML 1.0 forbids are dropped.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters other than tab and newlines are not allowed in XML 1.0.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// What the user typed into the server field: a host, the OWA address or the EWS address.
pub fn url_from_server(server: &str) -> Option<String> {
    let s = server.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let with_scheme = if s.contains("://") {
        s.to_owned()
    } else {
        format!("https://{s}")
    };
    let url = Url::parse(&with_scheme).ok()?;
    if url.path.to_ascii_lowercase().contains("/ews/") {
        return Some(url.to_string());
    }
    let base = Url {
        path: "/EWS/Exchange.asmx".into(),
        ..url
    };
    Some(base.to_string())
}

/// Where the EWS address came from.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EwsDetection {
    pub url: Option<String>,
    pub source: Option<Source>,
    pub notes: Vec<Note>,
}

/// Finds the EWS address: the server the user named, Autodiscover (with the login,
/// as Exchange requires), then the usual host names of OWA.
pub async fn discover(email: &str, creds: &Credentials, server: Option<&str>) -> EwsDetection {
    if let Some(url) = server.and_then(url_from_server) {
        return EwsDetection {
            url: Some(url),
            source: Some(Source::EnteredAddress),
            notes: Vec::new(),
        };
    }
    let Some(domain) = crate::account::domain_of(email).map(str::to_ascii_lowercase) else {
        return EwsDetection {
            notes: vec![Note::NoDomain],
            ..Default::default()
        };
    };
    let mut notes = Vec::new();
    for host in [format!("autodiscover.{domain}"), domain.clone()] {
        match autodiscover(&host, email, creds, &domain).await {
            Ok(Some(url)) => {
                return EwsDetection {
                    url: Some(url),
                    source: Some(Source::Autodiscover(host.clone())),
                    notes,
                };
            }
            Ok(None) => {}
            Err(Error::Certificate(p)) => notes.push(Note::Untrusted {
                server: host.clone(),
                problem: p,
            }),
            Err(_) => {}
        }
    }
    // OWA hosts: a 401 on /EWS/ means the service is there.
    for host in [
        format!("mail.{domain}"),
        format!("owa.{domain}"),
        format!("exchange.{domain}"),
        format!("webmail.{domain}"),
    ] {
        let url = format!("https://{host}/EWS/Exchange.asmx");
        let probe = async {
            let parsed = Url::parse(&url)?;
            let mut conn = Connection::open(&parsed, None).await?;
            conn.send("GET", &parsed.path, &[], Vec::new()).await
        };
        match tokio::time::timeout(std::time::Duration::from_secs(8), probe).await {
            Ok(Ok(r)) if matches!(r.status, 200 | 401 | 405) => {
                return EwsDetection {
                    url: Some(url),
                    source: Some(Source::ProbingNames),
                    notes,
                };
            }
            // The server is there; the certificate question comes up when checking the login.
            Ok(Err(Error::Certificate(p))) => {
                notes.push(Note::Untrusted {
                    server: host.clone(),
                    problem: p,
                });
                return EwsDetection {
                    url: Some(url),
                    source: Some(Source::ProbingNames),
                    notes,
                };
            }
            _ => {}
        }
    }
    EwsDetection {
        url: None,
        source: None,
        notes,
    }
}

/// Whether the password may go to `host` when it asks for it: a host of the mail's
/// own domain, but not the bare domain, whose web site is often someone else's
/// hosting. Outlook leaked passwords this way ("Autodiscover leak", 2021).
fn may_sign_in(host: &str, domain: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host.ends_with(&format!(".{domain}"))
}

/// The first request of every host goes without credentials: they go only when the server
/// asks for them and `may_sign_in` allows it. It reads `autodiscover.xml` and follows one redirect.
async fn autodiscover(host: &str, email: &str, creds: &Credentials, domain: &str) -> Result<Option<String>> {
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><Autodiscover xmlns="http://schemas.microsoft.com/exchange/autodiscover/outlook/requestschema/2006"><Request><EMailAddress>{}</EMailAddress><AcceptableResponseSchema>http://schemas.microsoft.com/exchange/autodiscover/outlook/responseschema/2006a</AcceptableResponseSchema></Request></Autodiscover>"#,
        escape(email)
    );
    let mut url = Url::parse(&format!("https://{host}/autodiscover/autodiscover.xml"))?;
    for _ in 0..2 {
        let trusted = may_sign_in(&url.host, domain);
        let fut = async {
            let mut conn = Connection::open(&url, None).await?;
            let mut headers = vec![("Content-Type", "text/xml; charset=utf-8".to_owned())];
            let resp = conn
                .send("POST", &url.path, &headers, body.clone().into_bytes())
                .await?;
            if resp.status != 401 || !trusted {
                return Ok(resp);
            }
            let challenges = resp.header_all("WWW-Authenticate");
            if offers(&challenges, "Basic") {
                headers.push(("Authorization", basic(creds)));
                return conn.send("POST", &url.path, &headers, body.clone().into_bytes()).await;
            }
            // Autodiscover behind Windows login only.
            match ntlm_scheme(&challenges) {
                Some(scheme) => match ntlm_login(&mut conn, scheme, creds, &url, &headers).await? {
                    Ok(authorization) => {
                        headers.push(("Authorization", authorization));
                        conn.send("POST", &url.path, &headers, body.clone().into_bytes()).await
                    }
                    Err(resp) => Ok(resp),
                },
                None => Ok(resp),
            }
        };
        let resp = tokio::time::timeout(std::time::Duration::from_secs(10), fut)
            .await
            .map_err(|_| Error::Timeout("connecting"))??;
        match resp.status {
            200 => return Ok(parse_autodiscover(&resp.text())),
            301 | 302 | 307 | 308 => {
                let Some(next) = resp.headers.get("Location").and_then(|v| v.to_str().ok()) else {
                    return Ok(None);
                };
                url = Url::parse(next)?;
                if !url.https {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// EWS address from an Autodiscover answer; the external one (`EXPR`) first.
pub fn parse_autodiscover(xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut found: Vec<(String, String)> = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Protocol")
        .filter_map(|p| Some((text(p, "Type")?.to_owned(), text(p, "EwsUrl")?.trim().to_owned())))
        .collect();
    found.sort_by_key(|(t, _)| match t.as_str() {
        "EXPR" => 0,
        "EXCH" => 1,
        _ => 2,
    });
    found.into_iter().map(|(_, u)| u).find(|u| u.starts_with("https://"))
}
