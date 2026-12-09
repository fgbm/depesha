//! The pace of the inbox subscription (IMAP IDLE): how often to renew it and how long to
//! wait before reconnecting. RFC 2177 asks for a renewal at least every 29 minutes, but a
//! proxy, a firewall or a corporate server may cut a connection far sooner (a reported
//! Exchange 2019 does it every ~20 seconds). A cut shows up as a dropped connection, never
//! as a timeout of ours: the silence watchdog stands down during IDLE.
//!
//! Two kinds of cut look alike and need opposite answers. A cut of an *idle* link comes N
//! seconds after the client last wrote: renewing IDLE (DONE and the new IDLE are traffic)
//! inside N keeps the link. A cut by the connection's *age* comes N seconds after the
//! connect whatever is written: renewing does nothing, and a short renewal only burns
//! traffic. The pace learns the first kind from two drops in a row at the same mark after
//! the last write, tells the second by a drop at the same age of the connection under a
//! different renewal, and for that one only backs the reconnects off.

use std::fmt;
use std::time::Duration;

use crate::Error;
use crate::imap::IDLE_RENEW;

/// Why a connection broke, as far as the error says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropCause {
    /// The server said `* BYE` (with this text) before it closed.
    Bye(String),
    /// The server closed the connection (FIN).
    Eof,
    /// The connection was reset or the pipe broke (RST).
    Reset,
    /// Something timed out: the network changed, a VPN fell, TCP keepalive gave up.
    TimedOut,
    Other,
}

impl DropCause {
    pub fn of(e: &Error) -> Self {
        use async_imap::error::Error as I;
        use std::io::ErrorKind as K;
        let io = |e: &std::io::Error| match e.kind() {
            K::UnexpectedEof => Self::Eof,
            K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe => Self::Reset,
            K::TimedOut => Self::TimedOut,
            _ => Self::Other,
        };
        match e {
            Error::Bye(text) => Self::Bye(text.clone()),
            Error::Closed | Error::Imap(I::ConnectionLost) => Self::Eof,
            Error::Io(e) | Error::Imap(I::Io(e)) => io(e),
            Error::Timeout(_) => Self::TimedOut,
            _ => Self::Other,
        }
    }

    /// Whether the other side closed the connection, as against a timeout or a local fault.
    pub fn by_peer(&self) -> bool {
        matches!(self, Self::Bye(_) | Self::Eof | Self::Reset)
    }

    /// The cause without the server's words, for a log line: `Bye` keeps the fact, not the text.
    pub const fn tag(&self) -> &'static str {
        match self {
            Self::Bye(_) => "bye",
            Self::Eof => "eof",
            Self::Reset => "reset",
            Self::TimedOut => "timeout",
            Self::Other => "error",
        }
    }
}

impl fmt::Display for DropCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bye(text) => write!(f, "BYE {text:?}"),
            Self::Eof => f.write_str("EOF"),
            Self::Reset => f.write_str("reset"),
            Self::TimedOut => f.write_str("timeout"),
            Self::Other => f.write_str("error"),
        }
    }
}

/// A connection that broke: how, when, and under which renewal.
#[derive(Debug, Clone)]
pub struct DropInfo {
    pub cause: DropCause,
    /// Since the last thing the client wrote (the start of the IDLE that failed).
    pub since_wait: Duration,
    pub since_connect: Duration,
    /// The renewal this IDLE was held under; `None` when the transport takes none (EWS).
    pub renew: Option<Duration>,
    /// The connection did its work before it broke: an IDLE started on it. A break then is
    /// the server's limit, and the reconnect does not wait longer for it.
    pub worked: bool,
}

/// How often INBOX is checked on a server without IDLE, and while IDLE keeps breaking; the "Server" section shows it.
pub const POLL_WITHOUT_IDLE: Duration = Duration::from_secs(120);

/// The numbers the pace works by; tests shrink them to seconds.
#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    /// The longest renewal, and the first one.
    pub max: Duration,
    /// The shortest renewal: below this IDLE would turn into polling.
    pub floor: Duration,
    /// A drop sooner than this after the last write is not a cut of an idle link.
    pub too_soon: Duration,
    /// A connection that lived this long counts as healthy and ends a series of drops.
    pub healthy: Duration,
    /// The first pause after a drop; doubles while drops follow each other.
    pub pause: Duration,
    pub pause_max: Duration,
    /// Renewals that went through before a learned renewal is tried longer again.
    pub probe_after: u32,
    /// Drops in a row, none of them after a renewal that went through or an IDLE that lasted
    /// `poll_every`, before the inbox is polled instead of held with IDLE.
    pub poll_after: u32,
    /// Polls before IDLE is tried again.
    pub poll_rounds: u32,
    /// One poll interval; an IDLE session that lasted this long is no reason to poll.
    pub poll_every: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            max: IDLE_RENEW,
            floor: Duration::from_secs(10),
            too_soon: Duration::from_secs(10),
            healthy: Duration::from_secs(5 * 60),
            pause: Duration::from_secs(5),
            pause_max: Duration::from_secs(120),
            probe_after: 20,
            poll_after: 6,
            poll_rounds: 15,
            poll_every: POLL_WITHOUT_IDLE,
        }
    }
}

#[derive(Debug, Default)]
enum PollProbe {
    #[default]
    Inactive,
    Pending,
    StartedAtAge(Duration),
}

