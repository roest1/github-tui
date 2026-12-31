//! Talking to GitHub, off the main thread, with the immutable half kept.
//!
//! ## Why it still shells out to `gh`
//!
//! Auth is solved over there, and solved for cases this would otherwise have to
//! learn: a token in the keyring, a token in the environment, an enterprise
//! host, a refresh mid-session. `gh api` returns the same JSON a direct call
//! would, and serde does not care who fetched it. Going direct would buy
//! nothing and cost an auth implementation -- which is the one kind of code
//! that fails for other people and not for you.
//!
//! ## Why it is threaded
//!
//! Every call here is a network round trip of 100ms to several seconds, and
//! `tui-core`'s loop must stay at 60fps through all of them. So requests go to
//! a small pool and results come back through a shared map, with an epoch
//! counter so the screen can tell "something landed" from "still waiting"
//! without diffing it. That is `font::fetch::Fetcher`'s shape, deliberately:
//! it is the same problem with a different payload, and a second design for it
//! would be a second thing to get wrong.
//!
//! ## What is cached across sessions, and why only that
//!
//! A COMPLETED run's jobs and a COMPLETED job's log can never change. They are
//! written to `~/.cache/dotfiles-github` and read from there forever, so
//! revisiting last week's failure is instant in a shell that has never seen
//! it. Nothing else is cached at all: a run list is a question about now, and
//! a live run's jobs are the thing you are watching change.
//!
//! The cache is keyed by `(run, attempt)`, not by run. A rerun is the SAME run
//! id with a new attempt and entirely new jobs, so a key on id alone would
//! serve the previous attempt's results for as long as the cache survived --
//! and the bash implementation had to delete cache files on rerun to avoid
//! exactly that. Putting the attempt in the key retires the deletion.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tui_core::Tick;

use crate::model::{Job, JobList, Run, RunList};
use crate::scopes::{self, Denied, Granted};

/// How often to look again while a `gh` call is in flight.
///
/// `Tick::Busy` is the obvious answer and is the wrong one here. It means "wake
/// me next frame", which is right for work that lands in milliseconds -- the
/// font browser rasterising a specimen -- and wasteful for a network round trip
/// measured in hundreds. Polling at 60fps through a one-second fetch is ~60
/// redraws to notice something that could not possibly have arrived sooner,
/// and it is the screen, not the loop, that knows which kind of work it started.
///
/// A tenth of a second is far below the point where a response landing feels
/// delayed, and it is a sixth of the frames.
pub const IN_FLIGHT: Duration = Duration::from_millis(100);

/// The most GitHub returns in one page, and what every list that can be long
/// asks for. A list that comes back this long may have been cut, and the
/// screen showing it says so.
pub const PAGE: usize = 100;

/// Percent-encode `s` for a URL: only the unreserved characters pass through,
/// and whichever of the rest the caller says mean themselves where this is
/// going.
pub(crate) fn percent(s: &str, keep: &[u8]) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ if keep.contains(&b) => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// How long a cached artifact stays useful. Two weeks is long enough to cover
/// "what broke when I was away" and short enough that the directory does not
/// become a disk-space question nobody asked for.
const KEEP_DAYS: u64 = 14;

pub fn cache_dir() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache"));
    base.join("dotfiles-github")
}

/// What one `gh api -i` call came back with.
struct Reply {
    ok: bool,
    headers: String,
    body: Vec<u8>,
    /// What `gh` said went wrong. See `first_line`.
    err: String,
}

impl Reply {
    /// GitHub has nothing newer than the `ETag` it was sent. `gh` calls that a
    /// failure, as it does every status that is not a success.
    fn unchanged(&self) -> bool {
        let status = self.headers.lines().next().unwrap_or_default();
        status.split_whitespace().nth(1) == Some("304")
    }

    fn granted(&self) -> Option<Granted> {
        scopes::header(&self.headers, "X-OAuth-Scopes").map(Granted::parse)
    }

    /// The scopes this endpoint said it would accept, any one of which is
    /// enough. Empty when it named none.
    fn accepted(&self) -> Vec<String> {
        scopes::header(&self.headers, "X-Accepted-OAuth-Scopes")
            .map(scopes::header_list)
            .unwrap_or_default()
    }

    /// Was this refused for want of a scope?
    ///
    /// Asked of the response itself, so there is no table of endpoint-to-scope
    /// to keep current -- and so a 404 that is really a permissions refusal
    /// stops being rendered as "you have none of these". See `scopes`.
    fn denied(&self) -> Option<Denied> {
        if self.ok {
            return None;
        }
        Denied::from(&self.accepted(), &self.granted().unwrap_or_default())
    }
}

/// Split `gh api -i` output into headers and body at the blank line.
///
/// CRLF first, since that is what HTTP sends and what `gh` relays; bare LF as a
/// fallback. Byte-wise rather than on a `String`, because a job log is not
/// necessarily UTF-8 and must survive the split intact.
fn split_reply(raw: &[u8]) -> (String, Vec<u8>) {
    for sep in [b"\r\n\r\n".as_slice(), b"\n\n".as_slice()] {
        if let Some(i) = raw.windows(sep.len()).position(|w| w == sep) {
            return (
                String::from_utf8_lossy(&raw[..i]).into_owned(),
                raw[i + sep.len()..].to_vec(),
            );
        }
    }
    (String::new(), raw.to_vec())
}

/// The first non-empty line of stderr, where `gh` puts the thing worth reading
/// -- `gh: Not Found (HTTP 404)` rather than a stack of request detail.
fn first_line(stderr: &[u8], otherwise: &str) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(otherwise)
        .trim()
        .to_string()
}

/// What a command that failed said, every line of it up to a screenful.
///
/// Not `first_line`, which is enough for a read that failed. The first line of
/// a refused push is where it was pushing to, the files in the way of a `git
/// switch` are named under its first line, and what to do about a merge `gh`
/// will not send is under that.
fn complaint(stderr: &[u8], otherwise: &str) -> String {
    const MOST: usize = 12;
    let text = String::from_utf8_lossy(stderr);
    let said: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("hint:"))
        .take(MOST)
        .collect();
    if said.is_empty() {
        otherwise.to_string()
    } else {
        said.join("\n")
    }
}

/// The line of a complaint to show where there is room for one: the line that
/// says it is the error, or the first.
pub(crate) fn headline(why: &str) -> &str {
    why.lines()
        .find(|l| l.starts_with("fatal:") || l.starts_with("error:"))
        .or_else(|| why.lines().next())
        .unwrap_or_default()
}

/// Why `gh` could not be started at all.
fn spawn_error(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "gh is not installed".to_string(),
        _ => format!("could not run gh: {e}"),
    }
}

/// `gh`, and under test never the real one.
///
/// A test has no workers, so nothing here runs unless the test lands the
/// answers itself (`probe`), and then it is the stand-in that answers: the
/// invented account in `shots/bin/gh`, which reaches nothing.
fn gh() -> Command {
    #[cfg(test)]
    return probe::stand_in();
    #[cfg(not(test))]
    Command::new("gh")
}

/// How long a read may go without a byte from `gh`. An answer takes several seconds
/// at the most, so past this the connection is what died: a laptop that slept, or
/// another network. `gh` has no limit of its own that this program could rely on,
/// and one that waits holds one of the four workers.
const QUIET_LIMIT: Duration = Duration::from_secs(30);

/// The same for `gh pr diff`, which is quiet for the whole download: it holds the
/// text back to take the escape sequences out (measured with gh 2.106.1,
/// 2026-12-31). Two minutes is a diff of a megabyte at 10 KB a second. Not
/// `--allow-escape-sequences`, which prints as it arrives: a diff is a stranger's,
/// and `gh` is what makes it safe to draw.
const HELD_BACK_LIMIT: Duration = Duration::from_secs(120);

