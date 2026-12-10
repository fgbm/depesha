//! A small HTTP/1.1 client over our own TLS stack, so certificate pinning works as
//! for IMAP and SMTP. One `Connection` is one TCP connection: NTLM authenticates
//! the connection, not the request, so the caller must control reuse.

use crate::best_effort;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use http::HeaderMap;
use http_body_util::{BodyExt, Limited};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::imap::Io;
use crate::say::Say;
use crate::{Error, Result, tls};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// Largest response body read into memory: a big message as base64 MIME inside XML.
const MAX_BODY: usize = 256 * 1024 * 1024;
/// Small next to hyper's write buffer, which holds back the last piece of a long request until
/// the pieces before it are written.
const BODY_PIECE: usize = 16 * 1024;

/// `https://host[:port]/path`; plain `http` only for local test servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// Path with the query, starting with `/`.
    pub path: String,
}

impl Url {
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        let bad = || Error::InvalidHost(s.to_owned());
        let (https, rest) = if let Some(r) = s.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(bad());
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = split_authority(authority, if https { 443 } else { 80 }).ok_or_else(bad)?;
        Ok(Self {
            https,
            host,
            port,
            path: path.to_owned(),
        })
    }

    fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match (self.https, self.port) {
            (true, 443) | (false, 80) => host,
            _ => format!("{host}:{}", self.port),
        }
    }
}

