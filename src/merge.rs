//! In-TUI pull request merge, branch update, and rule bypass.
//!
//! Replaces `Flow::Detach` (`gh pr merge`) so merging a pull request never
//! exits the TUI to answer `gh`'s interactive prompts and press Enter to come
//! back. Shared by both the Branches menu (`Merge PR #N`) and the Pull
//! Requests menu (`Merge`).
//!
//! Reads the pull request and the repository's merge settings in one answer
//! (`pull::Reader`), draws them as `pull::facts` does, and runs `gh pr merge`
//! or `gh pr update-branch` asynchronously through `Fetcher::send(Req::Do)`
//! after a two-key `y` confirmation. The command is in the corner
//! (`Screen::command`), gaining and losing words as the rows are changed.
//!
//! It sends no merge GitHub has already said it will refuse (`Merge::plain`):
//! that row says why, and the cursor starts on one that gets the pull request
//! further.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tui_core::{nav::Action, CommandLine, Flow, FooterItem, Pane, Row, Screen, Tick};

use crate::about::wrap;
use crate::gh::{Fetcher, Got, Maybe, Req, IN_FLIGHT};
use crate::keys::{key, note, said};
use crate::menu::{typed_words, Writes};
use crate::paint::{idx, GRN, GRY, OFF, ORG, RED};
use crate::pull::{across, Answer, Plain, Policy, Pull, Reader};

const SPINNER: [&str; 10] = [
    "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}",
    "\u{2807}", "\u{280f}",
];
const SPINNER_EVERY: Duration = IN_FLIGHT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Merge,
    Squash,
    Rebase,
}

impl Method {
    fn label(self) -> &'static str {
        match self {
            Method::Merge => "Merge commit",
            Method::Squash => "Squash and merge",
            Method::Rebase => "Rebase and merge",
        }
    }

    fn short(self) -> &'static str {
        match self {
            Method::Merge => "merge commit",
            Method::Squash => "squash",
            Method::Rebase => "rebase",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Method::Merge => "--merge",
            Method::Squash => "--squash",
            Method::Rebase => "--rebase",
        }
    }
}

/// The methods the repository's settings allow, merge commit first. One that
/// allows none is offered a merge commit, and GitHub says no.
fn allowed(policy: &Policy) -> Vec<Method> {
    let mut out = Vec::new();
    if policy.merge_commit {
        out.push(Method::Merge);
    }
    if policy.squash {
        out.push(Method::Squash);
    }
    if policy.rebase {
        out.push(Method::Rebase);
    }
    if out.is_empty() {
        out.push(Method::Merge);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Status,
    MethodHead,
    MethodOpt(Method),
    DeleteBranch,
    Bypass,
    /// The pull request's branch, checked out in the clone, where a conflict
    /// is resolved.
    Checkout,
    UpdateBranch,
    /// Merge by itself once nothing is in the way: `gh pr merge --auto`.
    AutoOn,
    AutoOff,
    MergeNow,
    Nothing,
}

/// What a `y` is waited on for: the row that asked, and what it sends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Armed {
    at: At,
    bypass: bool,
    req: Req,
}

#[derive(Debug, Clone)]
struct InFlight {
    /// The row that was asked about.
    at: At,
    verb: &'static str,
    done_msg: String,
    req: Req,
    started: Instant,
}

impl InFlight {
    fn spinner(&self) -> &'static str {
        let step = (self.started.elapsed().as_millis() / SPINNER_EVERY.as_millis()) as usize;
        SPINNER[step % SPINNER.len()]
    }
}

#[derive(Debug, Clone)]
enum Phase {
    Idle,
    Running(InFlight),
    Done(String),
    Failed(String),
}

pub struct Merge {
    repo: String,
    number: u64,
    /// The clone, for the one row that runs something there.
    dir: PathBuf,
    fetch: Arc<Fetcher>,
    writes: Writes,
    asked: bool,
    epoch_seen: u64,
    /// The pull request and the repository's merge settings, in one answer.
    reader: Reader,
    defaults_applied: bool,
    method_open: bool,
    method: Method,
    delete_branch: bool,
    bypass: bool,
    armed: Option<Armed>,
    phase: Phase,
    sel: usize,
    /// The row at `sel`, by name: an answer can add and remove rows above it.
    on: At,
    /// The row somebody put the cursor on. `None` while it is only where this
    /// screen put it, which a new answer may change.
    chosen: Option<At>,
    /// `sel` was changed here and the app has not been told.
    moved: bool,
    status: String,
}

impl Merge {
    pub fn open(repo: &str, number: u64, dir: &Path, fetch: Arc<Fetcher>, writes: Writes) -> Self {
        Self {
            repo: repo.to_string(),
            number,
            dir: dir.to_path_buf(),
            reader: Reader::new(repo, number, Arc::clone(&fetch), writes.clone()),
            fetch,
            writes,
            asked: false,
            epoch_seen: 0,
            defaults_applied: false,
            method_open: false,
            method: Method::Merge,
            delete_branch: false,
            bypass: false,
            armed: None,
            phase: Phase::Idle,
            sel: 0,
            on: At::Nothing,
            chosen: None,
            moved: false,
            status: String::new(),
        }
    }

    fn ensure_asked(&mut self) {
        if !std::mem::replace(&mut self.asked, true) {
            self.epoch_seen = self.fetch.epoch();
            self.reader.open();
        }
    }

    fn got(&self) -> Option<&Answer> {
        self.reader.got()
    }

    fn pr(&self) -> Option<&Pull> {
        self.got().map(|a| &a.pull)
    }

    fn allowed_methods(&self) -> Vec<Method> {
        self.got()
            .map(|a| allowed(&a.policy))
            .unwrap_or_else(|| vec![Method::Merge, Method::Squash, Method::Rebase])
    }

    fn can_bypass(&self) -> bool {
        self.got().is_some_and(Answer::offers_bypass)
    }

    fn bypassing(&self) -> bool {
        self.bypass && self.can_bypass()
    }

    /// What GitHub would do with the merge as the rows above it have it now.
    fn plain(&self) -> Plain {
        match self.pr().map(|p| p.standing().plain) {
            Some(Plain::Refused) if self.bypassing() => Plain::Merges,
            Some(plain) => plain,
            None => Plain::NotSaid,
        }
    }

    /// There is no answer to go by: none has come, the last one failed, or
    /// GitHub is still working out whether it can merge.
    fn waiting(&self) -> bool {
        self.pr()
            .is_none_or(|p| p.is_open() && p.standing().plain == Plain::NotSaid)
    }

    /// Where the cursor starts on a pull request GitHub will not merge: the row
    /// that brings the merge closer. `None` when nothing here does, and for one
    /// that can merge, whose form is read from the top.
    fn start(&self) -> Option<At> {
        let p = self.pr()?;
        if p.standing().plain != Plain::Refused {
            return None;
        }
        let best: &[At] = if p.conflicts() {
            &[At::Checkout]
        } else if p.merge_state == "BEHIND" {
            &[At::UpdateBranch, At::AutoOn, At::Bypass]
        } else {
            // `Update branch` may be a row here too, and lifts nothing that
            // blocks it.
            &[At::AutoOn, At::Bypass]
        };
        let layout = self.layout();
        best.iter().copied().find(|at| layout.contains(at))
    }