#[derive(Debug)]
pub struct IdlePace {
    tune: Tuning,
    renew: Duration,
    /// Drops in a row without a healthy connection between them (for the log).
    drops: u32,
    /// Connections in a row that broke before they did any work (for the pause).
    failed: u32,
    survived: u32,
    /// The next connection should be synced at once: letters came in while there was none.
    resync: bool,
    /// The renewal was just made longer to try it: a drop before the next good wait is
    /// the price of the try, not news.
    probing: bool,
    /// The previous drop that taught: (since the last write, since the connect).
    mark: Option<(Duration, Duration)>,
    /// The age at which the connection is cut whatever is written, once told.
    lifetime: Option<Duration>,
    /// Drops in a row that came before any renewal went through or an IDLE lasted
    /// `poll_every`: the link does not hold an IDLE, and neither a shorter renewal nor a
    /// longer pause mended it.
    quick: u32,
    short_closes: u32,
    /// The inbox is polled, not held with IDLE.
    polling: bool,
    poll_count: u32,
    /// IDLE was just tried again after the polls: the connection that carried them is old,
    /// and its age says nothing about whether this IDLE holds.
    poll_probe: PollProbe,
    /// The switch to polling was told in the log, and nothing has held since.
    poll_told: bool,
    /// Closes in a row at our own renewal under a shortened one: no renewal and no other
    /// drop between them.
    renewal_cuts: u32,
    /// The shortening did not help: nothing is shortened until a healthy connection.
    no_shorten: bool,
}

/// What to do after a drop.
#[derive(Debug, PartialEq, Eq)]
pub struct Dropped {
    pub pause: Duration,
    /// Drops in a row, this one included.
    pub drops: u32,
    /// Whether this drop is worth a line in the log: every power of two of a series, and
    /// the one that found the cut by age, so a link that breaks all day does not fill it.
    pub log: bool,
    /// The drop came on a longer renewal tried on purpose: logged quietly, not counted in the series.
    pub probe: bool,
    pub shortened: Option<Duration>,
    /// This drop showed that the cut comes by the age of the connection: set once per series.
    pub by_age: bool,
    /// The drop came when our own renewal fell due: the server closed the link instead of
    /// taking the new IDLE. Under the longest renewal it is not a cut of an idle link and is
    /// not counted in the series; under a shortened one it is counted when the server closed.
    pub at_renewal: bool,
    /// This drop turned the inbox over to polling; set once until an IDLE holds again.
    pub to_poll: bool,
    /// A shortened renewal died at its own renewal: the renewal is back to the longest, and
    /// it is not shortened again until a connection lives `healthy`.
    pub restored: bool,
}

/// Two marks are the same moment if they differ by less than a twentieth (and 2 s).
///
/// The tolerance is narrow because random breaks in the 10–300 s range fall on the same mark
/// under a wide one, and the pace then reads scatter as a rule. The 2 s cover the spread of
/// the SELECT that precedes an IDLE, of starting it, and of the connect.
fn near(a: Duration, b: Duration) -> bool {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    hi - lo <= (hi / 20).max(Duration::from_secs(2))
}

impl IdlePace {
    pub fn new() -> Self {
        Self::with(Tuning::default())
    }

    pub fn with(tune: Tuning) -> Self {
        Self {
            renew: tune.max,
            tune,
            drops: 0,
            failed: 0,
            survived: 0,
            resync: false,
            probing: false,
            mark: None,
            lifetime: None,
            quick: 0,
            short_closes: 0,
            polling: false,
            poll_count: 0,
            poll_probe: PollProbe::Inactive,
            poll_told: false,
            renewal_cuts: 0,
            no_shorten: false,
        }
    }

    /// How long to hold one IDLE before renewing it.
    pub fn renew(&self) -> Duration {
        self.renew
    }

    /// The connection broke since the last time this was asked: it has to be synced anew,
    /// for what came in during the pause. Asked once per connection, on its first wait.
    pub fn take_resync(&mut self) -> bool {
        std::mem::take(&mut self.resync)
    }

    /// A wait went through on the current connection since the last drop.
    pub fn worked_since_drop(&self) -> bool {
        self.survived > 0
    }

    /// The inbox is polled now: wait a poll interval instead of idling.
    pub fn polling(&self) -> bool {
        self.polling
    }

    /// After enough polls IDLE is tried again; one more quick drop then sends the inbox
    /// back to polling.
    pub fn polled(&mut self) {
        self.poll_count += 1;
        if self.poll_count >= self.tune.poll_rounds {
            self.poll_count = 0;
            self.polling = false;
            self.poll_probe = PollProbe::Pending;
            self.quick = self.tune.poll_after.saturating_sub(1);
        }
    }

    /// A failed connection for the post-poll IDLE probe resumes the polling cycle.
    pub fn probe_connect_failed(&mut self) {
        if !matches!(std::mem::take(&mut self.poll_probe), PollProbe::Inactive) {
            self.polling = true;
        }
    }

    /// A renewal went through with the connection alive.
    pub fn renewed(&mut self) {
        self.short_closes = 0;
        self.probing = false;
        self.quick = 0;
        self.poll_probe = PollProbe::Inactive;
        self.poll_told = false;
        self.renewal_cuts = 0;
        self.survived += 1;
        if self.survived >= self.tune.probe_after && self.renew < self.tune.max {
            self.survived = 0;
            self.renew = (self.renew * 2).min(self.tune.max);
            self.probing = true;
        }
    }

