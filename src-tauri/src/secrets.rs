//! Passwords in the OS keyring: Secret Service on Linux, Keychain, Credential Manager.

use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use depesha_core::ErrorKind;

use crate::error::{CmdError, CmdResult};
use crate::state::lock;
use crate::tr;

const SERVICE: &str = "ru.depesha.mail";

// How long the keyring rests after the first failure in a row, the second, and each one after:
// every read of a locked keyring opens a window of the system.
const RESTS: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(30 * 60),
];

// One for the app: the secrets of all mailboxes lie in one keyring.
static KEYRING: Keyring = Keyring::new();

struct Rest {
    // In a row.
    failures: usize,
    // The last failure and its moment; none once a person asked again.
    last: Option<(SystemTime, CmdError)>,
}

impl Rest {
    const fn new() -> Self {
        Self {
            failures: 0,
            last: None,
        }
    }

    // What a read gets instead of the system's answer, while the rest lasts.
    fn answer(&self, now: SystemTime) -> Option<CmdError> {
        let (at, error) = self.last.as_ref()?;
        let rest = RESTS[self.failures.clamp(1, RESTS.len()) - 1];
        // A clock set back ends the rest too.
        (*at..*at + rest).contains(&now).then(|| error.clone())
    }

    fn begin(&mut self, error: CmdError, now: SystemTime) {
        self.failures += 1;
        self.last = Some((now, error));
    }

    // The failures still count: the next one rests as long as it would have.
    fn lift(&mut self) {
        self.last = None;
    }
}

struct Keyring {
    // Held while the system answers, which takes as long as a person looks at its window.
    turn: tokio::sync::Mutex<()>,
    rest: Mutex<Rest>,
}

impl Keyring {
    const fn new() -> Self {
        Self {
            turn: tokio::sync::Mutex::const_new(()),
            rest: Mutex::new(Rest::new()),
        }
    }

    async fn ask<T: Send + 'static>(
        &'static self,
        system: impl FnOnce() -> CmdResult<T> + Send + 'static,
    ) -> CmdResult<T> {
        let turn = self.turn.lock().await;
        tokio::task::spawn_blocking(move || {
            // Here and not in the caller: one that stops waiting leaves the system's window open.
            let _turn = turn;
            system()
        })
        .await
        .map_err(|e| CmdError::new(ErrorKind::Keyring, e.to_string()))?
    }

    async fn read(
        &'static self,
        clock: impl Fn() -> SystemTime + Send + 'static,
        system: impl FnOnce() -> keyring::Result<String> + Send + 'static,
    ) -> CmdResult<Option<String>> {
        self.ask(move || {
            let resting = lock(&self.rest).answer(clock());
            match resting {
                Some(error) => Err(error),
                None => self.settle(system(), clock()),
            }
        })
        .await
    }

    async fn write(&'static self, system: impl FnOnce() -> CmdResult<()> + Send + 'static) -> CmdResult<()> {
        self.ask(move || {
            system()?;
            *lock(&self.rest) = Rest::new();
            Ok(())
        })
        .await
    }

    fn settle(&self, found: keyring::Result<String>, now: SystemTime) -> CmdResult<Option<String>> {
        let e = match found {
            Ok(secret) => {
                *lock(&self.rest) = Rest::new();
                return Ok(Some(secret));
            }
            // Does not reset the failures: a locked Secret Service tells it without unlocking.
            Err(keyring::Error::NoEntry) => return Ok(None),
            Err(e) => e,
        };
        let fault = fault(&e);
        // Not the words of the system: they may name the entry, and with it the address.
        tracing::warn!(fault = fault.unwrap_or("entry"), "the keyring gave no secret");
        let error = CmdError::new(
            ErrorKind::Keyring,
            tr!("the keyring is unavailable: {e}", "связка ключей недоступна: {e}"),
        );
        if fault.is_some() {
            lock(&self.rest).begin(error.clone(), now);
        }
        Err(error)
    }
}

// A failure of the keyring itself, by its name for the log. None for a fault of the one entry read:
// a rest over it would hold the other mailboxes.
fn fault(e: &keyring::Error) -> Option<&'static str> {
    use keyring::Error as E;
    match e {
        E::NoStorageAccess(_) => Some("no-access"),
        E::PlatformFailure(_) => Some("platform"),
        E::NoDefaultStore => Some("no-store"),
        E::BadStoreFormat(_) => Some("bad-store"),
        _ => None,
    }
}

// A person asks for what needs the keyring: the next read goes to the system.
pub fn lift_rest() {
    lock(&KEYRING.rest).lift();
}