/// Everything `cmd` prints, or why there is none: it could not be started, or it
/// was stopped after `quiet` without a byte.
///
/// The quiet and not the whole time, because a long log on a slow line is minutes
/// of an answer that is coming. Unlike `exec`, it is over when its pipes close:
/// an answer cut short would be read, and kept, as the answer.
fn output(cmd: &mut Command, quiet: Duration) -> Result<Output, String> {
    use std::io::{self, ErrorKind, Read};
    use std::os::unix::process::CommandExt;

    fn listen(
        mut pipe: impl Read + Send + 'static,
        heard: Sender<()>,
    ) -> thread::JoinHandle<io::Result<Vec<u8>>> {
        thread::spawn(move || {
            let (mut all, mut buf) = (Vec::new(), vec![0; 64 * 1024]);
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) => return Ok(all),
                    Ok(n) => all.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
                let _ = heard.send(());
            }
        })
    }

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // One to stop it by, with whatever it started.
        .process_group(0)
        .spawn()
        .map_err(spawn_error)?;
    let (tx, rx) = mpsc::channel();
    let out = child.stdout.take().map(|pipe| listen(pipe, tx.clone()));
    let err = child.stderr.take().map(|pipe| listen(pipe, tx));
    loop {
        match rx.recv_timeout(quiet) {
            Ok(()) => {}
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                stop(&mut child);
                // `sync::word` reads `timed out` as no connection.
                return Err(format!(
                    "gh timed out: not a word for {} seconds",
                    quiet.as_secs()
                ));
            }
        }
    }
    let whole = |said: Option<thread::JoinHandle<io::Result<Vec<u8>>>>| match said.map(|s| s.join())
    {
        Some(Ok(read)) => read.map_err(spawn_error),
        _ => Ok(Vec::new()),
    };
    Ok(Output {
        stdout: whole(out)?,
        stderr: whole(err)?,
        status: child.wait().map_err(spawn_error)?,
    })
}

/// End `child` and whatever it started: what hangs can be what `git` runs. For one
/// that leads its process group.
fn stop(child: &mut Child) {
    // SAFETY: a signal to a process group that was made for this child, which has
    // not been waited for, so its id is still its own.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.wait();
}

/// One `gh api -i` call.
///
/// `-i` on every call, not just the ones expected to fail. The headers are what
/// carry the token's scopes and the endpoint's requirements, and a failure is
/// exactly when they matter -- asking for them only after a refusal would mean
/// a second round trip to explain the first one.
fn api(args: &[String]) -> Result<Reply, String> {
    let out = output(gh().arg("api").arg("-i").args(args), QUIET_LIMIT)?;
    let (headers, body) = split_reply(&out.stdout);
    Ok(Reply {
        ok: out.status.success(),
        headers,
        body,
        err: first_line(&out.stderr, "gh api failed"),
    })
}

/// Secret input piped to a child process's stdin (never passed in argv, never
/// included in cache keys, and redacted in `Debug`).
#[derive(Clone)]
pub struct Secret(Arc<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Arc::new(value))
    }

    fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// How much was typed, which is all that may be said about it.
    pub fn chars(&self) -> usize {
        self.0.chars().count()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl PartialEq for Secret {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Secret {}

impl std::hash::Hash for Secret {
    fn hash<H: std::hash::Hasher>(&self, _state: &mut H) {}
}

/// What a screen can ask for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Req {
    /// The run list. `query` is everything after the `?`, built by the screen
    /// so the scope it is showing and the scope it fetched cannot disagree.
    Runs { query: String },
    /// One run's jobs and their steps.
    ///
    /// `persist` is the caller's promise that this run has REACHED a terminal
    /// state, so the answer is immutable and may be written to disk. The screen
    /// knows it from the list it is already showing, which saves the second
    /// `gh api` call the bash implementation made to ask the run its own
    /// status. The staleness is safe in the one direction that matters: a list
    /// up to fifteen seconds old can say "running" about a run that has just
    /// finished, and then we merely decline to cache something we could have
    /// cached. It can never say "completed" about a run that is still going,
    /// because completed is terminal.
    Jobs {
        run: u64,
        attempt: u32,
        persist: bool,
    },
    /// One completed job's log, whole.
    Log { job: u64 },
    /// An arbitrary `gh` subcommand that prints JSON.
    ///
    /// For the things `gh` computes that the REST API does not hand over in
    /// one call. `gh pr list --json reviewDecision,statusCheckRollup` is the
    /// reason: both are GraphQL aggregates, and asking REST for them is a
    /// request per pull request. `gh` already does that work.
    ///
    /// Unlike `Json` this does NOT go through `gh api`, so there are no
    /// `X-OAuth-Scopes` headers on the way back and no `Got::Denied` from it.
    /// That is honest rather than a gap: a `gh pr list` that fails has failed
    /// for its own reasons, and gh says what they were on stderr.
    Cmd { args: Vec<String> },
    /// A `gh` subcommand that prints plain text (such as `gh pr diff`),
    /// returned as `Got::Log`.
    Text { args: Vec<String> },
    /// A `gh` subcommand run for what it DOES, not for what it prints.
    ///
    /// `gh run rerun` and `gh run cancel` are a network round trip each, and
    /// run on the main thread they froze the screen for it. They go through
    /// the pool like everything else, and the answer is only whether it
    /// worked: `Got::Json` of a null, or `Got::Failed` with everything gh said
    /// about why not. `headline` is the one line of it.
    ///
    /// Sent with `Fetcher::send`, never `request`: a command is not something
    /// to answer from the last time it was run.
    Do { args: Vec<String> },
    /// An arbitrary non-interactive command (`gh`, `git`, `sh`) run off the
    /// main thread in an optional working directory, returning success (with
    /// optional first output line) or the first error line — so writes run
    /// inside the TUI instead of detaching to the shell.
    Exec {
        argv: Vec<String>,
        dir: Option<PathBuf>,
    },
    /// Like `Exec`, but pipes a secret value via stdin so it never touches
    /// process arguments, logs, or cache keys.
    ExecStdin {
        argv: Vec<String>,
        dir: Option<PathBuf>,
        stdin: Secret,
    },
    /// Any read-only endpoint whose result the caller parses itself.
    ///
    /// One variant rather than nine. The user and org screens are a dozen flat
    /// lists -- orgs, members, teams, keys, emails -- and a `Req` per endpoint
    /// would be a dozen near-identical arms whose only difference is a path and
    /// a type the SCREEN already knows. The Actions requests keep their own
    /// variants because they carry cache policy and an attempt number, which is
    /// real behaviour rather than a path.
    Json { path: String },
    /// A picture, as bytes: a contributor's avatar.
    ///
    /// Through `gh api` like everything else, which takes a full URL as well
    /// as a path -- and sends the token only to GitHub's API host, never to
    /// `avatars.githubusercontent.com` (checked with `--verbose` before this
    /// was written). The screen asking for one only ever names that host.
    Image { url: String },
    /// A page of github.com, as its bytes: the achievements, which are on a
    /// profile page and in no API.
    ///
    /// `gh api` sends the token to github.com for a full URL, as it does to
    /// the API, and a public page needs none. So the header is replaced:
    /// with `Authorization: none` that string is what gh sends (checked with
    /// `--verbose`), and the page answers as it does a browser signed out.
    Page { url: String },
}

impl Req {
    pub(crate) fn key(&self) -> String {
        match self {
            Req::Runs { query } => format!("runs?{query}"),
            Req::Jobs { run, attempt, .. } => format!("jobs:{run}:{attempt}"),
            Req::Log { job } => format!("log:{job}"),
            Req::Json { path } => format!("json:{path}"),
            Req::Cmd { args } => format!("cmd:{}", args.join(" ")),
            Req::Text { args } => format!("text:{}", args.join(" ")),
            Req::Do { args } => format!("do:{}", args.join(" ")),
            Req::Exec { argv, dir } => match dir {
                Some(d) => format!("exec:{}:{}", d.display(), argv.join(" ")),
                None => format!("exec:{}", argv.join(" ")),
            },
            Req::ExecStdin { argv, dir, .. } => match dir {
                Some(d) => format!("exec-stdin:{}:{}", d.display(), argv.join(" ")),
                None => format!("exec-stdin:{}", argv.join(" ")),
            },
            Req::Image { url } => format!("image:{url}"),
            Req::Page { url } => format!("page:{url}"),
        }
    }

    /// Is the caller promising this answer can no longer change?
    fn is_final(&self) -> bool {
        matches!(self, Req::Jobs { persist: true, .. })
    }

    /// Can the same question have another answer later? Then it is sent with the
    /// `ETag` of the last one. Not a finished run's jobs: they go to disk from the
    /// answer that is final, and a 304 has no body to write.
    fn is_polled(&self) -> bool {
        matches!(
            self,
            Req::Json { .. } | Req::Runs { .. } | Req::Jobs { persist: false, .. }
        )
    }

    /// Where this answer lives between sessions, if it is allowed to.
    fn cache_path(&self, repo: &str) -> Option<PathBuf> {
        // The user-level fetcher is not repo-scoped and caches nothing, so an
        // empty slug must not resolve to the cache root -- writing `job-7.log`
        // beside the per-repo directories would be a file nothing ever reads
        // and prune would then try to delete those directories as files.
        if repo.is_empty() {
            return None;
        }
        let dir = cache_dir().join(repo);
        match self {
            Req::Jobs {
                run,
                attempt,
                persist,
            } if *persist => Some(dir.join(format!("run-{run}-a{attempt}.jobs.json"))),
            // Only ever requested for a completed job, so it is already
            // immutable by the time we are here -- `Job::has_log` is the guard.
            Req::Log { job } => Some(dir.join(format!("job-{job}.log"))),
            // Not cached: every one of these is a question about now. An org's
            // membership and a token's scopes are exactly the things that must
            // not be answered from last week.
            _ => None,
        }
    }
}

#[derive(Clone)]
pub enum Got {
    Pending,
    Runs(Arc<Vec<Run>>),
    Jobs(Arc<Vec<Job>>),
    Log(Arc<String>),
    Json(Arc<serde_json::Value>),
    /// An image's bytes, PNG or JPEG as the host served it. Handed to the
    /// terminal as they are: wezterm decodes either.
    Bytes(Arc<Vec<u8>>),
    /// Refused for want of a scope, with the command that fixes it.
    ///
    /// Kept apart from `Failed` because the two want different words on screen
    /// and different actions from the reader: one is "your token cannot see
    /// this, here is the one line that changes that", the other is "something
    /// went wrong". Collapsing them is how `GET /user/keys` ends up rendered as
    /// "no SSH keys" on an account that has two.
    Denied(Denied),
    Failed(String),
}

impl Got {
    /// Why this is no answer, when GitHub refused or could not be reached.
    fn trouble(&self) -> Option<String> {
        match self {
            Got::Failed(why) => Some(why.clone()),
            Got::Denied(d) => Some(d.fix()),
            _ => None,
        }
    }

    fn is_answer(&self) -> bool {
        !matches!(self, Got::Pending | Got::Failed(_) | Got::Denied(_))
    }
}

/// Three answers, not two.
///
/// A fetch has three outcomes, and "not yet" and "cannot" want different
/// lines. The pane bodies used to be told about two of them, `Some` and
/// `None`. So a request that had FAILED was handed over as "not here yet", and
/// the pane said `fetching jobs…` for as long as anyone cared to look -- about
/// a run whose jobs were never coming, because the token could not read them
/// or the network was down. The Environments pane sat on `asking github…` the
/// same way, for a repo you are only allowed to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Maybe<T> {
    /// Asked for and not back yet.
    Waiting,
    Got(T),
    /// Not coming, and why: gh's own words, or the command that grants the
    /// scope the token was refused for.
    Cannot(String),
}