/// `(host, port)` of `host`, `host:port`, `[v6]` or `[v6]:port`; the host lowercased,
/// an IPv6 one without brackets. `None` for user info, spaces or a bad port.
pub fn split_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let (host, port) = match authority.strip_prefix('[') {
        Some(rest) => {
            let (h, after) = rest.split_once(']')?;
            match after.strip_prefix(':') {
                Some(p) => (h, p.parse().ok()?),
                None if after.is_empty() => (h, default_port),
                None => return None,
            }
        }
        None => match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, default_port),
        },
    };
    if host.is_empty() || host.contains(['@', ' ', '[', ']']) {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = if self.https { "https" } else { "http" };
        write!(f, "{scheme}://{}{}", self.authority(), self.path)
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Response {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Every value of a header, e.g. all `WWW-Authenticate` challenges.
    pub fn header_all(&self, name: &str) -> Vec<String> {
        self.headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .map(str::to_owned)
            .collect()
    }
}

struct RequestBody {
    left: Bytes,
    went_out: Arc<AtomicBool>,
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
        if self.left.is_empty() {
            return Poll::Ready(None);
        }
        let piece = self.left.len().min(BODY_PIECE);
        let piece = self.left.split_to(piece);
        if self.left.is_empty() {
            self.went_out.store(true, Ordering::Relaxed);
        }
        Poll::Ready(Some(Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.left.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left.len() as u64)
    }
}

pub struct Connection {
    sender: SendRequest<RequestBody>,
    /// The body of the last request was handed to the socket to the end.
    went_out: Arc<AtomicBool>,
    authority: String,
    /// DER of the server certificate, for NTLM channel binding (Extended Protection).
    pub peer_cert: Option<Vec<u8>>,
    task: JoinHandle<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Connection {
    pub async fn open(url: &Url, pinned: Option<&str>) -> Result<Self> {
        let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect((url.host.as_str(), url.port)))
            .await
            .map_err(|_| Error::Timeout("connecting"))??;
        Self::over(url, pinned, tcp).await
    }

    async fn over(url: &Url, pinned: Option<&str>, tcp: TcpStream) -> Result<Self> {
        let (stream, peer_cert): (Box<dyn Io>, _) = if url.https {
            let tls = tls::wrap(&url.host, pinned, tcp).await?;
            let cert = tls
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
                .map(|c| c.as_ref().to_vec());
            (Box::new(tls), cert)
        } else {
            (Box::new(tcp), None)
        };
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(http_error)?;
        // Errors of the connection surface on the next request.
        let task = tokio::spawn(async move {
            best_effort("the connection task", conn.await);
        });
        Ok(Self {
            sender,
            went_out: Arc::default(),
            authority: url.authority(),
            peer_cert,
            task,
        })
    }

    /// The server closed the connection, or a previous request broke it.
    pub fn is_closed(&self) -> bool {
        self.sender.is_closed()
    }

    /// The last request may have reached the server in full, so the server may act on it even
    /// when no answer comes. Never `true` for a request without a body.
    pub fn request_went_out(&self) -> bool {
        self.went_out.load(Ordering::Relaxed)
    }

    async fn start(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, String)],
        body: Vec<u8>,
    ) -> Result<hyper::Response<Incoming>> {
        self.went_out = Arc::default();
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("Host", &self.authority)
            .header("User-Agent", concat!("Depesha/", env!("CARGO_PKG_VERSION")));
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        // hyper sends no Content-Length for an empty body, and IIS answers a POST
        // without one with 411 (the first leg of NTLM is such a POST).
        if !matches!(method, "GET" | "HEAD") && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Content-Length")) {
            req = req.header("Content-Length", body.len());
        }
        let req = req
            .body(RequestBody {
                left: Bytes::from(body),
                went_out: self.went_out.clone(),
            })
            .map_err(|e| Error::Protocol(e.to_string()))?;
        self.sender.ready().await.map_err(http_error)?;
        self.sender.send_request(req).await.map_err(http_error)
    }

    /// Sends a request and reads the whole answer.
    pub async fn send(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, String)],
        body: Vec<u8>,
    ) -> Result<Response> {
        timeout(REQUEST_TIMEOUT, async {
            let resp = self.start(method, path, headers, body).await?;
            let (parts, body) = resp.into_parts();
            let body = Limited::new(body, MAX_BODY)
                .collect()
                .await
                .map_err(|e| match e.downcast::<hyper::Error>() {
                    Ok(e) => http_error(*e),
                    Err(e) => Error::Said(Say::AnswerTooLarge { why: e.to_string() }),
                })?
                .to_bytes();
            Ok(Response {
                status: parts.status.as_u16(),
                headers: parts.headers,
                body,
            })
        })
        .await
        .map_err(|_| Error::Timeout("HTTP answer"))?
    }

    /// Sends a request and returns the body as a stream, for answers that last
    /// (EWS streaming notifications).
    pub async fn send_streaming(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, String)],
        body: Vec<u8>,
    ) -> Result<Stream> {
        let resp = timeout(REQUEST_TIMEOUT, self.start(method, path, headers, body))
            .await
            .map_err(|_| Error::Timeout("HTTP answer"))??;
        let (parts, body) = resp.into_parts();
        Ok(Stream {
            status: parts.status.as_u16(),
            body,
        })
    }
}

pub struct Stream {
    pub status: u16,
    body: Incoming,
}

impl Stream {
    /// Next piece of the body; `None` at its end.
    pub async fn next(&mut self) -> Result<Option<Bytes>> {
        loop {
            match self.body.frame().await {
                None => return Ok(None),
                Some(Err(e)) => return Err(http_error(e)),
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data));
                    }
                }
            }
        }
    }
}

fn http_error(e: hyper::Error) -> Error {
    if e.is_incomplete_message() || e.is_closed() || e.is_canceled() {
        return Error::Closed;
    }
    if e.is_timeout() {
        return Error::Timeout("HTTP answer");
    }
    // An I/O error underneath keeps its kind, so network trouble stays transient.
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(&e);
    while let Some(s) = source {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            return Error::Io(std::io::Error::new(io.kind(), io.to_string()));
        }
        source = s.source();
    }
    Error::Protocol(format!("HTTP: {e}"))
}

/// One request on a fresh connection: OAuth token endpoints and the like.
pub async fn request(method: &str, url: &str, headers: &[(&str, String)], body: Vec<u8>) -> Result<Response> {
    let url = Url::parse(url)?;
    let mut conn = Connection::open(&url, None).await?;
    conn.send(method, &url.path, headers, body).await
}