// The failure a read would get now without asking the system.
pub fn resting() -> Option<CmdError> {
    lock(&KEYRING.rest).answer(SystemTime::now())
}

#[cfg(test)]
pub fn fail() {
    lock(&KEYRING.rest).begin(CmdError::new(ErrorKind::Keyring, "locked"), SystemTime::now());
}

// The entry of the mailbox's calendar's own secret, beside the mailbox's: Yandex's app password or
// Google's refresh token of the calendar.
pub fn calendar_key(account_id: &str) -> String {
    format!("{account_id}:calendar")
}

fn entry(account_id: &str) -> CmdResult<keyring::Entry> {
    keyring::Entry::new(SERVICE, account_id)
        .map_err(|e| CmdError::new(ErrorKind::Keyring, tr!("keyring: {e}", "связка ключей: {e}")))
}

// While the keyring rests, the answer is its last failure.
pub async fn get(account_id: &str) -> CmdResult<Option<String>> {
    let id = account_id.to_owned();
    KEYRING
        .read(SystemTime::now, move || {
            keyring::Entry::new(SERVICE, &id)?.get_password()
        })
        .await
}

pub async fn set(account_id: &str, password: String) -> CmdResult<()> {
    let id = account_id.to_owned();
    KEYRING
        .write(move || {
            entry(&id)?.set_password(&password).map_err(|e| {
                CmdError::new(
                    ErrorKind::Keyring,
                    tr!(
                        "could not save the password to the keyring: {e}",
                        "не удалось сохранить пароль в связку ключей: {e}"
                    ),
                )
            })
        })
        .await
}

