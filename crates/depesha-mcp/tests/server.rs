#![allow(clippy::unwrap_used, reason = "a panic in a test is the failure it reports")]

mod common;

use common::{Fake, Reply, auth, call_stateless, json_of, rpc, send, start, stateless};
use depesha_mcp::{Outcome, Server};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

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
