//! When is what is on the screen asked for again, and does asking still work?
//!
//! The corner, tui-core's `Screen::status`, has a word where asking fails:
//! without it an old page looks like a new one. It can have the age of the
//! oldest answer on show as well (`prefs::ages`).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tui_core::Tick;

use crate::gh::{Fetcher, Req, IN_FLIGHT};
use crate::paint::{OFF, RED, YEL};
use crate::prefs;

/// The longest wait between two tries of a read that keeps failing.
const SLOWEST: Duration = Duration::from_secs(60);

/// Between two tries with no connection. Nothing gets to GitHub, so there is no
/// limit to spare, and the wait is how long the screen stays old once the
/// connection is back: doubled like the others, it was 19s (measured 2026-12-26).
const OFFLINE_EVERY: Duration = Duration::from_secs(5);

/// The most an answer is taken to have needed: a screen under a menu is not
/// asked, and counts its answer from when it is on top again.
const LONGEST: Duration = Duration::from_secs(10);

/// How many reads in a row fail before the corner says so. One is a blip: the
/// next is seconds away.
const MISSED: u32 = 2;

/// One request asked again and again, by a screen that says how often.
#[derive(Default)]
pub struct Clock {
    /// When it was last asked. `None` asks at the next turn.
    asked: Option<Instant>,
    /// Asked, and how it went has not been counted.
    out: bool,
    failed: u32,
    /// The last failure was the connection, not an answer from GitHub.
    offline: bool,
    /// How long the last answer took to come, `LONGEST` at most.
    took: Duration,
}

impl Clock {
    /// Ask now, not when it is due.
    pub fn hurry(&mut self) {
        self.asked = None;
    }

    /// Ask for `req` for a screen that has just opened. One that is here already
    /// is on show meanwhile, and asked for at the next turn: it can be an hour old.
    pub fn open(&mut self, fetch: &Fetcher, req: Req) {
        if fetch.heard(&req).is_some() {
            return self.hurry();
        }
        fetch.request(req);
        self.restart();
    }

    /// Asked by the screen itself just now, for a reason of its own.
    pub fn restart(&mut self) {
        self.asked = Some(Instant::now());
        self.out = true;
        self.failed = 0;
        self.offline = false;
    }

    /// Ask for `req` if `every` has passed, and say how long to sleep before
    /// the next turn. Each failure in a row doubles the wait, so a limit that
    /// was hit is not hit again every second. No connection is `OFFLINE_EVERY`.
    /// An answer that takes long is waited out as long again: a list of fifty
    /// pull requests took 3 to 5s (cli/cli, 2026-12-26), and asked for every
    /// five it would be GitHub's work without a stop.
    pub fn turn(&mut self, fetch: &Fetcher, req: &Req, every: Duration) -> Duration {
        if fetch.flying(req) {
            return IN_FLIGHT;
        }
        if std::mem::take(&mut self.out) {
            let trouble = fetch.trouble(req);
            self.failed = match trouble {
                Some(_) => self.failed + 1,
                None => 0,
            };
            self.offline = trouble.is_some_and(|why| word(&why) == OFFLINE);
            self.took = self.asked.map_or(Duration::ZERO, |at| at.elapsed());
        }
        let every = match self.offline {
            true => OFFLINE_EVERY,
            false => every
                .max(2 * self.took.min(LONGEST))
                .saturating_mul(1 << self.failed.min(6))
                .min(SLOWEST.max(every)),
        };
        let left = self
            .asked
            .map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
        if !left.is_zero() {
            return left;
        }
        self.asked = Some(Instant::now());
        self.out = true;
        fetch.poll(req.clone());
        IN_FLIGHT
    }

    pub fn failing(&self) -> bool {
        self.failed >= MISSED
    }

    /// `Screen::status` for a screen whose one answer is `req`'s. Nothing before
    /// there is an answer: the screen itself says that it waits, or cannot.
    pub fn status(&self, fetch: &Fetcher, req: &Req, every: Duration, cols: u16) -> String {
        status(fetch, &[(self, req.clone())], every, cols)
    }
}

/// How long until the clock says another second, for what counts in seconds. A
/// wait of one second each time drifted, and one was drawn 0.8s late and the next
/// on time (2026-12-26).
pub fn second() -> Duration {
    let into = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_millis());
    // Past it by a little: woken just before it, there is nothing new to draw.
    Duration::from_millis(1005 - u64::from(into))
}

/// Is it another second than `drawn`? For a screen with the time of something that
/// is running on it: an answer that says the same draws nothing, and the time stood
/// still for as long as nothing else happened.
pub fn ticked(drawn: &mut i64) -> bool {
    let now = crate::time::now();
    std::mem::replace(drawn, now) != now
}