impl<T> Maybe<T> {
    /// A JSON answer read as `T`, or why there is not one.
    ///
    /// `parse` reads the document where it is: a `&Value` is already a
    /// `Deserializer`, so `T::deserialize(v)` needs no copy of it.
    pub fn of<F>(got: Option<Got>, parse: F) -> Self
    where
        F: FnOnce(&serde_json::Value) -> Result<T, serde_json::Error>,
    {
        match got {
            Some(Got::Json(v)) => match parse(&v) {
                Ok(t) => Maybe::Got(t),
                Err(e) => Maybe::Cannot(format!("unreadable: {e}")),
            },
            Some(Got::Denied(d)) => Maybe::Cannot(d.fix()),
            Some(Got::Failed(e)) => Maybe::Cannot(e),
            _ => Maybe::Waiting,
        }
    }

    /// The same answer, looking at what was got through `f`.
    ///
    /// The bodies take slices and `&str`; the screens hold `Arc`s and
    /// `String`s. This is `Option::as_deref` for a type with a third state.
    pub fn view<'a, U: ?Sized>(&'a self, f: impl FnOnce(&'a T) -> &'a U) -> Maybe<&'a U> {
        match self {
            Maybe::Waiting => Maybe::Waiting,
            Maybe::Got(t) => Maybe::Got(f(t)),
            Maybe::Cannot(why) => Maybe::Cannot(why.clone()),
        }
    }
}

/// What has been answered, and what is on its way.
#[derive(Default)]
struct State {
    answers: HashMap<String, Got>,
    /// Every request a worker has not answered yet, first ask or refresh.
    ///
    /// Kept apart from `Got::Pending` because a refresh deliberately leaves the
    /// old answer in the map to go on being drawn -- so nothing in the map
    /// says one is in flight, and for a while nothing anywhere did. The screen
    /// then went idle, the app blocked for an hour, and the new list was drawn
    /// on the next keypress: `r` sat on "refreshing…" until you touched a key.
    flying: HashSet<String>,
    /// The request behind each key in `flying`, which is otherwise only on
    /// its way to a worker. `probe` answers from it.
    #[cfg(test)]
    asked: HashMap<String, Req>,
    /// Jobs answers fetched once their run had FINISHED, so that is what they
    /// are for good. One fetched while the run was live is a snapshot.
    settled: HashSet<String>,
    /// The `ETag` of the answer held, sent with the next ask for it. GitHub
    /// answers 304 while nothing changed, and those do not count against the
    /// hourly limit.
    tags: HashMap<String, String>,
    /// When GitHub last said that the answer held is how things are, by
    /// `time::now`. A 304 says so too.
    heard: HashMap<String, i64>,
    /// In flight because a clock asked and nobody is waiting for it: see `poll`.
    quiet: HashSet<String>,
    /// Asked for by name while a poll of it was out. That answer can be from
    /// before a write, so it is dropped and asked for once more.
    again: HashSet<String>,
    /// Why the last poll failed, over an answer that was kept.
    trouble: HashMap<String, String>,
}

impl State {
    /// Take what came back for `req`, and say whether there is anything new to
    /// draw. `false` moves no epoch: an answer that says the same once a second
    /// would otherwise redraw the screen once a second.
    fn take(&mut self, req: &Req, heard: Heard) -> bool {
        let key = req.key();
        self.flying.remove(&key);
        let quiet = self.quiet.remove(&key);
        let Some(got) = heard.got else {
            self.trouble.remove(&key);
            self.heard.insert(key, crate::time::now());
            return !quiet;
        };
        let held = self.answers.get(&key);
        if let Some(why) = got.trouble() {
            if quiet && held.is_some_and(Got::is_answer) {
                self.trouble.insert(key, why);
                return false;
            }
            self.tags.remove(&key);
            self.heard.remove(&key);
            self.trouble.insert(key.clone(), why);
            self.answers.insert(key, got);
            return true;
        }
        self.trouble.remove(&key);
        self.heard.insert(key.clone(), crate::time::now());
        match heard.tag {
            Some(tag) => self.tags.insert(key.clone(), tag),
            None => self.tags.remove(&key),
        };
        if req.is_final() {
            self.settled.insert(key.clone());
        }
        let same = matches!((held, &got), (Some(Got::Json(a)), Got::Json(b)) if a == b);
        if !same {
            self.answers.insert(key, got);
        }
        !(quiet && same)
    }
}

