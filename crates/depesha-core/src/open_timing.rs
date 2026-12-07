use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::lock::lock;
use crate::{ErrorKind, mailbox_tag};

// Only the command and its queued body read share a measurement. Other work on the same connection runs outside its scope.
tokio::task_local! { static OPEN: OpenTiming; }
static NEXT_OPEN: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Default)]
struct Stages {
    account: Option<String>,
    queued_at: Option<Instant>,
    queue: Option<Duration>,
    fetch: Duration,
    fetch_attempts: u32,
    source: Option<&'static str>,
    bytes: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct OpenTiming {
    open_id: u64,
    started: Instant,
    stages: Arc<Mutex<Stages>>,
}

impl Default for OpenTiming {
    fn default() -> Self {
        Self {
            open_id: NEXT_OPEN.fetch_add(1, Ordering::Relaxed),
            started: Instant::now(),
            stages: Arc::default(),
        }
    }
}

#[derive(Debug)]
pub struct Sample {
    pub open_id: u64,
    pub total_ms: u64,
    pub queue_ms: Option<u64>,
    pub fetch_ms: Option<u64>,
    pub fetch_attempts: u32,
}

fn millis(time: Duration) -> u64 {
    time.as_millis().try_into().unwrap_or(u64::MAX)
}

impl OpenTiming {
    pub async fn scope<T>(&self, work: impl Future<Output = T>) -> T {
        OPEN.scope(self.clone(), work).await
    }

    pub fn current() -> Option<Self> {
        OPEN.try_with(Clone::clone).ok()
    }

    pub fn account(&self, id: &str) {
        lock(&self.stages).account = Some(mailbox_tag(id));
    }

    pub fn queued(&self) {
        let mut stages = lock(&self.stages);
        stages.source = Some("network");
        stages.queued_at = Some(Instant::now());
    }

    pub fn dequeued(&self) {
        let mut stages = lock(&self.stages);
        stages.queue = stages.queued_at.take().map(|start| start.elapsed());
    }

    pub fn cached(bytes: usize) {
        if let Some(timing) = Self::current() {
            let mut stages = lock(&timing.stages);
            stages.source = Some("cache");
            stages.bytes = Some(bytes);
        }
    }

    pub fn received(&self, bytes: usize) {
        lock(&self.stages).bytes = Some(bytes);
    }

    pub async fn fetching<T>(read: impl Future<Output = T>) -> T {
        let _fetch = Self::current().map(|timing| {
            lock(&timing.stages).fetch_attempts += 1;
            Fetch {
                timing,
                start: Instant::now(),
            }
        });
        read.await
    }

    pub fn sample(&self) -> Sample {
        let stages = lock(&self.stages);
        Sample {
            open_id: self.open_id,
            total_ms: millis(self.started.elapsed()),
            queue_ms: stages
                .queue
                .or_else(|| stages.queued_at.map(|start| start.elapsed()))
                .map(millis),
            fetch_ms: (stages.fetch_attempts > 0).then(|| millis(stages.fetch)),
            fetch_attempts: stages.fetch_attempts,
        }
    }

    pub fn finish(&self, error: Option<ErrorKind>) {
        let sample = self.sample();
        let stages = lock(&self.stages);
        tracing::debug!(
            open = sample.open_id,
            account = stages.account.as_deref(),
            source = stages.source,
            outcome = error.map_or("ok", ErrorKind::as_str),
            queue_ms = sample.queue_ms,
            fetch_ms = sample.fetch_ms,
            total_ms = sample.total_ms,
            fetch_attempts = sample.fetch_attempts,
            bytes = stages.bytes,
            "message open"
        );
    }
}

struct Fetch {
    timing: OpenTiming,
    start: Instant,
}

impl Drop for Fetch {
    fn drop(&mut self) {
        lock(&self.timing.stages).fetch += self.start.elapsed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_sink::logged;

    #[test]
    fn one_redacted_summary_per_open_including_errors() {
        let account = "private@example.test";
        for (error, outcome) in [
            (None, "ok"),
            (Some(ErrorKind::Network), "network"),
            (Some(ErrorKind::Cancelled), "cancelled"),
        ] {
            let timing = OpenTiming::default();
            timing.account(account);
            let log = logged(|| timing.finish(error));
            assert_eq!(log.lines().count(), 1);
            assert!(log.contains(&format!(r#"outcome="{outcome}""#)));
            assert!(log.contains(&mailbox_tag(account)));
            assert!(!log.contains(account));
            assert!(!log.contains("fetch_ms="));
        }
    }
}