/// `Screen::status` for a screen that shows several answers, each with its
/// clock: the age of the oldest, and why one of them keeps failing.
pub fn status(fetch: &Fetcher, asked: &[(&Clock, Req)], every: Duration, cols: u16) -> String {
    let Some(at) = asked.iter().filter_map(|(_, req)| fetch.heard(req)).min() else {
        return String::new();
    };
    let why = asked
        .iter()
        .filter(|(clock, _)| clock.failing())
        .find_map(|(_, req)| fetch.trouble(req));
    corner(crate::time::now() - at, every, why.as_deref(), cols)
}

/// `Screen::status` for a screen that asks when it is opened and on `r`, and
/// not by itself: the age of the oldest of `reqs`, which is never late.
pub fn age(fetch: &Fetcher, reqs: &[Req], cols: u16) -> String {
    match oldest(fetch, reqs) {
        Some(age) => corner(age, Duration::MAX, None, cols),
        None => String::new(),
    }
}

fn oldest(fetch: &Fetcher, reqs: &[Req]) -> Option<i64> {
    let at = reqs.iter().filter_map(|req| fetch.heard(req)).min()?;
    Some((crate::time::now() - at).max(0))
}

/// What such a screen answers from `tick` with nothing new to draw: `tick`, but
/// awake when its age reads differently, if it says one (`prefs::ages`).
pub fn aging(fetch: &Fetcher, reqs: &[Req], tick: Tick) -> Tick {
    let Some(age) = oldest(fetch, reqs).filter(|_| prefs::ages()) else {
        return tick;
    };
    let next = older(age);
    match tick {
        Tick::Idle => Tick::Wake(next),
        Tick::Wake(d) => Tick::Wake(d.min(next)),
        tick => tick,
    }
}

/// How long an age reads the same: each second at first, then each minute.
fn older(age: i64) -> Duration {
    match age {
        ..60 => second(),
        _ => Duration::from_secs(60 - age as u64 % 60),
    }
}

/// The word for no connection, which `Clock` waits differently for.
pub(crate) const OFFLINE: &str = "offline";

/// The word for a read that keeps failing, from what `gh` said about it.
pub(crate) fn word(why: &str) -> &'static str {
    let why = why.to_ascii_lowercase();
    let says = |any: &[&str]| any.iter().any(|w| why.contains(w));
    if says(&["rate limit"]) {
        "limited"
    } else if says(&["(http "]) {
        // GitHub answered, if only with a `Gateway Timeout`.
        "failing"
    } else if says(&[
        "error connecting",
        "dial tcp",
        "no such host",
        "timeout",
        "timed out",
    ]) {
        OFFLINE
    } else {
        "failing"
    }
}

/// `3s`, `40s`, `2m`, `5h`, `9d`: never more than three cells, so what is
/// beside it does not move as it counts.
fn short(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", (s / 86_400).min(99)),
    }
}

/// The corner of a window `cols` wide, for an answer `age` seconds old that is
/// asked for `every` so often. `trouble` is why asking keeps failing.
///
/// Empty while asking works, unless `prefs::ages`.
pub fn corner(age: i64, every: Duration, trouble: Option<&str>, cols: u16) -> String {
    match trouble {
        _ if prefs::ages() => aged(age, every, trouble, cols),
        Some(why) => format!("{RED}{}{OFF}", word(why)),
        None => String::new(),
    }
}