    pub(crate) fn start_imap_wait(&mut self, since_connect: Duration) {
        if matches!(self.poll_probe, PollProbe::Pending) {
            self.poll_probe = PollProbe::StartedAtAge(since_connect);
        }
    }

    pub(crate) fn notified(&mut self, since_connect: Duration) {
        if self.stable_session(Duration::ZERO, since_connect) {
            self.renewed();
        }
    }

    pub fn dropped(&mut self, info: &DropInfo) -> Dropped {
        self.survived = 0;
        self.resync = true;
        // An IDLE that lasted a poll interval told of new mail as soon as a poll would have,
        // for the same one reconnect.
        let held =
            info.renew.is_some() && self.session_age(info.since_wait, info.since_connect) >= self.tune.poll_every;
        // Healthy by the age it had before this wait began: a wait that was cut at its own
        // 600th second proves nothing about the connection before it. Nor does the age of a
        // connection that spent the polls: the first IDLE after them is judged on its own.
        let after_poll = !matches!(std::mem::take(&mut self.poll_probe), PollProbe::Inactive);
        if !after_poll && info.since_connect.saturating_sub(info.since_wait) >= self.tune.healthy {
            self.drops = 0;
            self.quick = 0;
            self.mark = None;
            self.lifetime = None;
            self.renewal_cuts = 0;
            self.no_shorten = false;
        }
        if held {
            self.quick = 0;
            self.poll_told = false;
        }
        let probe = self.probing;
        let mut drop = match info.renew.filter(|renew| info.since_wait >= *renew) {
            Some(renew) => self.at_renewal(info, renew),
            None => self.before_renewal(info, held),
        };
        let expected = (drop.at_renewal && info.renew == Some(self.tune.max))
            || self.lifetime.is_some_and(|age| near(info.since_connect, age));
        let short_close = !expected && !held && !probe && info.renew.is_some() && info.cause.by_peer();
        if held || expected {
            self.short_closes = 0;
        } else if short_close {
            self.short_closes = self.short_closes.saturating_add(1);
        }
        let exhausted = !drop.at_renewal && self.quick >= self.tune.poll_after;
        // Scattered closes can keep a shorter renewal looking possible without ever finding one.
        let scattered = short_close && (after_poll || self.short_closes >= self.tune.poll_after.saturating_mul(2));
        if !self.polling && (exhausted || scattered) {
            self.polling = true;
            self.poll_count = 0;
            drop.to_poll = !std::mem::replace(&mut self.poll_told, true);
        }
        drop
    }

    fn session_age(&self, since_wait: Duration, since_connect: Duration) -> Duration {
        match self.poll_probe {
            PollProbe::Inactive => since_connect,
            PollProbe::Pending => since_wait,
            PollProbe::StartedAtAge(start) => since_connect.saturating_sub(start),
        }
    }

    fn stable_session(&self, since_wait: Duration, since_connect: Duration) -> bool {
        self.session_age(since_wait, since_connect) >= self.tune.healthy
    }

    fn before_renewal(&mut self, info: &DropInfo, held: bool) -> Dropped {
        let probe = std::mem::take(&mut self.probing);
        self.renewal_cuts = 0;
        if !probe {
            self.drops += 1;
        }
        self.failed = if info.worked { 0 } else { self.failed + 1 };
        let mut shortened = None;
        let mut by_age = false;
        if let Some(renew) = info.renew.filter(|_| info.cause.by_peer()) {
            let now = (info.since_wait, info.since_connect);
            match (self.lifetime, self.mark) {
                (Some(age), _) if near(info.since_connect, age) => {}
                (_, Some((wait, age))) if near(info.since_connect, age) && !near(info.since_wait, wait) => {
                    // The same age under another renewal: the age cuts, not the idleness.
                    // The shortening it was misled into is taken back.
                    self.lifetime = Some(info.since_connect);
                    self.renew = self.tune.max;
                    by_age = true;
                }
                (_, Some((wait, _))) if near(info.since_wait, wait) && info.since_wait < renew => {
                    if info.since_wait >= self.tune.too_soon && !self.no_shorten {
                        self.renew = (info.since_wait * 2 / 3).max(self.tune.floor);
                        shortened = Some(self.renew);
                    }
                    self.lifetime = None;
                }
                _ => self.lifetime = None,
            }
            self.mark = Some(now);
        }
        // A cut by the age of the connection is the server's way and does not wear the link out.
        let aged = by_age || self.lifetime.is_some_and(|age| near(info.since_connect, age));
        if !held && !probe && !aged && info.cause.by_peer() && info.since_wait < self.tune.healthy {
            // A cut that a shorter renewal can still mend is the pace's to learn from; only
            // the ones it cannot mend wear the link out.
            let unmendable = self.no_shorten
                || info.renew.is_none()
                || info.since_wait < self.tune.too_soon
                || self.renew <= self.tune.floor;
            self.quick = if unmendable { self.quick + 1 } else { 0 };
        }
        // Connections that broke before doing any work push the next try away, and so do
        // drops that come one after another with no renewal between them.
        let pause = self
            .tune
            .pause
            .saturating_mul(1 << self.failed.saturating_sub(1).max(self.quick.saturating_sub(2)).min(5))
            .min(self.tune.pause_max);
        Dropped {
            pause,
            drops: self.drops,
            log: !probe && (self.drops.is_power_of_two() || by_age),
            probe,
            shortened,
            by_age,
            at_renewal: false,
            to_poll: false,
            restored: false,
        }
    }