    /// Put the cursor where it belongs among the rows there are now: on the row
    /// somebody chose, else on `start`, else where it is.
    fn place(&mut self) {
        let layout = self.layout();
        let there = |at: &At| *at != At::Nothing && layout.contains(at);
        // A chosen row that is missing while GitHub is still working it out
        // may be back in two seconds, and the cursor with it.
        if !self.waiting() && !self.chosen.as_ref().is_some_and(there) {
            self.chosen = None;
        }
        let on = self
            .chosen
            .filter(there)
            .or_else(|| self.start())
            .or(Some(self.on).filter(there));
        let sel = on
            .and_then(|on| layout.iter().position(|at| *at == on))
            .unwrap_or(0);
        self.on = layout[sel];
        self.moved |= sel != self.sel;
        self.sel = sel;
    }

    /// Somebody is on row `sel`.
    fn choose(&mut self, sel: usize) {
        self.sel = sel;
        self.on = self.at(sel);
        self.chosen = Some(self.on).filter(|at| *at != At::Nothing);
    }

    fn sync(&mut self) {
        self.reader.sync();

        if let Some(policy) = self.got().map(|a| a.policy) {
            let allowed = allowed(&policy);
            if !std::mem::replace(&mut self.defaults_applied, true) {
                self.method = allowed[0];
                self.delete_branch = policy.delete_branch_on_merge;
            } else if !allowed.contains(&self.method) {
                self.method = allowed[0];
            }
        }

        if !self.waiting() && !self.can_bypass() {
            self.bypass = false;
        }

        // Has the command that was sent come back?
        if let Phase::Running(flight) = &self.phase {
            let landed = match self.fetch.get(&flight.req) {
                Some(Got::Pending) | None => None,
                Some(Got::Failed(e)) => Some(Phase::Failed(e)),
                Some(Got::Denied(d)) => Some(Phase::Failed(d.fix())),
                Some(_) => Some(Phase::Done(flight.done_msg.clone())),
            };
            if let Some(phase) = landed {
                self.phase = phase;
                // Failed too. A merge that could not delete the branch has
                // merged, and one refused for its commit needs the new one.
                self.reader.refresh();
            }
        }

        self.place();
        // The question was about the pull request as it was. If the same key
        // on the same row would now ask something else, or nothing, a `y`
        // would answer what nobody has read.
        if let Some(armed) = &self.armed {
            if self.asks(armed.at).as_ref() != Some(armed) {
                self.armed = None;
                self.status = format!("#{} changed on GitHub: nothing was sent.", self.number);
            }
        }
    }

    /// What `enter` on a row asks about, or `None` where it asks nothing: a
    /// setting, a row that is not there, a merge GitHub will not take.
    fn asks(&self, at: At) -> Option<Armed> {
        if !self.layout().contains(&at) {
            return None;
        }
        let bypass = at == At::MergeNow && self.bypassing();
        let req = match at {
            At::Checkout => Req::Exec {
                argv: self.checkout_argv(),
                dir: Some(self.dir.clone()),
            },
            At::UpdateBranch => Req::Do {
                args: self.update_args(),
            },
            At::AutoOn => Req::Do {
                args: self.auto_on_args(),
            },
            At::AutoOff => Req::Do {
                args: self.auto_off_args(),
            },
            At::MergeNow if self.plain() == Plain::Merges => Req::Do {
                args: self.merge_args(),
            },
            _ => return None,
        };
        Some(Armed { at, bypass, req })
    }

    /// `gh pr merge` with the method and the branch's fate, and `extra`
    /// before the repository.
    fn merge_with(&self, extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "pr".into(),
            "merge".into(),
            self.number.to_string(),
            self.method.flag().into(),
        ];
        if self.delete_branch {
            args.push("--delete-branch".into());
        } else {
            args.push("--delete-branch=false".into());
        }
        args.extend(extra.iter().map(|s| s.to_string()));
        args.push("--repo".into());
        args.push(self.repo.clone());
        args
    }

    fn merge_args(&self) -> Vec<String> {
        let mut extra = Vec::new();
        if self.bypassing() {
            extra.push("--admin");
        }
        let sha = self.pr().map(|p| p.head_oid.as_str()).unwrap_or_default();
        if !sha.is_empty() {
            extra.extend(["--match-head-commit", sha]);
        }
        self.merge_with(&extra)
    }

    fn auto_on_args(&self) -> Vec<String> {
        self.merge_with(&["--auto"])
    }

    fn auto_off_args(&self) -> Vec<String> {
        vec![
            "pr".into(),
            "merge".into(),
            self.number.to_string(),
            "--disable-auto".into(),
            "--repo".into(),
            self.repo.clone(),
        ]
    }

    fn update_args(&self) -> Vec<String> {
        vec![
            "pr".into(),
            "update-branch".into(),
            self.number.to_string(),
            "--repo".into(),
            self.repo.clone(),
        ]
    }

    /// The pull request menu's `Checkout locally`, word for word. It runs in the
    /// clone, because that is what `gh pr checkout` switches.
    fn checkout_argv(&self) -> Vec<String> {
        vec![
            "gh".into(),
            "pr".into(),
            "checkout".into(),
            self.number.to_string(),
            "--repo".into(),
            self.repo.clone(),
        ]
    }

    fn layout(&self) -> Vec<At> {
        let Some(a) = self.got() else {
            return vec![At::Nothing];
        };
        if !a.pull.is_open() {
            return vec![At::Status];
        }
        let mut out = vec![At::MethodHead];
        if self.method_open {
            for m in self.allowed_methods() {
                out.push(At::MethodOpt(m));
            }
        }
        out.push(At::DeleteBranch);
        if self.can_bypass() {
            out.push(At::Bypass);
        }
        out.push(At::Nothing); // spacer
        if a.pull.conflicts() {
            out.push(At::Checkout);
        }
        // Each only where GitHub has the button: see `Answer::offers_update`.
        if a.offers_update() {
            out.push(At::UpdateBranch);
        }
        if a.pull.can_stop_auto {
            out.push(At::AutoOff);
        } else if a.pull.can_auto {
            out.push(At::AutoOn);
        }
        out.push(At::MergeNow);
        out
    }

    fn at(&self, sel: usize) -> At {
        self.layout().get(sel).copied().unwrap_or(At::Nothing)
    }

    /// How the last command went, once it has. A refusal is every line `gh`
    /// said, wrapped: the first is why, and what to do instead comes after.
    fn outcome(&self, cols: u16) -> Vec<String> {
        match &self.phase {
            Phase::Idle | Phase::Running(_) => Vec::new(),
            Phase::Done(msg) => vec![format!("{GRN}\u{2713} {msg}{OFF}")],
            Phase::Failed(why) => why
                .lines()
                .flat_map(|l| wrap(l, across(cols)))
                .map(|l| format!("{RED}{l}{OFF}"))
                .collect(),
        }
    }

    /// `req` as typed at a shell, for the box in the corner.
    fn typed(req: &Req) -> Vec<String> {
        match req {
            Req::Exec { argv, dir } => typed_words(argv, dir.as_deref()),
            Req::Do { args } => {
                let mut full = vec!["gh".to_string()];
                full.extend(args.iter().cloned());
                typed_words(&full, None)
            }
            // Nothing else is sent from here: see `asks`.
            _ => Vec::new(),
        }
    }

    /// What the row under the cursor does, for the pane.
    fn note(&self, at: At) -> Vec<String> {
        let say = |lines: &[&str]| lines.iter().map(|l| l.to_string()).collect();
        match at {
            At::MethodHead | At::MethodOpt(_) => {
                say(&["Only methods enabled in this repository's settings are offered."])
            }
            At::DeleteBranch => say(&["Deletes the branch on GitHub once it has merged."]),
            At::Bypass => say(&[
                "Merges with --admin past failing checks or missing reviews,",
                "pinned to the head commit (--match-head-commit).",
            ]),
            At::Checkout => {
                let base = self.pr().map(|p| p.base.as_str()).unwrap_or_default();
                vec![
                    "Fetches its head and switches the clone at".into(),
                    crate::index::shown(&self.dir.to_string_lossy()),
                    format!("to it. Merge {base} into it there, and git names the files"),
                    "that conflict. GitHub does not say which they are.".into(),
                ]
            }
            At::UpdateBranch => say(&["Merges the base branch into this branch, on GitHub."]),
            At::AutoOn => say(&[
                "GitHub merges it by itself once its checks and reviews are in.",
                "Nothing merges now.",
            ]),
            At::AutoOff => say(&["It stays open until somebody merges it."]),
            At::MergeNow => match self.plain() {
                Plain::Merges if self.bypassing() => {
                    say(&["Merging past branch protection rules cannot be undone."])
                }
                Plain::Merges => Vec::new(),
                Plain::Refused => say(&["GitHub would refuse this merge, so enter sends nothing."]),
                Plain::NotSaid => say(&["GitHub has not said yet, so enter sends nothing."]),
            },
            At::Status | At::Nothing => Vec::new(),
        }
    }
}