pub async fn delete(account_id: &str) -> CmdResult<()> {
    let id = account_id.to_owned();
    KEYRING
        .ask(move || match entry(&id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(CmdError::new(ErrorKind::Keyring, e.to_string())),
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;

    const MIN: u64 = 60;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs)
    }

    fn locked() -> keyring::Error {
        keyring::Error::NoStorageAccess("the prompt was dismissed".into())
    }

    // A keyring of its own for each test, and the reads that reached its system.
    struct Desk {
        keyring: &'static Keyring,
        asked: Arc<AtomicUsize>,
    }

    impl Desk {
        fn new() -> Self {
            Self {
                keyring: Box::leak(Box::new(Keyring::new())),
                asked: Arc::default(),
            }
        }

        async fn read(&self, secs: u64, answer: keyring::Result<String>) -> CmdResult<Option<String>> {
            let asked = self.asked.clone();
            let system = move || {
                asked.fetch_add(1, Ordering::Relaxed);
                answer
            };
            self.keyring.read(move || at(secs), system).await
        }

        fn asked(&self) -> usize {
            self.asked.load(Ordering::Relaxed)
        }
    }

    #[tokio::test]
    async fn background_reads_of_a_failing_keyring_reach_it_by_the_schedule() {
        let desk = Desk::new();
        let mut reached = Vec::new();
        for secs in (0..100).map(|n| n * 36) {
            let before = desk.asked();
            let e = desk.read(secs, Err(locked())).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Keyring);
            assert!(e.message.contains("the prompt was dismissed"), "{}", e.message);
            if desk.asked() > before {
                reached.push(secs);
            }
        }
        // Rests of 1, 5 and 30 minutes, each ended by the next read of the 36 s apart.
        assert_eq!(reached, [0, 72, 396, 2196]);
    }

    #[tokio::test]
    async fn a_person_breaks_the_rest_and_the_failures_still_count() {
        let desk = Desk::new();
        assert!(desk.read(0, Err(locked())).await.is_err());
        lock(&desk.keyring.rest).lift();
        assert!(desk.read(1, Err(locked())).await.is_err());
        assert_eq!(desk.asked(), 2, "the person's read went to the system");
        assert!(desk.read(1 + 4 * MIN, Err(locked())).await.is_err());
        assert_eq!(desk.asked(), 2, "the second failure in a row rests for 5 minutes");
        assert!(desk.read(1 + 5 * MIN, Err(locked())).await.is_err());
        assert_eq!(desk.asked(), 3);
    }

    #[tokio::test]
    async fn a_secret_read_or_written_ends_the_rest_and_the_count() {
        let desk = Desk::new();
        assert!(desk.read(0, Err(locked())).await.is_err());
        assert!(desk.read(MIN, Err(locked())).await.is_err());
        let found = desk.read(6 * MIN, Ok("secret".into())).await.unwrap();
        assert_eq!(found.as_deref(), Some("secret"));
        assert!(desk.read(7 * MIN, Err(locked())).await.is_err());
        assert!(desk.read(8 * MIN, Err(locked())).await.is_err());
        assert_eq!(desk.asked(), 5, "after a success the first rest is a minute again");

        desk.keyring.write(|| Ok(())).await.unwrap();
        assert_eq!(
            desk.read(8 * MIN + 1, Ok("new".into())).await.unwrap().as_deref(),
            Some("new")
        );
        let failed = desk.keyring.write(|| Err(CmdError::new(ErrorKind::Keyring, "no")));
        assert!(failed.await.is_err());
        assert!(
            desk.read(8 * MIN + 2, Ok("new".into())).await.is_ok(),
            "a failed write is no rest for reads"
        );
    }

    #[tokio::test]
    async fn no_entry_is_an_answer() {
        let desk = Desk::new();
        for n in 0..3 {
            assert!(desk.read(n, Err(keyring::Error::NoEntry)).await.unwrap().is_none());
        }
        assert_eq!(desk.asked(), 3, "no rest after it");
        assert!(desk.read(3, Err(locked())).await.is_err());
        assert!(
            desk.read(3 + MIN, Err(keyring::Error::NoEntry))
                .await
                .unwrap()
                .is_none()
        );
        assert!(desk.read(3 + MIN, Err(locked())).await.is_err());
        assert!(desk.read(3 + 3 * MIN, Err(locked())).await.is_err());
        assert_eq!(desk.asked(), 6, "and the failures before it still count");
    }

    #[tokio::test]
    async fn a_damaged_entry_does_not_hold_the_other_mailboxes() {
        let desk = Desk::new();
        let damaged = desk.read(0, Err(keyring::Error::BadEncoding(vec![0xff]))).await;
        assert_eq!(damaged.unwrap_err().kind, ErrorKind::Keyring);
        assert!(desk.read(0, Ok("secret".into())).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_clock_set_back_ends_the_rest() {
        let desk = Desk::new();
        assert!(desk.read(MIN, Err(locked())).await.is_err());
        assert!(desk.read(0, Ok("secret".into())).await.is_ok());
    }

    // Answers once told to, as the system does with its window open.
    fn window(
        asked: &Arc<AtomicUsize>,
    ) -> (
        mpsc::Sender<()>,
        impl FnOnce() -> keyring::Result<String> + Send + use<>,
    ) {
        let (close, closed) = mpsc::channel();
        let asked = asked.clone();
        let system = move || {
            asked.fetch_add(1, Ordering::Relaxed);
            closed.recv_timeout(Duration::from_secs(10)).unwrap();
            Err(locked())
        };
        (close, system)
    }

    #[tokio::test]
    async fn two_reads_at_once_open_one_window() {
        let desk = Desk::new();
        let (close, system) = window(&desk.asked);
        let (first, second, ()) = tokio::join!(
            desk.keyring.read(|| at(0), system),
            desk.read(0, Err(locked())),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!(desk.asked(), 1, "the second read waits for the answer to the first");
                close.send(()).unwrap();
            }
        );
        assert_eq!(first.unwrap_err().message, second.unwrap_err().message);
        assert_eq!(desk.asked(), 1);
    }

    #[tokio::test]
    async fn a_read_nobody_waits_for_any_more_still_holds_its_turn() {
        let desk = Desk::new();
        let (close, system) = window(&desk.asked);
        tokio::select! {
            _ = desk.keyring.read(|| at(0), system) => panic!("the window is still open"),
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
        let (second, ()) = tokio::join!(desk.read(0, Err(locked())), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            close.send(()).unwrap();
        });
        assert!(second.is_err());
        assert_eq!(desk.asked(), 1);
    }

    #[test]
    fn the_log_gets_a_line_for_a_failure_without_the_words_of_the_system() {
        let keyring = Keyring::new();
        let words = "no item ivan@example.org:calendar";
        let log = crate::log_sink::logged(|| {
            assert!(
                keyring
                    .settle(Err(keyring::Error::NoStorageAccess(words.into())), at(0))
                    .is_err()
            );
            assert!(keyring.settle(Err(keyring::Error::NoEntry), at(0)).is_ok());
            assert!(keyring.settle(Ok("PRIVATE-SECRET".into()), at(0)).is_ok());
        });
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(log.contains("WARN") && log.contains("no-access"), "{log}");
        assert!(!log.contains("ivan") && !log.contains("PRIVATE-SECRET"), "{log}");
    }
}
