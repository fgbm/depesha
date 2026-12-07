use std::time::Duration;

use depesha_core::open_timing::OpenTiming;
use tokio::time::advance;

#[tokio::test(start_paused = true)]
async fn queue_time_and_retried_fetches_exclude_connect_and_parsing() {
    let timing = OpenTiming::default();
    timing.queued();
    advance(Duration::from_secs(2)).await;
    timing.dequeued();
    advance(Duration::from_secs(5)).await;
    timing
        .scope(async {
            OpenTiming::fetching(async { advance(Duration::from_secs(1)).await }).await;
            advance(Duration::from_secs(5)).await;
            OpenTiming::fetching(async { advance(Duration::from_secs(2)).await }).await;
        })
        .await;
    advance(Duration::from_secs(1)).await;
    let sample = timing.sample();
    assert_eq!(
        (sample.queue_ms, sample.fetch_ms, sample.total_ms),
        (Some(2000), Some(3000), 16000)
    );
    assert_eq!(sample.fetch_attempts, 2);
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_queued_open_or_a_fetch_preserves_elapsed_time() {
    let queued = OpenTiming::default();
    queued.queued();
    advance(Duration::from_secs(2)).await;
    assert_eq!(queued.sample().queue_ms, Some(2000));
    assert_eq!(queued.sample().fetch_ms, None);
    let reading = OpenTiming::default();
    reading
        .scope(async {
            tokio::select! {
                biased;
                () = OpenTiming::fetching(std::future::pending()) => panic!("read completed"),
                () = advance(Duration::from_secs(3)) => {}
            }
        })
        .await;
    assert_eq!(reading.sample().fetch_ms, Some(3000));
    let zero = OpenTiming::default();
    assert_ne!(queued.sample().open_id, zero.sample().open_id);
    assert_eq!(zero.sample().fetch_ms, None);
}

#[tokio::test(start_paused = true)]
async fn overlapping_opens_keep_separate_fetch_times() {
    let a = OpenTiming::default();
    let b = OpenTiming::default();
    let fast = a.scope(OpenTiming::fetching(tokio::time::sleep(Duration::from_secs(2))));
    let slow = b.scope(OpenTiming::fetching(tokio::time::sleep(Duration::from_secs(3))));
    tokio::join!(fast, slow);
    let first = a.sample();
    let second = b.sample();
    assert_ne!(first.open_id, second.open_id);
    assert_eq!(first.fetch_attempts, 1);
    assert_eq!(second.fetch_attempts, 1);
    assert_eq!(second.fetch_ms.unwrap() - first.fetch_ms.unwrap(), 1000);
}