/// See `Menu`'s.
impl Drop for Merge {
    fn drop(&mut self) {
        if let Phase::Running(flight) = &self.phase {
            let what = format!("{} #{}", flight.verb, self.number);
            crate::lost::leave(&self.fetch, &flight.req, &what);
        }
    }
}

impl Screen for Merge {
    fn title(&self) -> String {
        format!("merge \u{b7} {} #{}", self.repo, self.number)
    }

    fn focus(&mut self, sel: usize) {
        // The app says back where `place` put the cursor, which is nobody
        // moving it: a question is not withdrawn because its row has a new
        // number.
        if sel == self.sel {
            return;
        }
        self.choose(sel);
        self.armed = None;
        self.status.clear();
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn status(&self, cols: u16) -> String {
        self.reader.status(cols)
    }

    fn tick(&mut self) -> Tick {
        let landed = self.fetch.landed(&mut self.epoch_seen);
        if landed {
            self.sync();
        }
        if std::mem::take(&mut self.moved) {
            return Tick::Retarget;
        }
        if landed {
            return Tick::Changed;
        }
        // Never return `Tick::Changed` for spinner motion: `tui-core` handles
        // `Changed` with an immediate `continue` (no poll wait) and a full
        // `Clear(All)` pane redraw, which turns an unthrottled spinner into a
        // 100%-CPU flicker loop that also starves keyboard input. `Tick::Wake`
        // sleeps between frames and redraws only the rows and footer in place.
        if matches!(self.phase, Phase::Running(_)) {
            return Tick::Wake(SPINNER_EVERY);
        }
        // What a command said stops being believed with no answer in: the rows
        // change then, and the cursor and a pending `y` with them.
        if self.reader.ticked() {
            self.sync();
            return if std::mem::take(&mut self.moved) {
                Tick::Retarget
            } else {
                Tick::Changed
            };
        }
        match self.reader.clock() {
            Some(wait) => Tick::Wake(wait),
            None => self.fetch.waiting(),
        }
    }

    fn rows(&mut self) -> Vec<Row> {
        self.ensure_asked();
        if self.got().is_none() {
            self.sync();
        }
        let pr = match self.reader.answer() {
            Maybe::Cannot(why) => {
                return vec![Row::leaf("could not load pull request")
                    .detail(why.clone())
                    .badged("!", idx::RED)];
            }
            Maybe::Waiting => {
                return vec![Row::leaf("asking github\u{2026}")
                    .detail(format!("{} #{}", self.repo, self.number))];
            }
            Maybe::Got(a) => a.pull.clone(),
        };
        let standing = pr.standing();

        let running = match &self.phase {
            Phase::Running(flight) => Some(flight.at),
            _ => None,
        };
        let mut rows = Vec::new();
        for at in self.layout() {
            match at {
                At::Nothing => rows.push(Row::spacer()),
                At::Status => {
                    rows.push(
                        Row::leaf(format!("#{} {}", pr.number, pr.title))
                            .badged(standing.word, standing.colour),
                    );
                }
                At::MethodHead => {
                    let mut r = Row::leaf("Merge method").detail(self.method.short());
                    r.group = true;
                    r.expanded = self.method_open;
                    rows.push(r);
                }
                At::MethodOpt(m) => {
                    let mark = if m == self.method {
                        "\u{25cf}"
                    } else {
                        "\u{25cb}"
                    };
                    let mut r = Row::leaf(format!("{mark} {}", m.label()));
                    r.depth = 1;
                    rows.push(r);
                }
                At::DeleteBranch => {
                    let (badge, color) = if self.delete_branch {
                        ("[x]", idx::GRN)
                    } else {
                        ("[ ]", idx::DIM)
                    };
                    rows.push(
                        Row::leaf("Delete head branch")
                            .detail(if self.delete_branch {
                                "after merge"
                            } else {
                                "keep branch"
                            })
                            .badged(badge, color),
                    );
                }
                At::Bypass => {
                    let (badge, color) = if self.bypass {
                        ("[x]", idx::RED)
                    } else {
                        ("[ ]", idx::DIM)
                    };
                    rows.push(
                        Row::leaf("Bypass rules (--admin)")
                            .detail("requires admin")
                            .badged(badge, color),
                    );
                }
                At::Checkout => {
                    rows.push(Row::leaf("Checkout to resolve").detail("gh pr checkout"))
                }
                At::UpdateBranch => {
                    let behind = pr.behind.unwrap_or(0);
                    rows.push(
                        Row::leaf("Update branch")
                            .detail(format!("merge {} into {}", pr.base, pr.head))
                            .badged(format!("{behind} behind"), idx::YEL),
                    );
                }
                At::AutoOn => rows.push(
                    Row::leaf("Merge when ready")
                        .detail(format!("{} \u{b7} auto-merge", self.method.short())),
                ),
                At::AutoOff => rows.push(
                    Row::leaf("Stop auto-merge")
                        .detail("it is on")
                        .badged("auto", idx::GRN),
                ),
                At::MergeNow => {
                    let (badge, color) = if self.bypassing() {
                        ("bypass", idx::RED)
                    } else {
                        (standing.word, standing.colour)
                    };
                    // The pane has every reason, and a row has room for one.
                    let detail = match (self.plain(), standing.why.first()) {
                        (Plain::Refused | Plain::NotSaid, Some(why)) => why,
                        _ => self.method.short(),
                    };
                    rows.push(
                        Row::leaf(format!("Merge PR #{}", pr.number))
                            .detail(detail)
                            .badged(badge, color),
                    );
                }
            }
            // In place of what the row said: that was about before the `y`.
            if running == Some(at) {
                if let Some(row) = rows.last_mut() {
                    let word = self.writes.doing(self.number).unwrap_or("running\u{2026}");
                    row.badges = vec![(word.into(), idx::YEL)];
                }
            }
        }
        rows
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = crate::pull::pane(&self.reader, cols);
        let Some(a) = self.got() else {
            // How a merge went is still news when the read after it failed.
            let said = self.outcome(cols);
            if !said.is_empty() {
                lines.push(String::new());
                lines.extend(said);
            }
            return Pane { image: None, lines };
        };
        let pr = &a.pull;
        let mut said: Vec<String> = Vec::new();

        // Confirmation prompt, live progress, or result: first, since it is
        // what the last key was about.
        if let Some(armed) = &self.armed {
            let n = pr.number;
            let what = match armed.at {
                At::MergeNow => format!("merge #{n}"),
                At::Checkout => format!("check out #{n} in the clone"),
                At::UpdateBranch => format!("update branch for #{n}"),
                At::AutoOn => format!("have #{n} merge when it is ready"),
                At::AutoOff => format!("stop auto-merge for #{n}"),
                // `asks` answers for no other row.
                _ => String::new(),
            };
            said.push(if armed.bypass {
                format!(
                    "{RED}Cannot be undone.{OFF} {ORG}Press y to merge past the rules, any other key to cancel.{OFF}"
                )
            } else {
                format!("{ORG}Press y to {what}, any other key to cancel.{OFF}")
            });
        }
        if let Phase::Running(flight) = &self.phase {
            said.push(format!(
                "{ORG}{} #{}\u{2026}{OFF}",
                flight.verb, self.number
            ));
        }
        said.extend(self.outcome(cols));
        said.extend(wrap(&self.status, across(cols)));

        // What the row under the cursor does. Its command is in the corner.
        if pr.is_open() && self.armed.is_none() && self.status.is_empty() {
            let note = self.note(self.at(sel));
            said.extend(note.iter().map(|l| format!("{GRY}{l}{OFF}")));
        }

        if !said.is_empty() {
            lines.push(crate::paint::rule(cols));
            lines.extend(said);
        }
        lines.push(crate::paint::rule(cols));
        lines.extend(crate::pull::description(pr, cols));
        Pane { image: None, lines }
    }

    /// The `gh pr merge` this screen is putting together, which gains and
    /// loses words as the rows above are changed; on the rows that run
    /// something else, that. Amber on a row `enter` asks about.
    fn command(&self) -> Option<CommandLine> {
        if let Phase::Running(flight) = &self.phase {
            return Some(CommandLine::new(Self::typed(&flight.req)).acts(true));
        }
        if let Some(armed) = &self.armed {
            let line = CommandLine::new(Self::typed(&armed.req));
            return Some(line.acts(true).asks(true));
        }
        if !self.pr()?.is_open() {
            return None;
        }
        let (req, acts) = match self.asks(self.at(self.sel)) {
            Some(would) => (would.req, true),
            None => {
                let args = self.merge_args();
                (Req::Do { args }, false)
            }
        };
        Some(CommandLine::new(Self::typed(&req)).acts(acts))
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();

        // Two-key confirm: ONLY `y` acts, any other key withdraws.
        if let Some(armed) = self.armed.take() {
            if matches!(action, Action::Key('y')) {
                if matches!(self.phase, Phase::Running(_)) {
                    return Flow::Dirty;
                }
                let n = self.number;
                let (verb, done_msg) = match armed.at {
                    At::Checkout => (
                        "checking out",
                        format!(
                            "Checked out #{n} in {}",
                            crate::index::shown(&self.dir.to_string_lossy())
                        ),
                    ),
                    At::UpdateBranch => ("updating branch for", format!("Updated branch for #{n}")),
                    At::AutoOn => (
                        "turning on auto-merge for",
                        format!("#{n} merges when it is ready"),
                    ),
                    At::AutoOff => (
                        "stopping auto-merge for",
                        format!("Auto-merge is off for #{n}"),
                    ),
                    _ => (
                        "merging",
                        format!(
                            "Merged #{n} via {}{}",
                            self.method.short(),
                            if self.delete_branch {
                                " \u{b7} deleted branch"
                            } else {
                                ""
                            }
                        ),
                    ),
                };
                let req = armed.req;
                self.writes.send(&self.fetch, req.clone());
                self.phase = Phase::Running(InFlight {
                    at: armed.at,
                    verb,
                    done_msg,
                    req,
                    started: Instant::now(),
                });
                return Flow::Dirty;
            }
            return Flow::Dirty;
        }

        if matches!(self.phase, Phase::Running(_)) {
            return Flow::Continue;
        }

        // Looking at it, `o` and `r`, is not choosing the row.
        if matches!(
            action,
            Action::Activate | Action::Open | Action::Close | Action::Key(' ')
        ) {
            self.choose(sel);
        }

        match (action, self.at(sel)) {
            (Action::Activate, At::MethodHead) => {
                self.method_open = !self.method_open;
                Flow::Dirty
            }
            (Action::Open, At::MethodHead) if !self.method_open => {
                self.method_open = true;
                Flow::Dirty
            }
            (Action::Close, At::MethodHead) if self.method_open => {
                self.method_open = false;
                Flow::Dirty
            }
            (Action::Activate, At::MethodOpt(m)) => {
                self.method = m;
                self.method_open = false;
                self.choose(0);
                Flow::Retarget
            }
            (Action::Close, At::MethodOpt(_)) => {
                self.method_open = false;
                self.choose(0);
                Flow::Retarget
            }
            (Action::Activate | Action::Key(' '), At::DeleteBranch) => {
                self.delete_branch = !self.delete_branch;
                Flow::Dirty
            }
            (Action::Activate | Action::Key(' '), At::Bypass) => {
                self.bypass = !self.bypass;
                Flow::Dirty
            }
            (Action::Activate, at) if self.asks(at).is_some() => {
                self.armed = self.asks(at);
                Flow::Dirty
            }
            (Action::Activate, At::MergeNow) => {
                let why = self
                    .pr()
                    .map(|p| p.standing().why.join("; "))
                    .unwrap_or_default();
                self.status = format!("Nothing was sent: {why}.");
                Flow::Dirty
            }
            (Action::Key('o'), _) => {
                self.status = crate::browse(&format!(
                    "https://github.com/{}/pull/{}",
                    self.repo, self.number
                ));
                Flow::Dirty
            }
            (Action::Key('r'), _) => {
                self.reader.refresh();
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        if let Some(armed) = &self.armed {
            let what = match armed.at {
                _ if armed.bypass => {
                    return Some(vec![
                        note("cannot be undone"),
                        key("y", "merge past the rules"),
                        note("any other key cancels"),
                    ])
                }
                At::Checkout => "checkout",
                At::UpdateBranch => "update branch",
                At::AutoOn => "merge when ready",
                At::AutoOff => "stop auto-merge",
                _ => "merge",
            };
            return Some(vec![
                key("y", format!("confirm {what}")),
                note("any other key cancels"),
            ]);
        }
        if let Phase::Running(flight) = &self.phase {
            return Some(vec![note(format!(
                "{} {} #{}\u{2026}",
                flight.spinner(),
                flight.verb,
                self.number
            ))]);
        }
        let first = match self.at(self.sel) {
            At::MethodHead => Some(key("enter", "open/close")),
            At::MethodOpt(_) => {
                return Some(vec![key("enter", "pick method"), key("h", "collapse")])
            }
            At::DeleteBranch | At::Bypass => Some(key("enter/space", "toggle")),
            At::MergeNow if self.plain() == Plain::Refused => Some(note("it cannot merge yet")),
            At::MergeNow if self.plain() == Plain::NotSaid => Some(note("github has not said yet")),
            At::Checkout | At::UpdateBranch | At::AutoOn | At::AutoOff | At::MergeNow => {
                Some(key("enter", "ask to run"))
            }
            At::Status | At::Nothing => None,
        };
        let rest = [key("o", "browser")];
        Some(first.into_iter().chain(rest).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::unstyled;
    use crate::pull::tests::{seed, wire, wire_repo};
    use serde_json::{json, Value};

    const REPO: &str = "sam-dev/lighthouse";
    const CLONE: &str = "/clones/lighthouse";

    /// A pull request in `state` (GraphQL's word) for somebody who is an
    /// admin or not.
    fn seed_pr(fetch: &Fetcher, state: &str, admin: bool) {
        let v = wire_repo(json!({"viewerCanAdminister": admin}), |pr| match state {
            "MERGED" | "CLOSED" => pr["state"] = json!(state),
            other => pr["mergeStateStatus"] = json!(other),
        });
        seed(fetch, 214, v);
    }

    fn merge(fetch: &Arc<Fetcher>, writes: Writes) -> Merge {
        Merge::open(REPO, 214, Path::new(CLONE), Arc::clone(fetch), writes)
    }

    /// The screen once what was seeded has answered what it asks on opening.
    fn opened(fetch: &Arc<Fetcher>, writes: Writes) -> Merge {
        let mut m = merge(fetch, writes);
        m.rows();
        fetch.settle();
        m.sync();
        m
    }

    /// The same for an answer made by `change`.
    fn opened_on(repo: Value, change: impl FnOnce(&mut Value)) -> (Merge, Arc<Fetcher>) {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed(&fetch, 214, wire_repo(repo, change));
        (opened(&fetch, Writes::default()), fetch)
    }

    fn row(m: &Merge, at: At) -> usize {
        m.layout().iter().position(|a| *a == at).unwrap()
    }

    /// `y` on the row that merges.
    fn send_merge(m: &mut Merge) {
        let row = row(m, At::MergeNow);
        m.on_action(Action::Activate, row);
        m.on_action(Action::Key('y'), row);
        assert!(matches!(m.phase, Phase::Running(_)));
    }

    fn pane(m: &mut Merge, sel: usize) -> String {
        unstyled(&m.pane(sel, 80, 40).lines.join("\n"))
    }

    #[test]
    fn rows_and_at_agree_in_every_state() {
        let fetch = Arc::new(Fetcher::new(REPO));
        let writes = Writes::default();
        let mut m = merge(&fetch, writes);

        // Waiting
        let rows = m.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(m.at(0), At::Nothing);

        // Failed
        fetch.seed(m.reader.req(), Got::Failed("no route to host".into()));
        fetch.settle();
        m.sync();
        let failed = m.rows();
        assert_eq!(failed.len(), 1);
        assert_ne!(failed[0].label, rows[0].label);
        assert_eq!(m.at(0), At::Nothing);

        // Open, with every row there is, both collapsed and expanded dropdown.
        let every = wire(|pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            pr["baseRef"]["compare"]["behindBy"] = json!(2);
            pr["viewerCanUpdateBranch"] = json!(true);
            pr["viewerCanEnableAutoMerge"] = json!(true);
        });
        let conflicts = wire(|pr| pr["mergeStateStatus"] = json!("DIRTY"));
        let unknown = wire(|pr| pr["mergeStateStatus"] = json!("UNKNOWN"));
        let draft = wire(|pr| pr["isDraft"] = json!(true));
        let shapes = [
            (
                every,
                &[At::Bypass, At::UpdateBranch, At::AutoOn, At::MergeNow][..],
            ),
            (conflicts, &[At::Checkout, At::MergeNow]),
            (unknown, &[At::MergeNow]),
            (draft, &[At::MergeNow]),
        ];
        for (answer, offered) in shapes {
            seed(&fetch, 214, answer);
            m.sync();
            for at in offered {
                assert!(m.layout().contains(at), "{at:?} is not offered");
            }
            for open in [false, true] {
                m.method_open = open;
                let rows = m.rows();
                assert_eq!(rows.len(), m.layout().len());
                for (i, r) in rows.iter().enumerate() {
                    if !r.selectable {
                        assert_eq!(m.at(i), At::Nothing);
                    } else {
                        assert_ne!(m.at(i), At::Nothing, "row {i} ({}) -> Nothing", r.label);
                    }
                }
            }
        }

        // Merged
        seed_pr(&fetch, "MERGED", true);
        m.sync();
        let rows = m.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(m.at(0), At::Status);
    }

    #[test]
    fn defaults_to_merge_commit_and_respects_allowed_methods() {
        let (m, _) = opened_on(json!({}), |_| {});
        assert_eq!(m.method, Method::Merge);
        assert!(m.delete_branch);

        // When merge commit is disabled, falls back to first allowed method.
        let only_squash = json!({
            "mergeCommitAllowed": false, "rebaseMergeAllowed": false,
            "deleteBranchOnMerge": false});
        let (m2, _) = opened_on(only_squash, |_| {});
        assert_eq!(m2.method, Method::Squash);
        assert!(!m2.delete_branch);
        assert_eq!(m2.allowed_methods(), vec![Method::Squash]);
    }

    #[test]
    fn bypass_row_appears_only_when_a_rule_holds_it_and_somebody_may() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "CLEAN", true);
        let mut m = opened(&fetch, Writes::default());
        assert!(!m.layout().contains(&At::Bypass));

        seed_pr(&fetch, "BLOCKED", true);
        m.sync();
        assert!(m.layout().contains(&At::Bypass));

        // Behind as well: a rule holds it, and that can be merged past.
        seed_pr(&fetch, "BEHIND", true);
        m.sync();
        assert!(m.layout().contains(&At::Bypass));

        // Not an admin, and GitHub does not say they may either.
        seed_pr(&fetch, "BLOCKED", false);
        m.sync();
        assert!(!m.layout().contains(&At::Bypass));

        // Not an admin, and on a ruleset's bypass list.
        let (m, _) = opened_on(json!({"viewerCanAdminister": false}), |pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            pr["viewerCanMergeAsAdmin"] = json!(true);
        });
        assert!(m.layout().contains(&At::Bypass));

        // `--admin` merges past a rule and not past a conflict.
        let (m, _) = opened_on(json!({}), |pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            pr["mergeable"] = json!("CONFLICTING");
        });
        assert!(!m.layout().contains(&At::Bypass));
    }