    // The server closed the link as our renewal fell due. Under the longest renewal that is
    // its own way (Gmail does it instead of taking a new IDLE), not a cut of an idle link,
    // and the series stays as it was. Under a shortened one a close means the shortening
    // mends nothing: the connection is cut by something else and the shorter renewal only
    // burns traffic on every reconnect. Two such closes in a row take the longest renewal
    // back. Only a close teaches: a link that dies unnoticed surfaces as a timeout of ours
    // once the renewal is due plus its own wait, which says nothing about the server.
    fn at_renewal(&mut self, info: &DropInfo, renew: Duration) -> Dropped {
        self.probing = false;
        if renew >= self.tune.max || !info.cause.by_peer() {
            return Dropped {
                pause: self.tune.pause,
                drops: self.drops,
                log: false,
                probe: false,
                shortened: None,
                by_age: false,
                at_renewal: true,
                to_poll: false,
                restored: false,
            };
        }
        self.drops += 1;
        self.renewal_cuts += 1;
        let restored = self.renewal_cuts >= 2;
        if restored {
            self.renew = self.tune.max;
            self.no_shorten = true;
            self.mark = None;
            self.lifetime = None;
            self.renewal_cuts = 0;
        }
        Dropped {
            pause: self.tune.pause,
            drops: self.drops,
            log: self.drops.is_power_of_two() || restored,
            probe: false,
            shortened: None,
            by_age: false,
            at_renewal: true,
            to_poll: false,
            restored,
        }
    }
}