/// What came back for one request.
struct Heard {
    /// `None` when GitHub said the answer already held is still the answer.
    got: Option<Got>,
    /// The bytes it was read from, when they are an answer worth keeping:
    /// `gh api` said yes and they parsed.
    body: Option<Vec<u8>>,
    tag: Option<String>,
}

impl From<Got> for Heard {
    fn from(got: Got) -> Self {
        Self {
            got: Some(got),
            body: None,
            tag: None,
        }
    }
}

type Shared = Arc<Mutex<State>>;

pub struct Fetcher {
    repo: String,
    tx: Sender<Req>,
    state: Shared,
    /// Bumped by a worker whenever anything lands, so a screen can notice in
    /// one atomic read instead of walking the map every frame.
    ///
    /// Bumped while `state` is LOCKED, in the same breath as the request
    /// leaving `flying`, so "nothing in flight" always implies "whatever
    /// landed has already moved this".
    epoch: Arc<AtomicU64>,
    /// The epoch as of the last time a screen read it. See `pending`.
    read: AtomicU64,
    /// The scopes the last response said this token has. Learned from the
    /// headers of whatever call happened to run, never probed for.
    granted: Arc<Mutex<Granted>>,
}

fn parse(req: &Req, bytes: Vec<u8>) -> Got {
    match req {
        Req::Runs { .. } => match serde_json::from_slice::<RunList>(&bytes) {
            Ok(l) => Got::Runs(Arc::new(l.workflow_runs)),
            Err(e) => Got::Failed(format!("unreadable run list: {e}")),
        },
        Req::Jobs { .. } => match serde_json::from_slice::<JobList>(&bytes) {
            Ok(l) => Got::Jobs(Arc::new(l.jobs)),
            Err(e) => Got::Failed(format!("unreadable job list: {e}")),
        },
        // A log is bytes, not JSON, and is not necessarily valid UTF-8 -- a
        // test printing raw output can put anything in it. Lossy rather than
        // an error: the surrounding lines are still what you came to read.
        Req::Log { .. } | Req::Text { .. } => {
            Got::Log(Arc::new(String::from_utf8_lossy(&bytes).into_owned()))
        }
        Req::Json { path } => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(v) => Got::Json(Arc::new(v)),
            Err(e) => Got::Failed(format!("unreadable response from {path}: {e}")),
        },
        Req::Cmd { args } => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(v) => Got::Json(Arc::new(v)),
            Err(e) => Got::Failed(format!("unreadable output from gh {}: {e}", args.join(" "))),
        },
        // It worked, which is the whole answer. What `gh run rerun` prints
        // on the way is prose for a terminal and is not read.
        Req::Do { .. } => Got::Json(Arc::new(serde_json::Value::Null)),
        Req::Exec { .. } | Req::ExecStdin { .. } => {
            let line = first_line(&bytes, "");
            if line.is_empty() {
                Got::Json(Arc::new(serde_json::Value::Null))
            } else {
                Got::Json(Arc::new(serde_json::Value::String(line)))
            }
        }
        Req::Image { .. } | Req::Page { .. } => Got::Bytes(Arc::new(bytes)),
    }
}

/// The longest a command may take. A push over a slow line is minutes; nothing
/// this program runs is longer, and without a limit a connection that died
/// would leave its menu running for good.
const EXEC_LIMIT: Duration = Duration::from_secs(600);

/// One non-interactive command (`gh`, `git`, `sh`) run off the main thread
/// with stdin closed or piped from `stdin`, where nothing it starts can ask
/// anything.
///
/// Closing stdin is not enough for that. `git` and `ssh` ask for a password on
/// `/dev/tty`, which is the terminal the TUI is drawing on: the question went
/// over the screen, and the answer was read from the same keys. So the command
/// gets a session of its own, which has no terminal to open, and fails with
/// what it wanted instead.
fn exec(argv: &[String], dir: Option<&std::path::Path>, stdin: Option<&Secret>) -> Got {
    exec_within(argv, dir, stdin, EXEC_LIMIT)
}

fn exec_within(
    argv: &[String],
    dir: Option<&std::path::Path>,
    stdin: Option<&Secret>,
    limit: Duration,
) -> Got {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    let Some((prog, args)) = argv.split_first() else {
        return Got::Failed("empty command".into());
    };
    let mut cmd = if prog == "gh" {
        gh()
    } else {
        Command::new(prog)
    };
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    // SAFETY: `setsid` is async-signal-safe, and it is all that runs between
    // the fork and the exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) if prog == "gh" => return Got::Failed(spawn_error(e)),
        Err(e) => return Got::Failed(format!("could not run {prog}: {e}")),
    };
    // Read on threads of their own, so neither pipe can fill while the other is
    // waited on, and the end of the COMMAND is what is waited for: an ssh
    // connection left open for the next one holds these pipes after it.
    let (tx, rx) = mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ];
    let said: [Arc<Mutex<Vec<u8>>>; 2] = Default::default();
    for (pipe, said) in pipes.into_iter().zip(&said) {
        let (tx, said) = (tx.clone(), Arc::clone(said));
        thread::spawn(move || {
            let mut buf = [0; 4096];
            let Some(mut pipe) = pipe else { return };
            while let Ok(n @ 1..) = pipe.read(&mut buf) {
                if let Ok(mut said) = said.lock() {
                    said.extend_from_slice(&buf[..n]);
                }
            }
            let _ = tx.send(());
        });
    }
    if let (Some(secret), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(secret.as_bytes());
    }
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Err(e) => return Got::Failed(format!("could not run {prog}: {e}")),
            Ok(None) if Instant::now() >= deadline => {
                stop(&mut child);
                return Got::Failed(format!(
                    "{prog} was stopped after {} seconds without finishing",
                    limit.as_secs()
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(15)),
        }
    };
    for _ in 0..2 {
        if rx.recv_timeout(Duration::from_millis(500)).is_err() {
            break;
        }
    }
    let [out, err] = said.map(|s| s.lock().map(|s| s.clone()).unwrap_or_default());
    if !status.success() {
        let fallback = first_line(&out, "command failed");
        return Got::Failed(complaint(&err, &fallback));
    }
    let line = first_line(&out, "");
    Got::Json(Arc::new(if line.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(line)
    }))
}

/// How long the `gh <subcommand>` of `req` may go without a byte.
fn quiet_for(req: &Req) -> Duration {
    match req {
        // It says nothing until it is done, and one cut off can be half done.
        Req::Do { .. } => EXEC_LIMIT,
        Req::Text { .. } => HELD_BACK_LIMIT,
        _ => QUIET_LIMIT,
    }
}

/// One `gh <subcommand>` call, for the requests `gh api` never sees.
fn cmd(req: &Req, args: &[String]) -> Got {
    // What to say when gh failed and said nothing.
    let silent = match req {
        Req::Do { .. } => "gh refused",
        _ => "gh failed",
    };
    match output(gh().args(args), quiet_for(req)) {
        Ok(o) if o.status.success() => parse(req, o.stdout),
        // A command refused is read by somebody deciding what to do instead,
        // and gh puts that after its first line: `gh pr merge` says there which
        // flags would have worked.
        Ok(o) if matches!(req, Req::Do { .. }) => Got::Failed(complaint(&o.stderr, silent)),
        Ok(o) => Got::Failed(first_line(&o.stderr, silent)),
        Err(e) => Got::Failed(e),
    }
}

fn fetch(repo: &str, req: &Req, tag: Option<&str>, seen: &Mutex<Granted>) -> Heard {
    let heard = ask(repo, req, tag, seen);
    // Written only after it parses. A truncated or error-page body cached as if
    // it were an answer is a failure that survives restarts, which is the worst
    // kind this file can produce.
    if let (Some(body), Some(path)) = (&heard.body, req.cache_path(repo)) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("part");
        if std::fs::write(&tmp, body).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    heard
}