    #[test]
    fn update_branch_is_a_row_only_where_github_has_the_button() {
        let behind = |pr: &mut Value| {
            pr["baseRef"]["compare"]["behindBy"] = json!(2);
            pr["viewerCanUpdateBranch"] = json!(true);
        };
        let (mut m, _) = opened_on(json!({"allowUpdateBranch": true}), behind);
        let at = row(&m, At::UpdateBranch);
        assert_eq!(m.rows()[at].badges[0].0, "2 behind");
        // The repository does not suggest it: the branch is as far behind,
        // the pane says so, and there is no row.
        let (mut m, _) = opened_on(json!({"allowUpdateBranch": false}), behind);
        assert!(!m.layout().contains(&At::UpdateBranch));
        assert!(pane(&mut m, 0).contains("2 behind"));
        // Up to date.
        let (m, _) = opened_on(json!({"allowUpdateBranch": true}), |_| {});
        assert!(!m.layout().contains(&At::UpdateBranch));
    }

    #[test]
    fn auto_merge_is_shown_and_can_be_stopped_or_started() {
        let (mut m, fetch) = opened_on(json!({}), |pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            pr["viewerCanDisableAutoMerge"] = json!(true);
            pr["autoMergeRequest"] =
                json!({"mergeMethod": "MERGE", "enabledBy": {"login": "github-actions"}});
        });
        assert!(pane(&mut m, 0).contains("auto-merge is on"));
        assert!(!m.layout().contains(&At::AutoOn));
        let off = row(&m, At::AutoOff);
        m.focus(off);
        m.on_action(Action::Activate, off);
        let asked = m.command().unwrap();
        assert!(asked.asks && asked.acts);
        assert_eq!(
            asked.words.join(" "),
            "gh pr merge 214 --disable-auto --repo sam-dev/lighthouse"
        );
        assert!(
            fetch
                .get(&Req::Do {
                    args: m.auto_off_args()
                })
                .is_none(),
            "sent before y"
        );
        m.on_action(Action::Key('y'), off);
        assert!(matches!(m.phase, Phase::Running(_)));