/// One HTTPS request to an address a letter or a sender's DNS gave (a BIMI logo):
/// only to the public internet, see [`connect_public`].
pub async fn request_public(method: &str, url: &str, headers: &[(&str, String)], body: Vec<u8>) -> Result<Response> {
    let url = Url::parse(url)?;
    if !url.https {
        return Err(Error::InvalidHost(url.to_string()));
    }
    let tcp = connect_public(&url.host, url.port).await?;
    let mut conn = Connection::over(&url, None, tcp).await?;
    conn.send(method, &url.path, headers, body).await
}

/// Connects to a host named by a stranger (a letter, a sender's DNS) only when every
/// address it resolves to is public, and to exactly the addresses checked: a second
/// lookup could answer differently.
pub async fn connect_public(host: &str, port: u16) -> Result<TcpStream> {
    let addrs: Vec<SocketAddr> = timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| Error::Timeout("connecting"))??
        .collect();
    let addrs = public_only(host, addrs)?;
    let mut last = None;
    for addr in addrs {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(tcp)) => return Ok(tcp),
            Ok(Err(e)) => last = Some(Error::Io(e)),
            Err(_) => last = Some(Error::Timeout("connecting")),
        }
    }
    Err(last.unwrap_or_else(|| Error::InvalidHost(host.to_owned())))
}

/// The addresses a host resolved to, refused as a whole when any of them is not public:
/// a name with one private address among public ones is as good as a private one.
pub fn public_only(host: &str, addrs: Vec<SocketAddr>) -> Result<Vec<SocketAddr>> {
    if addrs.is_empty() {
        return Err(Error::InvalidHost(host.to_owned()));
    }
    if addrs.iter().any(|a| !is_public(a.ip())) {
        return Err(Error::PrivateAddress(host.to_owned()));
    }
    Ok(addrs)
}

/// An address on the public internet: not loopback, private, link-local, shared (CGNAT),
/// unique-local, multicast, documentation, benchmarking or reserved.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            // IPv4 written as IPv6: mapped (::ffff:a.b.c.d), NAT64 (64:ff9b::a.b.c.d), 6to4 (2002:ab:cd::).
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_public_v4(Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                ));
            }
            if s[0] == 0x2002 {
                return is_public_v4(Ipv4Addr::new(
                    (s[1] >> 8) as u8,
                    s[1] as u8,
                    (s[2] >> 8) as u8,
                    s[2] as u8,
                ));
            }
            // Only global unicast (2000::/3), without the IETF protocol block (Teredo,
            // benchmarking, ORCHID: 2001::/23) and documentation (2001:db8::/32).
            (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && s[1] < 0x200) && !(s[0] == 0x2001 && s[1] == 0xdb8)
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224)
}

/// The `Authorization` value of HTTP Basic (RFC 7617), the login in UTF-8.
pub fn basic(user: &str, password: &str) -> String {
    format!("Basic {}", BASE64.encode(format!("{user}:{password}")))
}

/// `application/x-www-form-urlencoded` body.
pub fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", percent(k), percent(v)))
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}

