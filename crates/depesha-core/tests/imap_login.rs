#![cfg(test)]

use std::time::Duration;

use depesha_core::account::{Credentials, Security, ServerConfig};
use depesha_core::{Error, ErrorKind, imap};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

async fn connect(
    creds: Credentials,
    login: &str,
    data: &str,
    completion: Option<&str>,
) -> depesha_core::Result<imap::Conn> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = ServerConfig::new("127.0.0.1", listener.local_addr().unwrap().port(), Security::Plain);
    let serve = async {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"* OK IMAP ready\r\n").await.unwrap();
        let line = lines.next_line().await.unwrap().unwrap();
        let (tag, command) = line.split_once(' ').unwrap();
        if command == "AUTHENTICATE XOAUTH2" {
            write.write_all(b"+ \r\n").await.unwrap();
            assert!(!lines.next_line().await.unwrap().unwrap().is_empty());
        } else {
            assert!(command.starts_with("LOGIN "));
        }
        write.write_all(format!("{tag} {login}\r\n").as_bytes()).await.unwrap();
        if !login.starts_with("OK") {
            return;
        }
        let line = lines.next_line().await.unwrap().unwrap();
        let (tag, command) = line.split_once(' ').unwrap();
        assert_eq!(command, "CAPABILITY");
        write.write_all(data.as_bytes()).await.unwrap();
        if let Some(reply) = completion {
            write.write_all(format!("{tag} {reply}\r\n").as_bytes()).await.unwrap();
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(imap::connect(&config, &creds), serve)
    })
    .await
    .unwrap();
    result
}

#[tokio::test]
async fn a_temporary_login_refusal_keeps_the_mailbox_retrying() {
    for creds in [Credentials::new("u", "p"), Credentials::oauth("u", "token")] {
        let error = connect(creds, "NO [uNaVaIlAbLe] Backend error", "", None)
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::Network);
        assert!(error.is_transient());
    }
}

#[tokio::test]
async fn a_wrong_password_or_setup_still_waits_for_the_user() {
    for (reply, expected) in [
        ("NO [AUTHENTICATIONFAILED] password unavailable", ErrorKind::Auth),
        ("NO [AUTHENTICATIONFAILED] [UNAVAILABLE] login failed", ErrorKind::Auth),
        ("NO LOGIN failed", ErrorKind::Auth),
        (
            "BAD User is authenticated but not connected.",
            ErrorKind::ImapUnavailable,
        ),
        ("NO [PRIVACYREQUIRED] SSL required", ErrorKind::NoTls),
    ] {
        let error = connect(Credentials::new("u", "p"), reply, "", None)
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind(), expected, "{reply}");
        assert!(!error.is_transient(), "{reply}");
    }
}

const LIST: &str = "* CAPABILITY IMAP4rev1 IDLE AUTH=PLAIN QRESYNC\r\n";

async fn capabilities(data: &str, completion: Option<&str>) -> depesha_core::Result<imap::Conn> {
    connect(Credentials::new("u", "p"), "OK logged in", data, completion).await
}

#[tokio::test]
async fn a_capability_list_needs_the_servers_confirmation() {
    let refused = capabilities(LIST, Some("NO [UNAVAILABLE] Backend error"))
        .await
        .err()
        .unwrap();
    assert_eq!(refused.kind(), ErrorKind::Network);
    assert!(capabilities(LIST, None).await.err().unwrap().link_lost());
    assert!(matches!(
        capabilities("", Some("OK done")).await,
        Err(Error::Protocol(_))
    ));
    let exchange = capabilities("", Some("BAD User is authenticated but not connected."))
        .await
        .err()
        .unwrap();
    assert_eq!(exchange.kind(), ErrorKind::ImapUnavailable);
}

#[tokio::test]
async fn a_confirmed_list_keeps_the_mechanisms_and_extensions() {
    let conn = capabilities(LIST, Some("OK done")).await.unwrap();
    assert_eq!(conn.capabilities, ["IMAP4rev1", "AUTH=PLAIN", "IDLE", "QRESYNC"]);
    assert!(conn.caps.idle && conn.caps.qresync && conn.caps.condstore);
}