        // Off, and GitHub says it may be turned on: that row and not the other.
        let (mut m, _) = opened_on(json!({}), |pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            pr["viewerCanEnableAutoMerge"] = json!(true);
        });
        assert!(!m.layout().contains(&At::AutoOff));
        let on = row(&m, At::AutoOn);
        m.focus(on);
        assert_eq!(
            m.command().unwrap().words.join(" "),
            "gh pr merge 214 --merge --delete-branch --auto --repo sam-dev/lighthouse"
        );
        m.on_action(Action::Activate, on);
        m.on_action(Action::Key('x'), on);
        assert!(m.armed.is_none() && matches!(m.phase, Phase::Idle));
    }

    #[test]
    fn the_command_is_in_the_corner_and_follows_the_rows() {
        let (mut m, _) = opened_on(json!({}), |_| {});
        let line = |m: &Merge| m.command().unwrap();
        let said = line(&m).words.join(" ");
        assert_eq!(
            said,
            "gh pr merge 214 --merge --delete-branch --match-head-commit deadbeef12345678 \
             --repo sam-dev/lighthouse"
        );
        // Not in the pane as well.
        assert!(!pane(&mut m, 0).contains("gh pr merge"));
        // Looking at a setting is not about to run anything.
        assert!(!line(&m).acts);
        let delete = row(&m, At::DeleteBranch);
        m.focus(delete);
        m.on_action(Action::Activate, delete);
        assert!(line(&m)
            .words
            .contains(&"--delete-branch=false".to_string()));
        let now = row(&m, At::MergeNow);
        m.focus(now);
        assert!(line(&m).acts && !line(&m).asks);
        m.on_action(Action::Activate, now);
        assert!(line(&m).asks, "y has to reach this screen");
    }

    #[test]
    fn merge_requires_y_after_enter_and_marks_writes_on_completion() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "BLOCKED", true);
        let writes = Writes::default();
        let mut m = opened(&fetch, writes.clone());

        // Toggle bypass on.
        let bypass_row = row(&m, At::Bypass);
        assert!(matches!(
            m.on_action(Action::Activate, bypass_row),
            Flow::Dirty
        ));
        assert!(m.bypass);

        // Arm merge on MergeNow, then withdraw with another key.
        let merge_row = row(&m, At::MergeNow);
        assert!(matches!(
            m.on_action(Action::Activate, merge_row),
            Flow::Dirty
        ));
        assert!(m.armed.is_some());
        assert!(matches!(
            m.on_action(Action::Key('x'), merge_row),
            Flow::Dirty
        ));
        assert!(m.armed.is_none());

        // Arm again and confirm with `y`.
        m.on_action(Action::Activate, merge_row);
        let expected_args = m.merge_args();
        assert!(expected_args.contains(&"--merge".to_string()));
        assert!(expected_args.contains(&"--delete-branch".to_string()));
        assert!(expected_args.contains(&"--admin".to_string()));
        assert!(expected_args.contains(&"--match-head-commit".to_string()));
        assert!(expected_args.contains(&"deadbeef12345678".to_string()));
        assert!(expected_args.contains(&"--repo".to_string()));
        assert!(expected_args.contains(&"sam-dev/lighthouse".to_string()));

        assert!(matches!(
            m.on_action(Action::Key('y'), merge_row),
            Flow::Dirty
        ));
        assert!(matches!(m.phase, Phase::Running(_)));
        let said = m.rows()[merge_row].badges.clone();
        assert_eq!(said, [("merging\u{2026}".to_string(), idx::YEL)]);
        assert_eq!(writes.count(), 0, "not marked until GitHub confirms");

        // Land the Req::Do answer.
        fetch.seed(
            Req::Do {
                args: expected_args,
            },
            Got::Json(Arc::new(serde_json::Value::Null)),
        );
        m.sync();
        assert!(matches!(m.phase, Phase::Done(_)));
        assert_eq!(writes.count(), 1);
        // And it is merged, though what was read last says it is open.
        assert_eq!(m.pr().unwrap().standing().word, "\u{1f7e3} merged");
        writes.news_is_old();
        // The rows it lost come first, and are the first tick's.
        assert!(matches!(m.tick(), Tick::Retarget));
        // Then GitHub's word is back, and with it the rows: the cursor goes to one.
        assert!(matches!(m.tick(), Tick::Retarget));
        assert!(m.pr().unwrap().is_open(), "GitHub's own word is kept out");
        assert_eq!(
            Some(m.on),
            m.start(),
            "the cursor is left on a row that is gone"
        );
    }

    #[test]
    fn running_merge_wakes_on_a_timer_instead_of_spinning_changed() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "CLEAN", true);
        let mut m = opened(&fetch, Writes::default());

        let merge_row = row(&m, At::MergeNow);
        let expected_args = m.merge_args();
        m.on_action(Action::Activate, merge_row);
        m.on_action(Action::Key('y'), merge_row);
        assert!(matches!(m.phase, Phase::Running(_)));

        // Repeated ticks while in flight must return Wake(SPINNER_EVERY), never
        // Changed: tui-core treats Changed as an immediate Clear(All) + continue
        // with no poll wait, which causes severe flickering and freezes input.
        for _ in 0..5 {
            assert!(
                matches!(m.tick(), Tick::Wake(d) if d == SPINNER_EVERY),
                "expected Tick::Wake({SPINNER_EVERY:?}) while running"
            );
        }
        let foot = m.footer();
        assert!(
            SPINNER.iter().any(|s| foot.starts_with(s)),
            "expected spinner in footer: {foot:?}"
        );
        assert!(foot.contains("merging #214"), "unexpected footer: {foot:?}");

        // Once the worker lands the result, the screen says how it went.
        fetch.seed(
            Req::Do {
                args: expected_args,
            },
            Got::Json(Arc::new(serde_json::Value::Null)),
        );
        m.sync();
        assert!(matches!(m.phase, Phase::Done(_)));
        assert!(!SPINNER.iter().any(|s| m.footer().starts_with(s)));
    }

    #[test]
    fn opened_again_it_shows_the_pull_request_as_it_is_now() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "BLOCKED", true);
        let first = opened(&fetch, Writes::default());
        assert!(first.layout().contains(&At::Bypass));
        drop(first);

        // The checks passed meanwhile. What the fetcher remembers is the
        // blocked one, and the screen opened again is not to show it.
        let mut again = merge(&fetch, Writes::default());
        let rows = again.rows();
        assert_eq!(
            rows.len(),
            1,
            "the old rows are on show: {:?}",
            rows[0].label
        );
        assert!(
            rows[0].label.contains("asking github"),
            "{:?}",
            rows[0].label
        );
        assert!(fetch.flying(&again.reader.req()), "it did not ask again");
        seed_pr(&fetch, "CLEAN", true);
        fetch.settle();
        again.sync();
        assert!(!again.layout().contains(&At::Bypass));
        let now = row(&again, At::MergeNow);
        assert_eq!(again.rows()[now].badges[0].0, "ready");
    }

    #[test]
    fn after_a_merge_that_failed_the_pull_request_is_read_again() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "CLEAN", true);
        let mut m = opened(&fetch, Writes::default());
        let args = m.merge_args();
        send_merge(&mut m);

        // gh merged it and then could not delete the branch: it says failed.
        let why = "failed to delete remote branch fix/beam-drift";
        fetch.seed(Req::Do { args }, Got::Failed(why.into()));
        m.sync();
        assert!(matches!(m.phase, Phase::Failed(_)));
        assert!(fetch.flying(&m.reader.req()), "nothing asked how it is now");
        seed_pr(&fetch, "MERGED", true);
        fetch.settle();
        m.sync();
        assert_eq!(m.layout(), vec![At::Status], "the merge is still offered");
        let said = pane(&mut m, 0);
        assert!(said.contains("merged") && said.contains(why), "{said}");

        // And when that read fails as well, what the merge said is not lost.
        fetch.seed(m.reader.req(), Got::Failed("no route to host".into()));
        m.sync();
        let said = pane(&mut m, 0);
        assert!(
            said.contains("no route to host") && said.contains(why),
            "{said}"
        );
    }

    /// `sel` is where the app has the cursor. What it does with a tick.
    fn ticked(m: &mut Merge, sel: &mut usize) {
        if matches!(m.tick(), Tick::Retarget) {
            m.rows();
            *sel = m.initial_sel();
            m.focus(*sel);
        }
        assert_eq!(*sel, m.sel, "the app and the screen disagree on the row");
    }

    /// A new answer, landed as a worker lands one.
    fn answers(m: &mut Merge, sel: &mut usize, v: Value) {
        m.reader.refresh();
        crate::gh::probe::land(|_, _, _| Got::Json(Arc::new(v.clone())));
        ticked(m, sel);
    }

    fn in_state(state: &str) -> Value {
        wire(|pr| {
            pr["mergeStateStatus"] = json!(state);
            pr["viewerCanEnableAutoMerge"] = json!(matches!(state, "BLOCKED" | "BEHIND"));
            if state == "BEHIND" {
                pr["baseRef"]["compare"]["behindBy"] = json!(3);
                pr["viewerCanUpdateBranch"] = json!(true);
            }
        })
    }

    #[test]
    fn a_merge_github_would_refuse_is_not_armed_and_says_why() {
        type Change = fn(&mut Value);
        let change: [(Change, &str); 5] = [
            (|pr| pr["isDraft"] = json!(true), "a draft does not merge"),
            (
                |pr| pr["mergeable"] = json!("CONFLICTING"),
                "it conflicts with main",
            ),
            (
                |pr| {
                    pr["mergeStateStatus"] = json!("BLOCKED");
                    pr["reviewDecision"] = json!("CHANGES_REQUESTED");
                },
                "changes were requested",
            ),
            (
                |pr| pr["mergeStateStatus"] = json!("BEHIND"),
                "main has moved",
            ),
            (
                |pr| pr["mergeStateStatus"] = json!("UNKNOWN"),
                "github is working out whether it can merge",
            ),
        ];
        for (change, why) in change {
            let (mut m, _) = opened_on(json!({}), change);
            crate::gh::probe::commands();
            let now = row(&m, At::MergeNow);
            let detail = m.rows()[now].detail.clone().unwrap_or_default();
            assert!(detail.starts_with(why), "{detail:?} is not {why:?}");
            m.focus(now);
            assert!(!m.command().unwrap().acts, "{why}: the corner says it runs");
            m.on_action(Action::Activate, now);
            assert!(m.armed.is_none(), "{why}: armed");
            let said = pane(&mut m, now);
            assert!(said.contains(&format!("Nothing was sent: {why}")), "{said}");
            m.on_action(Action::Key('y'), now);
            assert!(crate::gh::probe::commands().is_empty(), "{why}: sent");
        }
        // Mergeable, with a check nobody requires failing: that is no refusal.
        let (mut m, _) = opened_on(json!({}), |pr| pr["mergeStateStatus"] = json!("UNSTABLE"));
        send_merge(&mut m);
    }

    #[test]
    fn the_bypass_ticked_arms_the_merge_and_unticked_does_not() {
        for state in ["BLOCKED", "BEHIND"] {
            let (mut m, _) = opened_on(json!({}), |pr| pr["mergeStateStatus"] = json!(state));
            let (tick, now) = (row(&m, At::Bypass), row(&m, At::MergeNow));
            m.on_action(Action::Activate, now);
            assert!(m.armed.is_none(), "{state}");
            m.on_action(Action::Key(' '), tick);
            m.on_action(Action::Activate, now);
            assert!(m.armed.as_ref().is_some_and(|a| a.bypass), "{state}");
            m.on_action(Action::Key('x'), now);
            m.on_action(Action::Key(' '), tick);
            m.on_action(Action::Activate, now);
            assert!(m.armed.is_none(), "{state}, unticked again");
        }
    }

    #[test]
    fn the_cursor_starts_on_the_row_that_will_work() {
        let starts = |change: fn(&mut Value)| {
            let (m, _) = opened_on(json!({}), change);
            m.at(m.initial_sel())
        };
        let behind = |pr: &mut Value| {
            pr["mergeStateStatus"] = json!("BEHIND");
            pr["baseRef"]["compare"]["behindBy"] = json!(3);
            pr["viewerCanUpdateBranch"] = json!(true);
            pr["viewerCanEnableAutoMerge"] = json!(true);
        };
        assert_eq!(starts(behind), At::UpdateBranch);
        // Somebody else's fork: it is behind and not the viewer's to update.
        assert_eq!(
            starts(|pr| {
                pr["mergeStateStatus"] = json!("BEHIND");
                pr["viewerCanEnableAutoMerge"] = json!(true);
            }),
            At::AutoOn
        );
        // Blocked and behind: updating it would leave it blocked.
        assert_eq!(
            starts(|pr| {
                pr["mergeStateStatus"] = json!("BLOCKED");
                pr["baseRef"]["compare"]["behindBy"] = json!(3);
                pr["viewerCanUpdateBranch"] = json!(true);
                pr["viewerCanEnableAutoMerge"] = json!(true);
            }),
            At::AutoOn
        );
        assert_eq!(
            starts(|pr| pr["mergeStateStatus"] = json!("BLOCKED")),
            At::Bypass
        );
        assert_eq!(
            starts(|pr| pr["mergeable"] = json!("CONFLICTING")),
            At::Checkout
        );
        // Nothing here helps, or it can merge: the top of the form.
        assert_eq!(starts(|pr| pr["isDraft"] = json!(true)), At::MethodHead);
        assert_eq!(starts(|_| {}), At::MethodHead);
    }

    #[test]
    fn the_app_is_told_where_the_cursor_starts() {
        let fetch = Arc::new(Fetcher::new(REPO));
        let mut m = merge(&fetch, Writes::default());
        let mut sel = 0;
        m.rows();
        m.focus(sel);
        crate::gh::probe::land(|_, _, _| Got::Json(Arc::new(in_state("BEHIND"))));
        ticked(&mut m, &mut sel);
        assert_eq!(m.at(sel), At::UpdateBranch);
    }

    #[test]
    fn a_new_answer_moves_the_cursor_only_where_nobody_has_put_it() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed(&fetch, 214, in_state("BEHIND"));
        let mut m = opened(&fetch, Writes::default());
        let mut sel = m.initial_sel();
        ticked(&mut m, &mut sel);
        assert_eq!(m.at(sel), At::UpdateBranch);

        // Nobody has touched it: it goes with the answer, and waits where it is
        // for one that is only "not yet".
        answers(&mut m, &mut sel, in_state("BLOCKED"));
        assert_eq!(m.at(sel), At::AutoOn);
        answers(&mut m, &mut sel, in_state("BEHIND"));
        assert_eq!(m.at(sel), At::UpdateBranch);

        // Somebody moved it. It stays on that row, whatever comes above it.
        sel = row(&m, At::MergeNow);
        m.focus(sel);
        for state in ["BLOCKED", "UNKNOWN", "CLEAN", "BEHIND", "DIRTY"] {
            answers(&mut m, &mut sel, in_state(state));
            assert_eq!(m.at(sel), At::MergeNow, "{state}");
        }

        // On a row GitHub takes away for as long as it is working it out.
        answers(&mut m, &mut sel, in_state("BLOCKED"));
        sel = row(&m, At::Bypass);
        m.focus(sel);
        m.on_action(Action::Key(' '), sel);
        answers(&mut m, &mut sel, in_state("UNKNOWN"));
        assert!(!m.layout().contains(&At::Bypass));
        answers(&mut m, &mut sel, in_state("BLOCKED"));
        assert_eq!(m.at(sel), At::Bypass);
        assert!(m.bypass, "unknown is not a no: the tick was dropped");

        // And one it takes away for good: back to where it would start.
        answers(&mut m, &mut sel, in_state("DIRTY"));
        assert_eq!(m.at(sel), At::Checkout);
        assert!(!m.bypass);
    }

    #[test]
    fn a_question_outlives_a_new_answer_only_if_it_is_still_the_same_question() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed(&fetch, 214, in_state("CLEAN"));
        let mut m = opened(&fetch, Writes::default());
        crate::gh::probe::commands();
        let mut sel = 0;
        ticked(&mut m, &mut sel);
        let ask = |m: &mut Merge, sel: &mut usize, at: At| {
            *sel = row(m, at);
            m.focus(*sel);
            m.on_action(Action::Activate, *sel);
            assert!(m.armed.is_some(), "{at:?} asks nothing: {}", m.status);
        };

        // The same pull request again: still asked, and the row may move.
        ask(&mut m, &mut sel, At::MergeNow);
        answers(&mut m, &mut sel, in_state("CLEAN"));
        assert!(m.armed.is_some());
        let behind = wire(|pr| {
            pr["baseRef"]["compare"]["behindBy"] = json!(3);
            pr["viewerCanUpdateBranch"] = json!(true);
        });
        answers(&mut m, &mut sel, behind);
        assert_eq!(sel, row(&m, At::MergeNow));
        assert!(m.armed.is_some(), "withdrawn because its row moved");
        m.on_action(Action::Key('x'), sel);

        // Pushed to, blocked, or not known any more: the `y` is for nothing.
        let pushed = || wire(|pr| pr["headRefOid"] = json!("0ff1ce"));
        for now in [pushed(), in_state("BLOCKED"), in_state("UNKNOWN")] {
            answers(&mut m, &mut sel, in_state("CLEAN"));
            ask(&mut m, &mut sel, At::MergeNow);
            answers(&mut m, &mut sel, now);
            assert!(m.armed.is_none());
            assert!(pane(&mut m, sel).contains("#214 changed on GitHub: nothing was sent."));
            m.on_action(Action::Key('y'), sel);
            assert!(crate::gh::probe::commands().is_empty());
        }

        // A row that is gone takes its question with it.
        answers(&mut m, &mut sel, in_state("BEHIND"));
        ask(&mut m, &mut sel, At::UpdateBranch);
        answers(&mut m, &mut sel, in_state("BLOCKED"));
        assert!(m.armed.is_none());
    }

    #[test]
    fn checkout_to_resolve_is_the_menus_checkout_in_the_clone() {
        let (mut m, fetch) = opened_on(json!({}), |pr| pr["mergeStateStatus"] = json!("DIRTY"));
        crate::gh::probe::commands();
        let at = row(&m, At::Checkout);
        assert_eq!(m.rows()[at].label, "Checkout to resolve");
        assert!(pane(&mut m, at).contains(CLONE));
        m.on_action(Action::Activate, at);
        let asked = m.command().unwrap();
        assert!(asked.asks && asked.acts);
        assert_eq!(
            asked.words.join(" "),
            "cd /clones/lighthouse && gh pr checkout 214 --repo sam-dev/lighthouse"
        );
        assert!(crate::gh::probe::commands().is_empty(), "sent before y");
        m.on_action(Action::Key('y'), at);
        let argv = ["gh", "pr", "checkout", "214", "--repo", REPO].map(String::from);
        assert_eq!(
            crate::gh::probe::commands(),
            [(argv.to_vec(), true)],
            "not in the clone"
        );
        let sent = Req::Exec {
            argv: argv.to_vec(),
            dir: Some(CLONE.into()),
        };
        fetch.seed(
            sent,
            Got::Failed("error: local changes\nsrc/lamp.rs".into()),
        );
        m.sync();
        let said = pane(&mut m, at);
        assert!(said.contains("local changes\nsrc/lamp.rs"), "{said}");

        // Nothing to resolve, no row.
        let (m, _) = opened_on(json!({}), |_| {});
        assert!(!m.layout().contains(&At::Checkout));
    }

    #[test]
    fn a_refusal_is_shown_whole_and_wrapped() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "CLEAN", true);
        let mut m = opened(&fetch, Writes::default());
        let args = m.merge_args();
        send_merge(&mut m);
        // What gh 2.106 says, whole.
        let why = "X Pull request sam-dev/lighthouse#214 is not mergeable: the base branch \
                   policy prohibits the merge.\n\
                   To have the pull request merged after all the requirements have been met, \
                   add the `--auto` flag.\n\
                   To use administrator privileges to immediately merge the pull request, add \
                   the `--admin` flag.";
        fetch.seed(Req::Do { args }, Got::Failed(why.into()));
        m.sync();
        for cols in [80u16, 40] {
            let lines = m.pane(0, cols, 40).lines;
            let said: Vec<String> = lines
                .iter()
                .filter(|l| l.starts_with(RED))
                .map(|l| unstyled(l))
                .collect();
            let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(words(&said.join(" ")), words(why), "at {cols}");
            let widest = said.iter().map(|l| l.chars().count()).max().unwrap();
            assert!(widest <= cols as usize, "{widest} cells in {cols}");
        }
    }

    #[test]
    fn github_not_having_decided_is_said_and_asked_again() {
        let (mut m, fetch) = opened_on(json!({}), |pr| {
            pr["mergeable"] = json!("UNKNOWN");
            pr["mergeStateStatus"] = json!("UNKNOWN");
        });
        let now = row(&m, At::MergeNow);
        assert_eq!(m.rows()[now].badges[0].0, "checking");
        assert!(pane(&mut m, now).contains("working out whether it can merge"));
        // A clock, not a key: the screen wakes by itself to ask.
        assert!(matches!(m.tick(), Tick::Wake(_)), "it went idle on unknown");
        seed_pr(&fetch, "CLEAN", true);
        m.reader.refresh();
        fetch.settle();
        m.sync();
        assert_eq!(m.rows()[now].badges[0].0, "ready");
        assert!(matches!(m.tick(), Tick::Wake(_)), "it stopped asking");
    }
}