impl Default for IdlePace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// What a server that cuts a link after `after` seconds of the client's silence does:
    /// the first wait on a connection is held for the renewal, and it is cut if the renewal
    /// is longer.
    fn idle_cut(after: u64, pace: &IdlePace) -> Option<DropInfo> {
        (pace.renew() > s(after)).then(|| DropInfo {
            cause: DropCause::Eof,
            since_wait: s(after),
            since_connect: s(after),
            renew: Some(pace.renew()),
            worked: true,
        })
    }

    /// A server that cuts the connection `age` seconds after the connect, whatever is
    /// written: the wait that is on at that moment began at the last multiple of the renewal.
    fn age_cut(age: u64, pace: &IdlePace) -> DropInfo {
        let renew = pace.renew().as_secs();
        DropInfo {
            cause: DropCause::Eof,
            since_wait: s(if age < renew { age } else { age % renew }),
            since_connect: s(age),
            renew: Some(pace.renew()),
            worked: true,
        }
    }

    fn drop_of(cause: DropCause, wait: u64, connect: u64, pace: &IdlePace) -> DropInfo {
        DropInfo {
            cause,
            since_wait: s(wait),
            since_connect: s(connect),
            renew: Some(pace.renew()),
            worked: false,
        }
    }

    #[test]
    fn a_fresh_pace_renews_inside_the_rfc_limit() {
        assert!(IdlePace::new().renew() <= s(29 * 60));
    }

    #[test]
    fn a_link_cut_after_twenty_seconds_of_silence_gets_a_renewal_that_holds_it() {
        let mut p = IdlePace::new();
        let first = p.dropped(&idle_cut(20, &p).unwrap());
        assert_eq!(first.shortened, None, "one drop is no proof");
        assert_eq!(p.renew(), IDLE_RENEW);
        let second = p.dropped(&idle_cut(20, &p).unwrap());
        assert!(second.shortened.is_some());
        assert!(p.renew() < s(20) && p.renew() >= s(10), "{:?}", p.renew());
        assert!(idle_cut(20, &p).is_none(), "the link now survives");
    }

    #[test]
    fn a_link_cut_by_the_age_of_the_connection_keeps_the_long_renewal_and_logs_rarely() {
        let mut p = IdlePace::new();
        let drops: Vec<_> = (0..12)
            .map(|_| {
                let info = age_cut(15, &p);
                p.dropped(&info)
            })
            .collect();
        assert_eq!(drops.iter().filter(|d| d.by_age).count(), 1, "told once: {drops:?}");
        let logged: Vec<_> = drops.iter().filter(|d| d.log).map(|d| d.drops).collect();
        let told_at = drops.iter().find(|d| d.by_age).unwrap().drops;
        assert!(
            logged.iter().all(|n| n.is_power_of_two() || *n == told_at),
            "{logged:?}"
        );
        assert_eq!(p.renew(), IDLE_RENEW, "the renewal does not stick at the floor");
        assert!(!p.polling());
        assert!(
            drops.iter().all(|d| d.pause == s(5)),
            "a connection that worked is cut by the server, not failing: {drops:?}"
        );
    }

    #[test]
    fn a_probe_after_a_learned_cut_does_not_push_the_reconnect_away() {
        let mut p = IdlePace::new();
        p.dropped(&idle_cut(20, &p).unwrap());
        p.dropped(&idle_cut(20, &p).unwrap());
        let held = p.renew();
        for _ in 0..p.tune.probe_after {
            p.renewed();
        }
        assert!(p.renew() > held, "the probe tries a longer renewal");
        for _ in 0..4 {
            let d = p.dropped(&idle_cut(20, &p).expect("the long renewal is cut again"));
            assert_eq!(d.pause, s(5));
            for _ in 0..p.tune.probe_after {
                p.renewed();
            }
        }
    }

    #[test]
    fn drops_on_a_probe_are_not_news() {
        let mut p = IdlePace::new();
        let first: Vec<_> = (0..2).map(|_| p.dropped(&idle_cut(20, &p).unwrap())).collect();
        assert!(
            first.iter().all(|d| d.log && !d.probe),
            "the series that taught is told"
        );
        for _ in 0..4 {
            for _ in 0..p.tune.probe_after {
                p.renewed();
            }
            let d = p.dropped(&idle_cut(20, &p).expect("the longer renewal is cut again"));
            assert!(d.probe && !d.log, "{d:?}");
        }
    }

    #[test]
    fn a_connection_that_breaks_at_once_pushes_the_reconnect_away_up_to_the_limit() {
        let mut p = IdlePace::new();
        let pauses: Vec<_> = (0..9)
            .map(|_| p.dropped(&drop_of(DropCause::Eof, 0, 0, &p)).pause)
            .collect();
        assert_eq!(pauses[8], s(120));
        let worked = DropInfo {
            worked: true,
            ..drop_of(DropCause::Eof, 20, 20, &p)
        };
        assert_eq!(
            p.dropped(&worked).pause,
            s(5),
            "the first connection that worked ends it"
        );
    }

    #[test]
    fn a_wait_cut_at_its_own_tenth_minute_does_not_make_the_connection_healthy() {
        let mut p = IdlePace::new();
        p.dropped(&drop_of(DropCause::Eof, 600, 600, &p));
        p.dropped(&drop_of(DropCause::Eof, 600, 600, &p));
        assert!(p.renew() < s(600), "{:?}", p.renew());
    }

    #[test]
    fn after_a_drop_the_next_connection_is_synced_once() {
        let mut p = IdlePace::new();
        assert!(!p.take_resync());
        p.dropped(&drop_of(DropCause::Eof, 20, 20, &p));
        assert!(p.take_resync());
        assert!(!p.take_resync());
    }

    #[test]
    fn a_timeout_teaches_nothing() {
        let mut p = IdlePace::new();
        p.dropped(&drop_of(DropCause::TimedOut, 330, 330, &p));
        assert_eq!(p.renew(), IDLE_RENEW);
        for _ in 0..3 {
            p.dropped(&drop_of(DropCause::TimedOut, 20, 20, &p));
        }
        assert_eq!(p.renew(), IDLE_RENEW);
    }

    #[test]
    fn a_bye_and_a_reset_teach_like_a_close() {
        for cause in [DropCause::Bye("Idle timeout".into()), DropCause::Reset] {
            let mut p = IdlePace::new();
            p.dropped(&drop_of(cause.clone(), 20, 20, &p));
            p.dropped(&drop_of(cause, 20, 20, &p));
            assert!(p.renew() < s(20));
        }
    }

    #[test]
    fn a_cut_without_a_renewal_to_shorten_changes_nothing() {
        let mut p = IdlePace::new();
        for _ in 0..3 {
            let info = DropInfo {
                renew: None,
                ..drop_of(DropCause::Eof, 20, 20, &p)
            };
            p.dropped(&info);
        }
        assert_eq!(p.renew(), IDLE_RENEW);
    }

    #[test]
    fn drops_in_a_row_back_the_pause_off() {
        let mut p = IdlePace::new();
        let pauses: Vec<_> = (0..9)
            .map(|_| p.dropped(&drop_of(DropCause::Eof, 1, 1, &p)).pause)
            .collect();
        assert_eq!(&pauses[..3], [s(5), s(10), s(20)]);
        assert_eq!(pauses[8], s(120));
        assert_eq!(p.renew(), IDLE_RENEW, "an instant drop says nothing about idle time");
    }

    #[test]
    fn only_a_connection_that_lived_long_ends_the_series() {
        let mut p = IdlePace::new();
        p.dropped(&drop_of(DropCause::Eof, 1, 1, &p));
        // A renewal that went through is no proof the link is well: it may be cut by its age.
        p.renewed();
        assert_eq!(p.dropped(&drop_of(DropCause::Eof, 1, 1, &p)).drops, 2);
        let lived = DropInfo {
            worked: true,
            ..drop_of(DropCause::Eof, 30, 20 * 60, &p)
        };
        let d = p.dropped(&lived);
        assert_eq!((d.drops, d.pause), (1, s(5)));
    }

    #[test]
    fn the_renewal_is_never_shorter_than_the_floor() {
        let mut p = IdlePace::new();
        p.dropped(&drop_of(DropCause::Eof, 12, 12, &p));
        p.dropped(&drop_of(DropCause::Eof, 12, 12, &p));
        assert_eq!(p.renew(), s(10));
    }

    #[test]
    fn a_long_run_without_cuts_tries_a_longer_renewal() {
        let mut p = IdlePace::new();
        p.dropped(&drop_of(DropCause::Eof, 30, 30, &p));
        p.dropped(&drop_of(DropCause::Eof, 30, 30, &p));
        let short = p.renew();
        for _ in 0..p.tune.probe_after {
            p.renewed();
        }
        assert_eq!(p.renew(), short * 2);
    }

    /// A transport with no renewal to shorten (Exchange's stream) cut `wait` seconds in.
    fn stream_cut(wait: u64) -> DropInfo {
        DropInfo {
            cause: DropCause::Eof,
            since_wait: s(wait),
            since_connect: s(wait),
            renew: None,
            worked: true,
        }
    }

    #[test]
    fn a_link_cut_at_once_every_time_backs_off_and_is_then_polled_with_one_notice() {
        let mut p = IdlePace::new();
        let mut pauses = Vec::new();
        let mut notices = 0;
        for _ in 0..40 {
            let d = p.dropped(&stream_cut(15));
            pauses.push(d.pause.as_secs());
            notices += usize::from(d.to_poll);
            if p.polling() {
                break;
            }
        }
        assert_eq!(pauses, [5, 5, 10, 20, 40, 80], "the pause grows");
        assert!(p.polling());
        assert_eq!(notices, 1, "told once");
    }

    #[test]
    fn a_link_that_holds_a_renewal_is_not_polled() {
        let mut p = IdlePace::new();
        for _ in 0..40 {
            p.dropped(&stream_cut(15));
            p.renewed();
        }
        assert!(!p.polling());
    }

    #[test]
    fn polling_gives_idle_another_try_and_does_not_tell_again() {
        let mut p = IdlePace::new();
        while !p.polling() {
            p.dropped(&stream_cut(15));
        }
        for _ in 0..p.tune.poll_rounds {
            assert!(p.polling());
            p.polled();
        }
        assert!(!p.polling(), "IDLE is tried again");
        let d = p.dropped(&stream_cut(15));
        assert!(p.polling() && !d.to_poll, "back to polling, quietly");
    }

    /// The connection that waited out the polls is old (the worker does not renew its
    /// `connected` mark): the age it shows proves nothing about the IDLE tried after them.
    #[test]
    fn a_quick_drop_after_polling_sends_the_inbox_back_to_polling_whatever_the_age_of_the_connection() {
        let mut p = IdlePace::new();
        while !p.polling() {
            p.dropped(&stream_cut(15));
        }
        for _ in 0..p.tune.poll_rounds {
            p.polled();
        }
        assert!(!p.polling());
        let d = p.dropped(&DropInfo {
            since_connect: s(30 * 60),
            ..stream_cut(15)
        });
        assert!(p.polling() && !d.to_poll, "back to polling, quietly");
    }

    #[test]
    fn a_renewal_that_fell_due_is_no_drop_in_a_row() {
        let mut p = IdlePace::new();
        for _ in 0..12 {
            let d = p.dropped(&DropInfo {
                cause: DropCause::Eof,
                since_wait: s(1501),
                since_connect: s(1501),
                renew: Some(p.renew()),
                worked: true,
            });
            assert!(d.at_renewal && !d.log && !d.to_poll);
            assert_eq!((d.drops, d.pause), (0, s(5)));
        }
        assert!(!p.polling());
        assert_eq!(p.renew(), IDLE_RENEW, "nothing was learned");
    }

    /// A connection cut at our own renewal: the server closed the link instead of taking the
    /// new IDLE of the renewal it was held under.
    fn renewal_cut(pace: &IdlePace) -> DropInfo {
        DropInfo {
            cause: DropCause::Eof,
            since_wait: pace.renew(),
            since_connect: pace.renew(),
            renew: Some(pace.renew()),
            worked: true,
        }
    }

    /// An Exchange cuts the link after ~160 s of silence: a shorter renewal holds it once, and
    /// then every connection dies at that renewal, hour after hour.
    #[test]
    fn a_shortened_renewal_that_dies_at_its_own_renewal_gives_the_longest_one_back() {
        let mut p = IdlePace::new();
        p.dropped(&idle_cut(160, &p).unwrap());
        p.dropped(&idle_cut(160, &p).unwrap());
        assert!(
            p.renew() < s(160),
            "the cut at 160 s shortens the renewal: {:?}",
            p.renew()
        );
        let first = p.dropped(&renewal_cut(&p));
        assert!(
            first.at_renewal && !first.restored,
            "one such cut is no proof: {first:?}"
        );
        let second = p.dropped(&renewal_cut(&p));
        assert!(second.restored && second.log, "{second:?}");
        assert_eq!(p.renew(), IDLE_RENEW, "back to the longest renewal");
    }

    #[test]
    fn the_recorded_scattered_eofs_stay_on_idle() {
        let mut pace = IdlePace::new();
        for wait in [99, 161, 83, 98, 157, 118, 71, 81, 21, 73, 87, 158] {
            let drop = pace.dropped(&idle_cut(wait, &pace).unwrap());
            assert!(!pace.polling(), "after a wait of {wait}");
            assert!(!drop.to_poll, "after a wait of {wait}");
        }
    }

    #[test]
    fn twelve_scattered_short_eofs_switch_to_polling_and_a_failed_probe_returns_to_it() {
        let mut pace = IdlePace::new();
        let waits = [99, 61, 83, 98, 57, 118, 71, 81, 21, 73, 87, 58];
        for (i, &wait) in waits.iter().enumerate() {
            let drop = pace.dropped(&idle_cut(wait, &pace).unwrap());
            assert_eq!(pace.polling(), i + 1 == waits.len(), "drop {}", i + 1);
            assert_eq!(drop.to_poll, pace.polling());
        }
        for _ in 0..Tuning::default().poll_rounds {
            pace.polled();
        }
        assert!(!pace.polling());
        let mut probe = idle_cut(110, &pace).unwrap();
        probe.since_connect += s(1800);
        assert!(!pace.dropped(&probe).to_poll);
        assert!(pace.polling());
        for _ in 0..Tuning::default().poll_rounds {
            pace.polled();
        }
        pace.renewed();
        assert!(!pace.dropped(&idle_cut(222, &pace).unwrap()).to_poll);
        assert!(!pace.polling());
    }

    #[test]
    fn a_probe_after_the_polls_that_outlived_a_poll_interval_keeps_idle() {
        let mut pace = IdlePace::new();
        for wait in [99, 61, 83, 98, 57, 118, 71, 81, 21, 73, 87, 58] {
            pace.dropped(&idle_cut(wait, &pace).unwrap());
        }
        assert!(pace.polling());
        for _ in 0..Tuning::default().poll_rounds {
            pace.polled();
        }
        let mut probe = idle_cut(130, &pace).unwrap();
        probe.since_connect += s(1800);
        assert!(!pace.dropped(&probe).to_poll);
        assert!(!pace.polling());
        assert!(!pace.dropped(&idle_cut(60, &pace).unwrap()).to_poll);
        assert!(!pace.polling());
    }

    #[test]
    fn a_switch_to_polling_is_told_again_after_an_idle_that_outlived_a_poll() {
        let waits = [99, 61, 83, 98, 57, 118, 71, 81, 21, 73, 87, 58];
        let mut pace = IdlePace::new();
        for wait in waits {
            pace.dropped(&idle_cut(wait, &pace).unwrap());
        }
        assert!(pace.polling());
        for _ in 0..Tuning::default().poll_rounds {
            pace.polled();
        }
        let mut probe = idle_cut(130, &pace).unwrap();
        probe.since_connect += s(1800);
        pace.dropped(&probe);
        assert!(!pace.polling());
        let told = waits
            .iter()
            .filter(|&&wait| pace.dropped(&idle_cut(wait, &pace).unwrap()).to_poll)
            .count();
        assert!(pace.polling());
        assert_eq!(told, 1);
    }

    #[test]
    fn a_full_renewal_a_healthy_connection_or_a_long_idle_ends_a_run_of_scattered_eofs() {
        let before_limit = || {
            let mut pace = IdlePace::with(Tuning {
                poll_after: 2,
                ..Tuning::default()
            });
            for wait in [99, 61, 83] {
                assert!(!pace.dropped(&idle_cut(wait, &pace).unwrap()).to_poll);
            }
            pace
        };
        let mut renewed = before_limit();
        renewed.renewed();
        let mut long_wait = before_limit();
        long_wait.dropped(&idle_cut(310, &long_wait).unwrap());
        let mut long_session = before_limit();
        let mut healthy = idle_cut(21, &long_session).unwrap();
        healthy.since_connect = s(350);
        long_session.dropped(&healthy);
        let mut held = before_limit();
        held.dropped(&idle_cut(161, &held).unwrap());
        for mut pace in [renewed, long_wait, long_session, held] {
            assert!(!pace.polling());
            assert!(!pace.dropped(&idle_cut(98, &pace).unwrap()).to_poll);
            assert!(!pace.polling());
        }
        let mut control = before_limit();
        assert!(control.dropped(&idle_cut(98, &control).unwrap()).to_poll);
    }

    #[test]
    fn a_healthy_imap_probe_counts_the_time_between_its_short_notifications() {
        for minutes in [1, 3, 20] {
            let mut pace = IdlePace::new();
            for _ in 0..Tuning::default().poll_after {
                pace.dropped(&idle_cut(1, &pace).unwrap());
            }
            assert!(pace.polling());
            for _ in 0..Tuning::default().poll_rounds {
                pace.polled();
            }
            for minute in 1..=minutes {
                pace.start_imap_wait(s(1800 + (minute - 1) * 60));
                pace.notified(s(1800 + minute * 60));
            }
            let mut eof = idle_cut(5, &pace).unwrap();
            eof.since_connect = s(1800 + minutes * 60 + 5);
            pace.dropped(&eof);
            assert_eq!(pace.polling(), minutes == 1, "{minutes} minutes in IDLE");
        }
    }

    #[test]
    fn a_healthy_imap_session_with_an_early_notification_ends_the_quick_close_streak() {
        let mut pace = IdlePace::new();
        for _ in 0..Tuning::default().poll_after {
            pace.notified(s(298));
            let mut eof = idle_cut(5, &pace).unwrap();
            eof.since_connect = s(303);
            pace.dropped(&eof);
            assert!(!pace.polling());
        }
    }

    #[test]
    fn the_recorded_eof_sequences_with_idles_longer_than_a_poll_stay_on_idle() {
        for (samples, first_age) in [
            (&[160, 160, 107, 107, 60, 7, 161, 50, 71, 33][..], 166),
            (&[160, 160, 71, 107, 107, 84, 161, 163, 160, 91, 49][..], 160),
        ] {
            let mut pace = IdlePace::new();
            for (i, &wait) in samples.iter().enumerate() {
                let info = DropInfo {
                    cause: DropCause::Eof,
                    since_wait: s(wait),
                    since_connect: s(if i == 0 { first_age } else { wait }),
                    renew: Some(pace.renew()),
                    worked: true,
                };
                pace.dropped(&info);
                assert!(!pace.polling(), "drop {}", i + 1);
            }
        }
    }

    #[test]
    fn failed_renewals_and_six_short_idles_in_a_row_switch_to_polling() {
        let samples = [160, 160, 107, 107, 60, 7, 91, 50, 71, 33];
        let mut pace = IdlePace::new();
        for (i, &wait) in samples.iter().enumerate() {
            let info = DropInfo {
                cause: DropCause::Eof,
                since_wait: s(wait),
                since_connect: s(if i == 0 { 166 } else { wait }),
                renew: Some(pace.renew()),
                worked: true,
            };
            pace.dropped(&info);
            assert_eq!(pace.polling(), i + 1 == samples.len(), "drop {}", i + 1);
        }
    }

    #[test]
    fn a_renewal_that_went_through_between_two_cuts_at_our_own_renewal_keeps_the_shorter_one() {
        let mut p = IdlePace::new();
        p.dropped(&idle_cut(160, &p).unwrap());
        p.dropped(&idle_cut(160, &p).unwrap());
        let shortened = p.renew();
        assert!(!p.dropped(&renewal_cut(&p)).restored);
        p.renewed();
        let second = p.dropped(&renewal_cut(&p));
        assert!(second.at_renewal && !second.restored, "{second:?}");
        assert_eq!(p.renew(), shortened, "the link held the shorter renewal once");
    }

    #[test]
    fn an_ordinary_drop_between_two_cuts_at_our_own_renewal_keeps_the_shorter_one() {
        let mut p = IdlePace::new();
        p.dropped(&idle_cut(160, &p).unwrap());
        p.dropped(&idle_cut(160, &p).unwrap());
        let shortened = p.renew();
        assert!(!p.dropped(&renewal_cut(&p)).restored);
        p.dropped(&idle_cut(40, &p).expect("the shorter renewal is cut again"));
        let third = p.dropped(&renewal_cut(&p));
        assert!(
            third.at_renewal && !third.restored,
            "the cuts were not in a row: {third:?}"
        );
        assert_eq!(p.renew(), shortened);
    }

    /// A link that dies without a word is found by our own DONE once the renewal is due plus
    /// its wait: the server did not close, so nothing is learned and the shorter renewal stays.
    #[test]
    fn a_timeout_at_our_own_renewal_teaches_nothing() {
        let mut p = IdlePace::new();
        p.dropped(&idle_cut(160, &p).unwrap());
        p.dropped(&idle_cut(160, &p).unwrap());
        let shortened = p.renew();
        for _ in 0..2 {
            let info = DropInfo {
                cause: DropCause::TimedOut,
                since_wait: p.renew() + s(150),
                since_connect: p.renew() + s(150),
                renew: Some(p.renew()),
                worked: true,
            };
            let d = p.dropped(&info);
            assert!(d.at_renewal && !d.restored && !d.log, "{d:?}");
            assert_eq!(d.drops, 2, "a timeout is no drop of the series: {d:?}");
        }
        assert_eq!(p.renew(), shortened, "a timeout says nothing about the server's cut");
        assert!(!p.polling());
    }

    /// Breaks scattered over the range a short renewal sees: none may be read as a cut by the
    /// age of the connection, and the noise must not move the period about.
    #[test]
    fn random_breaks_at_a_short_renewal_do_not_teach_the_pace() {
        let mut p = IdlePace::new();
        p.dropped(&idle_cut(90, &p).unwrap());
        p.dropped(&idle_cut(90, &p).unwrap());
        assert_eq!(p.renew(), s(60), "cut twice at 90 s: two thirds of that");
        let breaks = [
            (24, 362),
            (14, 44),
            (0, 208),
            (18, 18),
            (26, 56),
            (30, 298),
            (25, 114),
            (13, 13),
            (11, 132),
            (0, 111),
        ];
        let mut shortenings = 0;
        let mut told_by_age = 0;
        for (wait, connect) in breaks {
            let info = DropInfo {
                worked: true,
                ..drop_of(DropCause::Eof, wait, connect, &p)
            };
            let d = p.dropped(&info);
            shortenings += usize::from(d.shortened.is_some());
            told_by_age += usize::from(d.by_age);
        }
        assert_eq!(
            told_by_age, 0,
            "no break was taken for a cut by the age of the connection"
        );
        assert!(shortenings <= 1, "{shortenings} shortenings: the noise moved the pace");
    }

    #[test]
    fn the_cause_is_read_from_the_error() {
        use async_imap::error::Error as I;
        let kind = |k| Error::Io(std::io::Error::from(k));
        assert_eq!(DropCause::of(&Error::Bye("x".into())), DropCause::Bye("x".into()));
        assert_eq!(DropCause::of(&Error::Imap(I::ConnectionLost)), DropCause::Eof);
        assert_eq!(DropCause::of(&kind(std::io::ErrorKind::UnexpectedEof)), DropCause::Eof);
        assert_eq!(DropCause::of(&kind(std::io::ErrorKind::BrokenPipe)), DropCause::Reset);
        assert_eq!(
            DropCause::of(&kind(std::io::ErrorKind::ConnectionReset)),
            DropCause::Reset
        );
        assert_eq!(DropCause::of(&kind(std::io::ErrorKind::TimedOut)), DropCause::TimedOut);
        assert_eq!(DropCause::of(&Error::Timeout("operation")), DropCause::TimedOut);
    }
}