/// One request, sent. `tag` is the `ETag` of the answer held. Touches no disk.
fn ask(repo: &str, req: &Req, tag: Option<&str>, seen: &Mutex<Granted>) -> Heard {
    let mut args: Vec<String> = match req {
        // `gh <subcommand>`, not `gh api`, so they take the other route.
        Req::Cmd { args } | Req::Text { args } | Req::Do { args } => return cmd(req, args).into(),
        Req::Exec { argv, dir } => return exec(argv, dir.as_deref(), None).into(),
        Req::ExecStdin { argv, dir, stdin } => {
            return exec(argv, dir.as_deref(), Some(stdin)).into()
        }
        Req::Runs { query } => vec![format!("repos/{repo}/actions/runs?{query}")],
        Req::Jobs { run, .. } => vec![format!("repos/{repo}/actions/runs/{run}/jobs?per_page=100")],
        Req::Log { job } => vec![
            "--allow-escape-sequences".into(),
            format!("repos/{repo}/actions/jobs/{job}/logs"),
        ],
        Req::Json { path } => vec![path.clone()],
        Req::Image { url } => vec![url.clone()],
        Req::Page { url } => vec!["-H".into(), "Authorization: none".into(), url.clone()],
    };
    if let Some(tag) = tag {
        args.extend(["-H".into(), format!("If-None-Match: {tag}")]);
    }
    let reply = match api(&args) {
        Ok(r) => r,
        Err(e) => return Got::Failed(e).into(),
    };
    // The token's scopes ride along on EVERY response, so they cost no call of
    // their own -- there is no startup probe here and does not need to be one.
    if let Some(g) = reply.granted() {
        if let Ok(mut slot) = seen.lock() {
            *slot = g;
        }
    }
    if tag.is_some() && reply.unchanged() {
        return Heard {
            got: None,
            body: None,
            tag: None,
        };
    }
    if let Some(d) = reply.denied() {
        return Got::Denied(d).into();
    }
    if !reply.ok {
        return Got::Failed(reply.err).into();
    }
    // Only for what is asked over and over.
    let tag = req
        .is_polled()
        .then(|| scopes::header(&reply.headers, "ETag").map(str::to_string))
        .flatten();
    let got = parse(req, reply.body.clone());
    let read = got.is_answer();
    Heard {
        got: Some(got),
        body: read.then_some(reply.body),
        tag: tag.filter(|_| read),
    }
}

impl Fetcher {
    /// Four workers. A run's body wants its jobs and the logs of two or three
    /// failed jobs at once, so a pool of one would serialise exactly the case
    /// the screen is built around; much more than four and a repo with twenty
    /// failed jobs would open twenty connections to be polite about.
    pub fn new(repo: &str) -> Self {
        let (tx, rx) = mpsc::channel::<Req>();
        let state: Shared = Arc::default();
        let epoch = Arc::new(AtomicU64::new(0));
        let granted: Arc<Mutex<Granted>> = Arc::new(Mutex::new(Granted::default()));
        let rx = Arc::new(Mutex::new(rx));
        // No workers under test, so a test cannot run `gh`. Screens ask for
        // things as they are built, and with a pool behind them one `cargo
        // test` was a hundred-odd real calls on whoever's token was to hand.
        // A request simply stays in flight; tests put answers in with `seed`.
        #[cfg(test)]
        probe::watch(repo, &state, &epoch, &granted);
        let workers = if cfg!(test) { 0 } else { 4 };
        for _ in 0..workers {
            let rx = Arc::clone(&rx);
            let state = Arc::clone(&state);
            let epoch = Arc::clone(&epoch);
            let granted = Arc::clone(&granted);
            let repo = repo.to_string();
            thread::spawn(move || loop {
                // The lock is held only for the recv, never across the fetch,
                // or the pool would be a queue of one.
                let req = {
                    let guard = match rx.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    match guard.recv() {
                        Ok(r) => r,
                        Err(_) => return,
                    }
                };
                let key = req.key();
                loop {
                    let tag = match state.lock() {
                        Ok(g) => g.tags.get(&key).cloned(),
                        Err(_) => return,
                    };
                    // Jobs asked for as final share a key with the ones polled.
                    let tag = tag.filter(|_| req.is_polled());
                    let heard = fetch(&repo, &req, tag.as_deref(), &granted);
                    let Ok(mut g) = state.lock() else { return };
                    if g.again.remove(&key) {
                        continue;
                    }
                    if g.take(&req, heard) {
                        epoch.fetch_add(1, Ordering::Relaxed);
                    }
                    break;
                }
            });
        }
        // Nor does a test touch the real cache directory.
        if !cfg!(test) {
            prune(repo);
        }
        Self {
            repo: repo.to_string(),
            tx,
            state,
            epoch,
            read: AtomicU64::new(0),
            granted,
        }
    }

