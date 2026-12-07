use std::time::{Duration, Instant};

use depesha_core::idle_pace::{IdlePace, Tuning};
use depesha_core::mail;
use tokio::sync::mpsc;

use super::{Fixture, WireReply, store_with, sync};

#[tokio::test]
async fn polls_deliver_arrivals_on_the_operations_session_after_the_listener_dies() {
    let fixture = Fixture::new("", &[("INBOX", 0)]).await;
    let store = store_with(&["INBOX"]);
    let mut ops = fixture.connect().await;
    let listener = fixture.connect().await;
    let mut pace = IdlePace::with(Tuning {
        poll_after: 1,
        ..Tuning::default()
    });
    fixture.server.lock().unwrap().select_reply = Some(WireReply::Cut(""));
    let dropped = mail::wait_for_changes(
        mail::Conn::Imap(listener),
        &store,
        "a",
        Duration::from_secs(120),
        &mut pace,
        Instant::now(),
    )
    .await
    .err()
    .expect("scripted close");
    assert!(dropped.dropped.unwrap().to_poll);
    fixture.commands();

    fixture.with("INBOX", |folder| folder.add(&[]));
    let (ticks, mut checks) = mpsc::unbounded_channel();
    let poller = tokio::spawn(async move {
        mail::poll_inbox(&mut pace, Duration::from_millis(5), || ticks.send(()).is_ok()).await;
        pace
    });
    let mut added = Vec::new();
    while checks.recv().await.is_some() {
        added.push(sync(&mut ops, &store, "INBOX").await.added);
        if added.len() == 1 {
            fixture.with("INBOX", |folder| folder.add(&[]));
        }
    }
    let expected: Vec<_> = (0..=15).map(|round| usize::from(round < 2)).collect();
    assert_eq!(added, expected);
    let mut uids = store.known_uids("a", "INBOX").unwrap();
    uids.sort_unstable();
    assert_eq!(uids, [1, 2]);
    assert!(
        !fixture
            .commands()
            .iter()
            .any(|cmd| cmd.starts_with("LOGIN") || cmd == "IDLE")
    );
    let mut pace = poller.await.unwrap();
    assert!(!pace.polling());
    pace.probe_connect_failed();
    assert!(pace.polling());
}

#[tokio::test(start_paused = true)]
async fn pausing_the_mailbox_stops_polling_before_the_probe() {
    use std::cell::Cell;

    let mut pace = IdlePace::with(Tuning {
        poll_after: 1,
        ..Tuning::default()
    });
    pace.dropped(&depesha_core::idle_pace::DropInfo {
        cause: depesha_core::idle_pace::DropCause::Eof,
        since_wait: Duration::ZERO,
        since_connect: Duration::ZERO,
        renew: Some(pace.renew()),
        worked: true,
    });
    let checks = Cell::new(0_u32);
    let began = tokio::time::Instant::now();
    let period = Duration::from_secs(120);
    mail::poll_inbox(&mut pace, period, || {
        assert_eq!(began.elapsed(), period * checks.get());
        checks.set(checks.get() + 1);
        checks.get() == 1
    })
    .await;
    assert_eq!(checks.get(), 2);
    assert!(pace.polling());
}
