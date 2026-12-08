#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use depesha_mcp::{Call, Client, Host, Level, Mailbox, Outcome, Server, hash};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const TOKEN: &str = "dpsh_test-token";

struct Fake {
    clients: Mutex<Vec<Client>>,
    calls: Mutex<Vec<Call>>,
}

impl Fake {
    fn new(accounts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            clients: Mutex::new(vec![Client {
                id: "c1".into(),
                name: "Agent".into(),
                level: Level::Read,
                accounts: accounts.iter().map(|a| (*a).to_owned()).collect(),
                token_hash: hash(TOKEN),
                created_at: 0,
            }]),
            calls: Mutex::new(vec![]),
        })
    }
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
                name: format!("Box {id}"),
                email: format!("{id}@example.org"),
            })
            .collect()
    }
    fn called(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

async fn send(addr: SocketAddr, method: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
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

fn auth() -> (&'static str, String) {
    ("Authorization", format!("Bearer {TOKEN}"))
}

async fn rpc(addr: SocketAddr, extra: &[(&str, &str)], body: &str) -> Reply {
    let (k, v) = auth();
    let mut headers = vec![
        (k, v.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    headers.extend_from_slice(extra);
    send(addr, "POST", &headers, body).await
}

fn json_of(reply: &Reply) -> serde_json::Value {
    let start = reply.body.find('{').unwrap();
    let end = reply.body.rfind('}').unwrap();
    serde_json::from_str(&reply.body[start..=end]).unwrap()
}

const META_2026: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"t","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}}"#;

fn stateless(method: &str, extra_params: &str) -> (String, Vec<(&'static str, String)>) {
    let body = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{{extra_params}{META_2026}}}}}"#);
    (
        body,
        vec![
            ("MCP-Protocol-Version", "2026-07-28".into()),
            ("Mcp-Method", method.to_owned()),
        ],
    )
}

async fn call_stateless(addr: SocketAddr, method: &str, params: &str) -> Reply {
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

async fn start(fake: &Arc<Fake>) -> Server {
    Server::start(fake.clone(), 0).await.unwrap()
}

#[tokio::test]
async fn refuses_without_a_token_or_with_a_wrong_one() {
    let server = start(&Fake::new(&["a"])).await;
    let none = send(server.addr(), "POST", &[], "{}").await;
    assert_eq!(none.status, 401);
    assert!(none.head.to_lowercase().contains("www-authenticate: bearer"));
    let wrong = send(server.addr(), "POST", &[("Authorization", "Bearer nope")], "{}").await;
    assert_eq!(wrong.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn refuses_any_origin_even_with_a_right_token() {
    let server = start(&Fake::new(&["a"])).await;
    let reply = rpc(server.addr(), &[("Origin", "http://localhost")], "{}").await;
    assert_eq!(reply.status, 403);
    assert!(!reply.head.to_lowercase().contains("access-control"));
    server.stop().await;
}

#[tokio::test]
async fn checks_the_host_header() {
    let server = start(&Fake::new(&["a"])).await;
    let evil = rpc(server.addr(), &[("Host", "localhost.evil.com")], "{}").await;
    assert_eq!(evil.status, 403);
    let (body, headers) = stateless("tools/list", "");
    let mut headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    headers.push(("Host", "localhost:9999"));
    let local = rpc(server.addr(), &headers, &body).await;
    assert_eq!(local.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn refuses_get_other_paths_and_big_bodies() {
    let server = start(&Fake::new(&["a"])).await;
    let (k, v) = auth();
    assert_eq!(send(server.addr(), "GET", &[(k, &v)], "").await.status, 405);
    let mut stream = TcpStream::connect(server.addr()).await.unwrap();
    stream
        .write_all(b"POST /other HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    assert!(raw.starts_with("HTTP/1.1 404"));
    let big = "x".repeat((1 << 20) + 1);
    assert_eq!(rpc(server.addr(), &[], &big).await.status, 413);
    server.stop().await;
}

#[tokio::test]
async fn a_revoked_client_is_refused_at_the_next_request() {
    let fake = Fake::new(&["a"]);
    let server = start(&fake).await;
    assert_eq!(call_stateless(server.addr(), "tools/list", "").await.status, 200);
    fake.clients.lock().unwrap().clear();
    assert_eq!(call_stateless(server.addr(), "tools/list", "").await.status, 401);
    server.stop().await;
}

fn mailbox_ids(reply: &Reply) -> Vec<String> {
    let value = json_of(reply);
    let text = value["result"]["content"][0]["text"].as_str().unwrap();
    let list: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
    list.iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn list_mailboxes_shows_only_granted_ones() {
    let server = start(&Fake::new(&["b"])).await;
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        r#""name":"list_mailboxes","arguments":{},"#,
    )
    .await;
    assert_eq!(reply.status, 200);
    assert_eq!(mailbox_ids(&reply), ["b"]);
    server.stop().await;
}

#[tokio::test]
async fn a_grant_without_mailboxes_sees_an_empty_list() {
    let server = start(&Fake::new(&[])).await;
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        r#""name":"list_mailboxes","arguments":{},"#,
    )
    .await;
    assert!(mailbox_ids(&reply).is_empty());
    server.stop().await;
}

#[tokio::test]
async fn answers_the_2026_protocol() {
    let server = start(&Fake::new(&["a"])).await;
    let discover = call_stateless(server.addr(), "server/discover", "").await;
    assert_eq!(discover.status, 200);
    assert_eq!(
        json_of(&discover)["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "depesha"
    );
    let list = call_stateless(server.addr(), "tools/list", "").await;
    assert_eq!(json_of(&list)["result"]["tools"][0]["name"], "list_mailboxes");
    server.stop().await;
}

#[tokio::test]
async fn answers_the_2025_protocol_without_a_session() {
    let server = start(&Fake::new(&["a"])).await;
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let reply = rpc(server.addr(), &[], init).await;
    assert_eq!(reply.status, 200);
    assert_eq!(json_of(&reply)["result"]["serverInfo"]["name"], "depesha");
    let list = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#;
    let reply = rpc(server.addr(), &[("MCP-Protocol-Version", "2025-06-18")], list).await;
    assert_eq!(reply.status, 200);
    assert_eq!(json_of(&reply)["result"]["tools"][0]["name"], "list_mailboxes");
    server.stop().await;
}

#[tokio::test]
async fn journals_calls_without_arguments() {
    let fake = Fake::new(&["a"]);
    let server = start(&fake).await;
    call_stateless(
        server.addr(),
        "tools/call",
        r#""name":"list_mailboxes","arguments":{"secret":"hunter2"},"#,
    )
    .await;
    let reply = call_stateless(
        server.addr(),
        "tools/call",
        r#""name":"send_everything","arguments":{},"#,
    )
    .await;
    assert_eq!(json_of(&reply)["error"]["message"], "unknown tool");
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].tool.as_str(), calls[0].outcome),
        ("list_mailboxes", Outcome::Done)
    );
    assert_eq!(
        (calls[1].tool.as_str(), calls[1].outcome),
        ("send_everything", Outcome::Refused)
    );
    assert_eq!(calls[0].client_id, "c1");
    assert!(!format!("{calls:?}").contains("hunter2"));
    server.stop().await;
}

#[tokio::test]
async fn stop_frees_the_port_even_with_an_idle_connection() {
    let server = start(&Fake::new(&["a"])).await;
    let addr = server.addr();
    let idle = TcpStream::connect(addr).await.unwrap();
    server.stop().await;
    let again = Server::start(Fake::new(&["a"]), addr.port()).await.unwrap();
    again.stop().await;
    drop(idle);
}

#[tokio::test]
async fn a_busy_port_is_an_error() {
    let first = start(&Fake::new(&[])).await;
    assert!(Server::start(Fake::new(&[]), first.addr().port()).await.is_err());
    first.stop().await;
}