/// Percent-encodes everything except RFC 3986 unreserved characters.
pub fn percent(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX` and `+` of a query string value.
pub fn unpercent(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                Some(b) => {
                    out.push(b);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Query parameters of a request target like `/cb?code=1&state=x`.
pub fn query_params(target: &str) -> Vec<(String, String)> {
    let Some((_, query)) = target.split_once('?') else {
        return Vec::new();
    };
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (unpercent(k), unpercent(v)),
            None => (unpercent(p), String::new()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let u = Url::parse("https://Mail.Example.com/EWS/Exchange.asmx").unwrap();
        assert_eq!(
            (u.https, u.host.as_str(), u.port, u.path.as_str()),
            (true, "mail.example.com", 443, "/EWS/Exchange.asmx")
        );
        assert_eq!(u.to_string(), "https://mail.example.com/EWS/Exchange.asmx");
        let u = Url::parse("http://127.0.0.1:8080").unwrap();
        assert_eq!((u.https, u.port, u.path.as_str()), (false, 8080, "/"));
        assert_eq!(u.to_string(), "http://127.0.0.1:8080/");
        assert!(Url::parse("mail.example.com").is_err());
        assert!(Url::parse("https://:443/").is_err());
        let u = Url::parse("https://[::1]/x").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("::1", 443));
        assert_eq!(u.to_string(), "https://[::1]/x");
        assert_eq!(Url::parse("https://[fd00::1]:8443").unwrap().port, 8443);
        assert!(Url::parse("https://[::1/").is_err());
    }

    #[test]
    fn tells_public_addresses_from_private_ones() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.10",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:10.1.2.3",
            "64:ff9b::a00:1",
            "2002:c0a8:101::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:2800:220:1::1",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        // A name with a single private address among public ones is refused as a whole.
        let addr = |s: &str| SocketAddr::new(s.parse().unwrap(), 443);
        assert!(public_only("ok.example", vec![addr("93.184.216.34")]).is_ok());
        assert!(matches!(
            public_only("evil.example", vec![addr("93.184.216.34"), addr("10.0.0.1")]),
            Err(Error::PrivateAddress(h)) if h == "evil.example"
        ));
        assert!(public_only("none.example", vec![]).is_err());
    }

    #[tokio::test]
    async fn never_connects_to_a_private_address() {
        for url in [
            "https://127.0.0.1:9/",
            "https://localhost:9/",
            "https://[::1]:9/",
            "https://10.0.0.1/",
        ] {
            let e = request_public("GET", url, &[], Vec::new()).await.unwrap_err();
            assert!(matches!(e, Error::PrivateAddress(_)), "{url}: {e}");
        }
    }

    /// A server that reads `read` bytes of a request and closes the connection.
    async fn closing_after(read: usize) -> Connection {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut got = vec![0; read];
            stream.read_exact(&mut got).await.unwrap();
        });
        Connection::open(&url, None).await.unwrap()
    }

    #[tokio::test]
    async fn tells_a_request_that_went_out_whole() {
        const LONG: usize = 8 * 1024 * 1024;
        let mut conn = closing_after(LONG).await;
        conn.send("POST", "/", &[], vec![0; LONG]).await.unwrap_err();
        assert!(conn.request_went_out());
        let mut conn = closing_after(100).await;
        conn.send("POST", "/", &[], vec![0; LONG]).await.unwrap_err();
        assert!(!conn.request_went_out());
        let mut conn = closing_after(100).await;
        conn.send("POST", "/", &[], vec![0; 100]).await.unwrap_err();
        assert!(conn.request_went_out());
        // The next request on a connection that is gone.
        conn.send("POST", "/", &[], vec![0; 100]).await.unwrap_err();
        assert!(!conn.request_went_out());
        let mut conn = closing_after(10).await;
        conn.send("POST", "/", &[], Vec::new()).await.unwrap_err();
        assert!(!conn.request_went_out());
    }

    #[test]
    fn writes_a_basic_login() {
        assert_eq!(basic("Aladdin", "open sesame"), "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
        assert_eq!(basic("test", "123£"), "Basic dGVzdDoxMjPCow==");
    }

    #[test]
    fn encodes_forms() {
        assert_eq!(percent("a b/ж"), "a%20b%2F%D0%B6");
        assert_eq!(form(&[("code", "4/0A"), ("x", "y")]), b"code=4%2F0A&x=y");
        assert_eq!(unpercent("a%20b+c%2F%D0%B6"), "a b c/ж");
        assert_eq!(unpercent("100%"), "100%");
        assert_eq!(
            query_params("/oauth/callback?code=4%2F0A&state=xyz&scope=a+b"),
            vec![
                ("code".to_owned(), "4/0A".to_owned()),
                ("state".to_owned(), "xyz".to_owned()),
                ("scope".to_owned(), "a b".to_owned())
            ]
        );
    }
}