    /// What this token may do, as of the last response that carried the header.
    ///
    /// Empty until the first call lands, so a screen asking about scopes has to
    /// treat "not known yet" as distinct from "none" -- rendering the second
    /// for the first would tell you your token has no permissions while the
    /// request proving otherwise is still in flight.
    pub fn granted(&self) -> Granted {
        self.granted.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// The repository this asks about. Empty for the account's own.
    pub(crate) fn repo(&self) -> &str {
        &self.repo
    }

    pub fn epoch(&self) -> u64 {
        let now = self.epoch.load(Ordering::Relaxed);
        self.read.store(now, Ordering::Relaxed);
        now
    }

    /// Has anything landed since `seen`? The first half of every `tick`.
    ///
    /// It reads the epoch, which is what lets `waiting` and `pending` mean
    /// "still in flight" for the rest of that tick -- so it goes FIRST, and a
    /// screen that calls this and then `waiting` cannot get the order wrong.
    pub fn landed(&self, seen: &mut u64) -> bool {
        let now = self.epoch();
        if now == *seen {
            return false;
        }
        *seen = now;
        true
    }

    /// What a screen with nothing new to draw and no clock of its own answers
    /// from `tick`: the short clock while anything is on its way, or an answer
    /// landed that nobody has read yet, and idle otherwise.
    ///
    /// Without the first half a tab goes idle on "fetching…" with the answer
    /// still on its way, and draws it on the next keypress.
    pub fn waiting(&self) -> Tick {
        if self.pending() {
            Tick::Wake(IN_FLIGHT)
        } else {
            Tick::Idle
        }
    }

    pub fn get(&self, req: &Req) -> Option<Got> {
        self.state.lock().ok()?.answers.get(&req.key()).cloned()
    }

    /// Put an answer in by hand. Tests only.
    ///
    /// The only other way in is `request`, which reaches the network, so how a
    /// screen behaves on an answer it ALREADY HAS is otherwise untestable --
    /// and "already has" is exactly what toggling back to a scope looks like.
    /// It deliberately does NOT bump the epoch, because nothing arrived: that
    /// is the condition the screens have to cope with rather than a quirk of
    /// the seam.
    #[cfg(test)]
    pub fn seed(&self, req: Req, got: Got) {
        if let Ok(mut guard) = self.state.lock() {
            guard.answers.insert(req.key(), got);
        }
    }

    /// Call everything in flight landed, without an answer. Tests only: there
    /// are no workers under test, so nothing asked for ever comes back.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.flying.clear();
        }
    }

    /// Is this one request on its way? `pending` answers for all of them at
    /// once, and a refresh leaves its old answer in the map, so `get` cannot
    /// say whether what it has is the answer that was just asked for.
    pub(crate) fn flying(&self, req: &Req) -> bool {
        self.state
            .lock()
            .is_ok_and(|s| s.flying.contains(&req.key()))
    }

    /// Is there anything a screen should stay awake for?
    ///
    /// Something in flight, or something that LANDED since a screen last read
    /// the epoch. The second half closes a gap every screen's `tick` has: it
    /// reads `epoch()` and then asks this, and an answer arriving between the
    /// two was seen by neither -- the epoch had already been read, and by now
    /// nothing was in flight. The screen went idle on an answer it never drew.
    /// It was a window of microseconds, which is to say a hang nobody could
    /// reproduce.
    pub fn pending(&self) -> bool {
        let Ok(state) = self.state.lock() else {
            return false;
        };
        !state.flying.is_empty()
            || self.epoch.load(Ordering::Relaxed) != self.read.load(Ordering::Relaxed)
    }

    /// To a worker. Every request leaves through here, with `state` unlocked.
    fn out(&self, req: Req) {
        #[cfg(test)]
        probe::asked(&self.state, &req);
        let _ = self.tx.send(req);
    }

    /// Ask once. Idempotent, so a screen can request the same thing on every
    /// cursor move -- which is exactly what prefetching around the selection
    /// does -- without re-fetching anything.
    pub fn request(&self, req: Req) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let key = req.key();
        if guard.answers.contains_key(&key) {
            // A run watched to its finish has only its last LIVE snapshot,
            // which can still show a job running. Asked for as final, and not
            // yet fetched as final, it is fetched once more.
            if req.is_final() && !guard.settled.contains(&key) && guard.flying.insert(key) {
                drop(guard);
                self.out(req);
            }
            return;
        }
        // Resolved from disk HERE rather than in the worker, which is the
        // lesson `Fetcher::request` in `font` already paid for: leaving it to
        // the thread meant something cached in a previous session still went
        // Pending -> queue -> thread -> Ready, so every revisit flashed
        // "fetching…" for no reason. A file read costs microseconds.
        if let Some(got) = self.cached(&req) {
            // Only what cannot change is ever on disk.
            guard.settled.insert(key.clone());
            guard.answers.insert(key, got);
            return;
        }
        guard.flying.insert(key.clone());
        guard.answers.insert(key, Got::Pending);
        drop(guard);
        self.out(req);
    }

    /// Ask again, ignoring what we already have.
    ///
    /// For a person who asked, and after a write; a clock asks with `poll`. It
    /// deliberately does NOT clear the existing answer -- the screen keeps rendering the last
    /// good one while the new one is in flight, so a refresh is invisible
    /// rather than a flicker through an empty pane.
    pub fn refresh(&self, req: Req) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let key = req.key();
        if !guard.flying.insert(key.clone()) {
            // Already in flight; a second copy would just race it. A poll went
            // out before whatever this is for, so it goes round once more.
            if guard.quiet.remove(&key) {
                guard.again.insert(key);
            }
            return;
        }
        guard.answers.entry(key).or_insert(Got::Pending);
        drop(guard);
        self.out(req);
    }

    /// Ask again because a clock says so, with nobody waiting.
    ///
    /// Unlike `refresh`, an answer that says the same moves no epoch, and a
    /// failure leaves the answer there was: a connection that drops for a second
    /// is no reason to take a pull request off the screen. `trouble` has why.
    pub fn poll(&self, req: Req) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let key = req.key();
        if !guard.flying.insert(key.clone()) {
            return;
        }
        guard.quiet.insert(key.clone());
        guard.answers.entry(key).or_insert(Got::Pending);
        drop(guard);
        self.out(req);
    }

    /// When GitHub last said the answer to `req` is how things are, by
    /// `time::now`. `None` before the first.
    pub fn heard(&self, req: &Req) -> Option<i64> {
        self.state.lock().ok()?.heard.get(&req.key()).copied()
    }

    /// Why the last ask for `req` failed, if it did.
    pub fn trouble(&self, req: &Req) -> Option<String> {
        self.state.lock().ok()?.trouble.get(&req.key()).cloned()
    }

    /// Make the answer to `req` `secs` older. Tests only.
    #[cfg(test)]
    pub(crate) fn backdate(&self, req: &Req, secs: i64) {
        if let Some(at) = self.state.lock().unwrap().heard.get_mut(&req.key()) {
            *at -= secs;
        }
    }

    /// Land an answer as a worker does. Tests only.
    #[cfg(test)]
    pub(crate) fn arrive(&self, req: &Req, got: Got) {
        if let Ok(mut s) = self.state.lock() {
            if s.take(req, got.into()) {
                self.epoch.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Send a command, and take down whatever the last one like it answered.
    ///
    /// `refresh` keeps the old answer on show while the new one is in flight,
    /// which is right for a list and wrong for a command: its answer is
    /// whether THIS one worked, and a second rerun of a run would otherwise
    /// be told the first one's result before it had left the machine.
    ///
    /// The same command already on its way is not sent twice.
    pub fn send(&self, req: Req) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let key = req.key();
        if !guard.flying.insert(key.clone()) {
            return;
        }
        guard.answers.insert(key, Got::Pending);
        drop(guard);
        self.out(req);
    }

    /// Ask again for an answer that failed or was refused. Any other is left, and
    /// so is what was never asked for.
    ///
    /// For what cannot change once it is here, like a finished job's log.
    /// `request` takes the failure for the answer, and `refresh` would fetch
    /// again what is already whole.
    pub fn retry(&self, req: Req) {
        if matches!(self.get(&req), Some(Got::Failed(_) | Got::Denied(_))) {
            // `send` for the third state: the failure comes down, and the pane
            // says it is fetching.
            self.send(req);
        }
    }

    /// Ask for all of these and WAIT, up to `limit`. One that failed before is
    /// asked for again.
    ///
    /// The one blocking call here, and it exists to open a whole log.
    /// Everything else resolves into the pane asynchronously because the pane
    /// is redrawn constantly anyway, but `Viewer::from_lines` is handed its
    /// lines once, and no later answer is added to them.
    ///
    /// Blocking on an explicit keypress is honest in a way that blocking on
    /// cursor movement is not: you pressed a key and asked for a thing. The
    /// requests still go through the pool, so several logs arrive in parallel
    /// rather than one after another, and the timeout means a hung network
    /// costs a few seconds rather than the session.
    pub fn block_on(&self, reqs: &[Req], limit: std::time::Duration) -> bool {
        for r in reqs {
            self.retry(r.clone());
            self.request(r.clone());
        }
        // Nothing arrives under test, so waiting would only be waiting.
        let limit = if cfg!(test) {
            std::time::Duration::ZERO
        } else {
            limit
        };
        let deadline = std::time::Instant::now() + limit;
        loop {
            let settled = reqs
                .iter()
                .all(|r| !matches!(self.get(r), Some(Got::Pending) | None));
            if settled {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    fn cached(&self, req: &Req) -> Option<Got> {
        if cfg!(test) {
            return None;
        }
        let path = req.cache_path(&self.repo)?;
        let bytes = std::fs::read(&path).ok()?;
        if bytes.is_empty() {
            return None;
        }
        let got = parse(req, bytes);
        // A cache file that no longer parses -- a format change, a truncated
        // write from a killed process -- is treated as absent rather than as
        // an error, so the next request repairs it.
        (!matches!(got, Got::Failed(_))).then_some(got)
    }
}

/// Drop cached artifacts older than `KEEP_DAYS`. Run by `Fetcher::new`, so
/// once for each repo opened and only over that repo's directory.
///
/// Best-effort throughout: a cache that cannot be pruned is a disk-space
/// question, and failing to open a screen over it would be the wrong trade.
fn prune(repo: &str) {
    if repo.is_empty() {
        return;
    }
    let dir = cache_dir().join(repo);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let cutoff = std::time::Duration::from_secs(KEEP_DAYS * 86_400);
    for e in entries.flatten() {
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().map(|age| age > cutoff).unwrap_or(false))
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Every fetcher on this thread, for a test that did not build them.
///
/// A screen makes its own fetchers as it opens other screens, so a test that
/// drives the app from the root holds none of them. This is how it lands what
/// they asked for (`crawl.rs` answers "failed", "not allowed", and what the
/// stand-in `gh` says) and reads back what was sent to change something. Per
/// thread, because each test runs on its own.
#[cfg(test)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) mod probe {
    use super::{Got, Granted, Req, Shared};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Weak};

    struct Watched {
        repo: String,
        state: Weak<Mutex<super::State>>,
        epoch: Arc<AtomicU64>,
        granted: Arc<Mutex<Granted>>,
    }

    /// A program, and what to set in its environment.
    type StandIn = (PathBuf, Vec<(String, PathBuf)>);

    thread_local! {
        static ALL: RefCell<Vec<Watched>> = const { RefCell::new(Vec::new()) };
        static SENT: RefCell<Vec<(Vec<String>, bool)>> = const { RefCell::new(Vec::new()) };
        static STAND_IN: RefCell<Option<StandIn>> = const { RefCell::new(None) };
    }

    pub(super) fn watch(
        repo: &str,
        state: &Shared,
        epoch: &Arc<AtomicU64>,
        granted: &Arc<Mutex<Granted>>,
    ) {
        ALL.with_borrow_mut(|all| {
            all.push(Watched {
                repo: repo.to_string(),
                state: Arc::downgrade(state),
                epoch: Arc::clone(epoch),
                granted: Arc::clone(granted),
            })
        });
    }

    pub(super) fn asked(state: &Shared, req: &Req) {
        if let Ok(mut s) = state.lock() {
            s.asked.insert(req.key(), req.clone());
        }
        match req {
            Req::Do { args } => SENT.with_borrow_mut(|s| s.push((args.to_vec(), false))),
            Req::Exec { argv, dir } | Req::ExecStdin { argv, dir, .. } => {
                SENT.with_borrow_mut(|s| s.push((argv.to_vec(), dir.is_some())))
            }
            _ => {}
        }
    }

    /// The program that stands in for `gh` on this thread, and what to set in
    /// its environment.
    pub(crate) fn stand_in_is(program: PathBuf, env: Vec<(String, PathBuf)>) {
        STAND_IN.with_borrow_mut(|s| *s = Some((program, env)));
    }

    /// `cargo test` runs no `gh`: with no stand-in named there is nothing to
    /// run, and a test that got here was about to reach GitHub.
    pub(super) fn stand_in() -> Command {
        STAND_IN.with_borrow(|s| {
            let (program, env) = s.as_ref().expect("a test tried to run gh");
            let mut cmd = Command::new(program);
            cmd.env_remove("SHOTS_CALLS");
            cmd.envs(env.iter().map(|(k, v)| (k, v)));
            cmd
        })
    }

    /// What the stand-in answers to one request of one repo's fetcher.
    pub(crate) fn ask(repo: &str, req: &Req, seen: &Mutex<Granted>) -> Got {
        super::ask(repo, req, None, seen)
            .got
            .expect("a 304 without an ETag")
    }

    /// Answer everything in flight, as a worker would: the answer goes in, the
    /// request leaves `flying`, and the epoch moves. How many landed.
    ///
    /// `answer` is given the fetcher's repo and the request, and where the
    /// token's scopes go when a reply carries them.
    pub(crate) fn land(answer: impl Fn(&str, &Req, &Mutex<Granted>) -> Got) -> usize {
        ALL.with_borrow_mut(|all| {
            all.retain(|w| w.state.strong_count() > 0);
            let mut landed = 0;
            for w in all.iter() {
                let Some(state) = w.state.upgrade() else {
                    continue;
                };
                let Ok(mut s) = state.lock() else { continue };
                let keys: Vec<String> = s.flying.iter().cloned().collect();
                if keys.is_empty() {
                    continue;
                }
                s.again.clear();
                let mut news = false;
                for key in keys {
                    let Some(req) = s.asked.remove(&key) else {
                        s.flying.remove(&key);
                        continue;
                    };
                    let got = answer(&w.repo, &req, &w.granted);
                    news |= s.take(&req, got.into());
                    landed += 1;
                }
                if news {
                    w.epoch.fetch_add(1, Ordering::Relaxed);
                }
            }
            landed
        })
    }

    /// Every command sent to change something since this was last asked, in
    /// order: `Req::Do`'s / `Req::Exec`'s argv and whether a working directory
    /// was supplied alongside it.
    pub(crate) fn commands() -> Vec<(Vec<String>, bool)> {
        SENT.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(argv: &[&str], limit: Duration) -> String {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        match exec_within(&argv, None, None, limit) {
            Got::Failed(why) => why,
            _ => panic!("{argv:?} did not fail"),
        }
    }

    /// With stdin closed, `git` and `ssh` still ask on `/dev/tty`: over the
    /// screen, and reading its keys. A command here has no terminal to open.
    #[test]
    fn a_command_has_no_terminal_to_ask_on() {
        let script = "(: < /dev/tty) 2>/dev/null && echo has one >&2; echo asked >&2; exit 1";
        let why = failed(&["sh", "-c", script], Duration::from_secs(10));
        assert_eq!(why, "asked");
        // That holds wherever the tests have no terminal either, so also: it
        // leads a session, which is what leaves it without one.
        if cfg!(target_os = "linux") {
            let script = "set -- $(cat /proc/$$/stat); [ \"$6\" = $$ ] && echo leads >&2; exit 1";
            let why = failed(&["sh", "-c", script], Duration::from_secs(10));
            assert_eq!(why, "leads");
        }
    }

    /// Stopped, with what it started, and said so.
    #[test]
    fn a_command_that_never_ends_is_stopped() {
        let begun = Instant::now();
        let why = failed(&["sh", "-c", "sleep 60 & wait"], Duration::from_millis(300));
        assert!(why.contains("sh was stopped"), "{why}");
        assert!(begun.elapsed() < Duration::from_secs(10));
    }

    /// A read had no limit. Four that hung were the whole pool: nothing more was
    /// asked, a merge that was confirmed waited behind them, and the corner said
    /// nothing, because nothing had failed.
    #[test]
    fn a_read_that_hangs_is_stopped_and_reads_as_no_connection() {
        let begun = Instant::now();
        let mut hung = Command::new("sh");
        hung.args(["-c", "sleep 60 & wait"]);
        let why = output(&mut hung, Duration::from_millis(300)).expect_err("it never answered");
        assert!(begun.elapsed() < Duration::from_secs(10));
        assert_eq!(crate::sync::word(&why), crate::sync::OFFLINE, "{why}");
    }

    /// `gh pr diff` prints nothing until it has all of it, so a big one on a slow
    /// line was stopped while it was still arriving, and again on every `r`.
    #[test]
    fn a_diff_may_be_quiet_for_longer_than_a_list() {
        let args = Vec::new();
        assert_eq!(quiet_for(&Req::Cmd { args: args.clone() }), QUIET_LIMIT);
        assert_eq!(quiet_for(&Req::Text { args }), HELD_BACK_LIMIT);
        assert!(HELD_BACK_LIMIT > QUIET_LIMIT);
    }

    /// Only the quiet is limited: a long log on a slow line goes on arriving, and
    /// half of one would be kept as all of it.
    #[test]
    fn a_read_that_is_slow_arrives_whole() {
        let quiet = Duration::from_secs(1);
        let begun = Instant::now();
        let mut slow = Command::new("sh");
        slow.args([
            "-c",
            "for i in $(seq 15); do echo $i; sleep 0.1; done; echo no >&2; exit 3",
        ]);
        let o = output(&mut slow, quiet).expect("it was answering");
        assert!(begun.elapsed() > quiet, "too fast to say anything");
        assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 15);
        assert_eq!(
            (o.stderr.as_slice(), o.status.code()),
            (&b"no\n"[..], Some(3))
        );
    }

    /// A connection `ssh` keeps open for the next command holds the pipes of the
    /// one that started it.
    #[test]
    fn a_command_is_over_when_it_ends_not_when_its_pipes_close() {
        let begun = Instant::now();
        let argv = ["sh", "-c", "echo done; sleep 20 &"].map(String::from);
        let got = exec_within(&argv, None, None, Duration::from_secs(15));
        assert!(matches!(got, Got::Json(v) if v.as_str() == Some("done")));
        assert!(begun.elapsed() < Duration::from_secs(10));
    }

    /// The first line of what `git` says is rarely the one that matters.
    #[test]
    fn a_failure_keeps_every_line_and_headlines_the_error() {
        let script = "printf 'To github.com:a/b\\n ! [rejected] x\\nerror: failed to push\\nhint: pull\\n' >&2; exit 1";
        let why = failed(&["sh", "-c", script], Duration::from_secs(10));
        assert_eq!(
            why,
            "To github.com:a/b\n! [rejected] x\nerror: failed to push"
        );
        assert_eq!(headline(&why), "error: failed to push");
        assert_eq!(headline("gh: Not Found"), "gh: Not Found");
        assert_eq!(headline(""), "");
    }

    /// `gh pr merge` on a branch that is behind says why on its first line and
    /// what would work on the next two. A read that failed has one line's room.
    #[test]
    fn a_command_gh_refused_keeps_every_line_and_a_read_the_first() {
        probe::stand_in_is("sh".into(), Vec::new());
        let script = "printf 'X not mergeable\\nadd the `--auto` flag.\\n' >&2; exit 1";
        let args = vec!["-c".to_string(), script.to_string()];
        let why = |req: Req| match probe::ask("a/b", &req, &Mutex::default()) {
            Got::Failed(why) => why,
            _ => panic!("{req:?} did not fail"),
        };
        let said = why(Req::Do { args: args.clone() });
        assert_eq!(said, "X not mergeable\nadd the `--auto` flag.");
        assert_eq!(why(Req::Cmd { args }), "X not mergeable");
        assert_eq!(headline(&said), "X not mergeable");
    }

    /// What is piped arrives, whole.
    #[test]
    fn a_secret_goes_to_stdin_as_it_is() {
        let key = Secret::new("-----BEGIN-----\nabc\n".into());
        let argv = ["sh", "-c", "wc -c"].map(String::from);
        let got = exec_within(&argv, None, Some(&key), Duration::from_secs(10));
        assert!(matches!(got, Got::Json(v) if v.as_str() == Some("20")));
    }

    /// The key is the cache's correctness. Two attempts of one run are two
    /// different sets of jobs, and `persist` must not be part of the key --
    /// a run fetched while live and again once finished is the same question,
    /// and keying on it would fetch twice and cache neither.
    #[test]
    fn a_rerun_is_a_different_key_but_persistence_is_not() {
        let live = Req::Jobs {
            run: 7,
            attempt: 1,
            persist: false,
        };
        let done = Req::Jobs {
            run: 7,
            attempt: 1,
            persist: true,
        };
        let again = Req::Jobs {
            run: 7,
            attempt: 2,
            persist: true,
        };
        assert_eq!(live.key(), done.key());
        assert_ne!(done.key(), again.key());
    }

    /// A refresh keeps the old answer on show, so the map alone cannot say one
    /// is in flight. `pending` has to, or the screen that asked goes idle and
    /// the answer is drawn on the next keypress.
    #[test]
    fn a_refresh_in_flight_is_pending_though_the_old_answer_stays() {
        let f = Fetcher::new("");
        let req = Req::Cmd {
            args: vec!["--definitely-not-a-gh-flag".into()],
        };
        f.seed(req.clone(), Got::Failed("the old answer".into()));
        assert!(!f.pending(), "nothing has been asked yet");
        f.refresh(req.clone());
        assert!(f.pending(), "a refresh in flight went unreported");
        assert!(
            f.get(&req).is_some_and(|got| !matches!(got, Got::Pending)),
            "the answer on show was cleared while the new one was in flight"
        );
    }

    /// An answer that lands between a screen reading the epoch and asking
    /// whether anything is pending must still keep that screen awake.
    #[test]
    fn an_answer_nobody_has_read_yet_is_still_pending() {
        let f = Fetcher::new("");
        let seen = f.epoch();
        // What a worker does when an answer lands.
        f.epoch.fetch_add(1, Ordering::Relaxed);
        assert!(f.pending(), "a landed answer was not reported");
        assert_ne!(f.epoch(), seen);
        assert!(!f.pending(), "read, and nothing in flight");
    }

    /// The two halves of a tick, in the order every screen uses them: an
    /// arrival is reported once, and a request in flight is the short clock
    /// rather than an idle screen.
    #[test]
    fn a_tick_sees_an_arrival_once_and_stays_awake_for_what_is_in_flight() {
        let f = Fetcher::new("");
        let mut seen = 0;
        assert!(!f.landed(&mut seen), "nothing has landed");
        assert!(matches!(f.waiting(), Tick::Idle));
        f.refresh(Req::Json {
            path: "user".into(),
        });
        assert!(!f.landed(&mut seen), "asking is not an arrival");
        assert!(matches!(f.waiting(), Tick::Wake(d) if d == IN_FLIGHT));
        // What a worker does when an answer lands.
        f.settle();
        f.epoch.fetch_add(1, Ordering::Relaxed);
        // Not yet read, so still worth waking for.
        assert!(matches!(f.waiting(), Tick::Wake(_)));
        assert!(f.landed(&mut seen), "an arrival went unreported");
        assert_eq!(seen, 1);
        assert!(!f.landed(&mut seen), "one arrival was reported twice");
        assert!(matches!(f.waiting(), Tick::Idle));
    }

    /// A command's answer is whether THAT command worked. Sending it again
    /// takes the old answer down, where a refresh would have left it up to
    /// be read as the new one's; and nothing about it is kept or parsed.
    #[test]
    fn a_command_sent_again_does_not_answer_with_the_last_ones_result() {
        let f = Fetcher::new("roest1/dotfiles");
        let rerun = Req::Do {
            args: vec!["run".into(), "rerun".into(), "7".into()],
        };
        assert_eq!(rerun.key(), "do:run rerun 7");
        assert!(rerun.cache_path("roest1/dotfiles").is_none());
        assert!(!rerun.is_final());
        // Whatever gh printed, success is the answer.
        assert!(
            matches!(parse(&rerun, b"\xe2\x9c\x93 Requested rerun".to_vec()), Got::Json(v) if v.is_null())
        );

        f.seed(rerun.clone(), Got::Json(Arc::new(serde_json::Value::Null)));
        f.send(rerun.clone());
        assert!(f.flying(&rerun), "it was not sent");
        assert!(
            matches!(f.get(&rerun), Some(Got::Pending)),
            "the first rerun's answer is standing in for the second's"
        );
    }

    /// Only the immutable answers get a file. A run list is a question about
    /// now, and a live run's jobs are the thing being watched change -- caching
    /// either would show yesterday's CI with total confidence.
    #[test]
    fn only_what_cannot_change_is_written_to_disk() {
        let repo = "roest1/dotfiles";
        assert!(Req::Runs {
            query: "per_page=40".into()
        }
        .cache_path(repo)
        .is_none());
        assert!(Req::Jobs {
            run: 7,
            attempt: 1,
            persist: false
        }
        .cache_path(repo)
        .is_none());
        let jobs = Req::Jobs {
            run: 7,
            attempt: 2,
            persist: true,
        }
        .cache_path(repo)
        .expect("completed jobs are cached");
        assert!(
            jobs.ends_with("roest1/dotfiles/run-7-a2.jobs.json"),
            "{jobs:?}"
        );
        let log = Req::Log { job: 99 }
            .cache_path(repo)
            .expect("logs are cached");
        assert!(log.ends_with("roest1/dotfiles/job-99.log"), "{log:?}");
    }

    /// A final answer is written to disk, and a 304 has nothing to write.
    #[test]
    fn a_finished_runs_jobs_are_asked_for_whole() {
        let jobs = |persist| Req::Jobs {
            run: 1,
            attempt: 1,
            persist,
        };
        assert_eq!(
            jobs(true).key(),
            jobs(false).key(),
            "so a tag would be sent"
        );
        assert!(!jobs(true).is_polled());
        assert!(jobs(false).is_polled());
        assert!(!Req::Log { job: 1 }.is_polled());
    }
}