/// `corner` with the age in it.
///
/// The words say it all, and a color only stresses them: see `Screen::status`.
fn aged(age: i64, every: Duration, trouble: Option<&str>, cols: u16) -> String {
    let wide = cols >= 100;
    if let Some(why) = trouble {
        let word = word(why);
        return match wide {
            true => format!("{RED}{word} {:>3}{OFF}", short(age)),
            false => format!("{RED}{word}{OFF}"),
        };
    }
    let ago = if wide { " ago" } else { "" };
    let said = format!("{:>3}{ago}", short(age));
    // Three turns missed, and never sooner than a slow answer can explain.
    let late = every.as_secs().saturating_mul(3).max(15);
    match age.max(0) as u64 > late {
        true => format!("{YEL}{said}{OFF}"),
        false => said,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::Got;
    use crate::paint::unstyled;
    use tui_core::width::width;

    const FIVE: Duration = Duration::from_secs(5);

    #[test]
    fn an_age_says_it_without_its_color() {
        let say = |age, trouble, cols| unstyled(&aged(age, FIVE, trouble, cols));
        assert_eq!(say(3, None, 100), " 3s ago");
        assert_eq!(say(3, None, 99), " 3s");
        assert_eq!(say(40, None, 99), "40s");
        assert_eq!(
            say(120, Some("error connecting to api.github.com"), 120),
            "offline  2m"
        );
        assert_eq!(
            say(120, Some("error connecting to api.github.com"), 80),
            "offline"
        );
        assert_eq!(
            say(9, Some("gh: API rate limit exceeded (HTTP 403)"), 80),
            "limited"
        );
        assert_eq!(
            say(9, Some("gh: Bad credentials (HTTP 401)"), 80),
            "failing"
        );
        assert_eq!(
            say(9, Some("gh: Gateway Timeout (HTTP 504)"), 80),
            "failing"
        );
    }

    /// An old page that looks like a new one is the one thing the corner must
    /// not allow, with ages or without.
    #[test]
    fn the_corner_speaks_up_when_asking_fails() {
        let why = Some("error connecting to api.github.com");
        assert_eq!(unstyled(&corner(120, FIVE, why, 120)), OFFLINE);
        assert_eq!(corner(3, FIVE, None, 120), "");
        prefs::hold_ages(true);
        assert_eq!(unstyled(&corner(120, FIVE, why, 120)), "offline  2m");
        assert_eq!(corner(3, FIVE, None, 120), " 3s ago");
    }

    #[test]
    fn it_is_yellow_only_once_it_is_late() {
        assert!(!aged(15, FIVE, None, 80).contains(YEL));
        assert!(aged(16, FIVE, None, 80).contains(YEL));
        let minute = Duration::from_secs(60);
        assert!(!aged(100, minute, None, 80).contains(YEL));
    }

    #[test]
    fn several_answers_are_as_old_as_the_oldest() {
        let fetch = Fetcher::new("sam-dev/lighthouse");
        let req = |path: &str| Req::Json { path: path.into() };
        let (a, b) = (req("a"), req("b"));
        assert_eq!(oldest(&fetch, &[a.clone(), b.clone()]), None);
        assert!(matches!(
            aging(&fetch, std::slice::from_ref(&a), Tick::Idle),
            Tick::Idle
        ));
        fetch.arrive(&a, Got::Json(Default::default()));
        // What has not come yet has no age: the screen says that it waits.
        assert_eq!(oldest(&fetch, &[a.clone(), b.clone()]), Some(0));
        fetch.backdate(&a, 7 * 60 + 50);
        fetch.arrive(&b, Got::Json(Default::default()));
        let both = [a, b];
        let old = oldest(&fetch, &both).unwrap();
        assert_eq!(
            aged(old, Duration::MAX, None, 80),
            " 7m",
            "and no color: it is not late"
        );
        assert!(older(old) <= Duration::from_secs(10));
        let woken = || matches!(aging(&fetch, &both, Tick::Idle), Tick::Wake(_));
        assert!(!woken(), "awake with no age to draw");
        prefs::hold_ages(true);
        assert!(woken(), "asleep under an age");
        let soon = Duration::from_millis(5);
        assert!(matches!(
            aging(&fetch, &both, Tick::Wake(soon)),
            Tick::Wake(d) if d == soon
        ));
        assert!(matches!(aging(&fetch, &both, Tick::Changed), Tick::Changed));
    }

    /// Another width is a whole frame, and what is beside it moves.
    #[test]
    fn it_is_as_wide_at_any_age() {
        for age in [0, 9, 10, 59, 60, 3599, 3600, 86_399, 86_400, 900_000_000] {
            assert_eq!(width(&aged(age, FIVE, None, 80)), 3, "{age}");
        }
    }

    #[test]
    fn a_read_that_keeps_failing_is_asked_less_and_says_so() {
        let fetch = Fetcher::new("sam-dev/lighthouse");
        let req = Req::Json { path: "x".into() };
        fetch.seed(req.clone(), Got::Json(Default::default()));
        let mut clock = Clock::default();
        assert_eq!(clock.turn(&fetch, &req, FIVE), IN_FLIGHT);
        assert!(fetch.flying(&req));
        for (n, wait) in [(1, 10), (2, 20), (3, 40), (4, 60), (5, 60)] {
            fetch.arrive(&req, Got::Failed("gh: Bad Gateway (HTTP 502)".into()));
            let left = clock.turn(&fetch, &req, FIVE);
            assert!(left > Duration::from_secs(wait - 2), "{n}: {left:?}");
            assert!(left <= Duration::from_secs(wait), "{n}: {left:?}");
            assert_eq!(clock.failing(), n >= 2);
            clock.hurry();
            clock.turn(&fetch, &req, FIVE);
        }
        fetch.arrive(&req, Got::Json(Default::default()));
        assert!(clock.turn(&fetch, &req, FIVE) <= FIVE);
        assert!(!clock.failing());
    }

    #[test]
    fn with_no_connection_it_keeps_trying_as_often() {
        let fetch = Fetcher::new("sam-dev/lighthouse");
        let req = Req::Json { path: "x".into() };
        let minute = Duration::from_secs(60);
        let mut clock = Clock::default();
        for _ in 0..4 {
            clock.turn(&fetch, &req, minute);
            fetch.arrive(
                &req,
                Got::Failed("error connecting to api.github.com".into()),
            );
            assert!(clock.turn(&fetch, &req, minute) <= OFFLINE_EVERY);
            clock.hurry();
        }
        assert!(clock.failing());
        clock.turn(&fetch, &req, minute);
        fetch.arrive(&req, Got::Json(Default::default()));
        assert!(clock.turn(&fetch, &req, minute) > OFFLINE_EVERY);
    }
}
