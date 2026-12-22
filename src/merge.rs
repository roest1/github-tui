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

use std::sync::Arc;
use std::time::{Duration, Instant};

use tui_core::{nav::Action, CommandLine, Flow, Pane, Row, Screen, Tick};

use crate::gh::{Fetcher, Got, Maybe, Req, IN_FLIGHT};
use crate::menu::{typed_words, Writes};
use crate::paint::{idx, GRN, GRY, OFF, ORG, RED};
use crate::pull::{Answer, Policy, Pull, Reader};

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
    UpdateBranch,
    /// Merge by itself once nothing is in the way: `gh pr merge --auto`.
    AutoOn,
    AutoOff,
    MergeNow,
    Nothing,
}

/// What a `y` is waited on for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Armed {
    Merge { args: Vec<String>, bypass: bool },
    Update { args: Vec<String> },
    AutoOn { args: Vec<String> },
    AutoOff { args: Vec<String> },
}

impl Armed {
    fn args(&self) -> &[String] {
        match self {
            Armed::Merge { args, .. }
            | Armed::Update { args }
            | Armed::AutoOn { args }
            | Armed::AutoOff { args } => args,
        }
    }
}

#[derive(Debug, Clone)]
struct InFlight {
    verb: &'static str,
    done_msg: String,
    args: Vec<String>,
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
    status: String,
}

impl Merge {
    pub fn open(repo: &str, number: u64, fetch: Arc<Fetcher>, writes: Writes) -> Self {
        Self {
            repo: repo.to_string(),
            number,
            reader: Reader::new(repo, number, Arc::clone(&fetch)),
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
        self.got().is_some_and(|a| a.pull.held() && a.policy.admin)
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

        if !self.can_bypass() {
            self.bypass = false;
        }

        // Check in-flight async write (`gh pr merge` or `gh pr update-branch`).
        if let Phase::Running(flight) = &self.phase {
            let req = Req::Do {
                args: flight.args.clone(),
            };
            let landed = match self.fetch.get(&req) {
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
        if self.bypass && self.can_bypass() {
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

    /// How the last command went, once it has.
    fn outcome(&self) -> Option<String> {
        match &self.phase {
            Phase::Idle | Phase::Running(_) => None,
            Phase::Done(msg) => Some(format!("{GRN}\u{2713} {msg}{OFF}")),
            Phase::Failed(why) => Some(format!("{RED}{why}{OFF}")),
        }
    }

    /// `args` as typed at a shell, for the box in the corner.
    fn typed(args: &[String]) -> Vec<String> {
        let mut full = vec!["gh".to_string()];
        full.extend(args.iter().cloned());
        typed_words(&full, None)
    }
}

/// See `Menu`'s.
impl Drop for Merge {
    fn drop(&mut self) {
        if let Phase::Running(flight) = &self.phase {
            let req = Req::Do {
                args: flight.args.clone(),
            };
            let what = format!("{} #{}", flight.verb, self.number);
            crate::lost::leave(&self.fetch, &req, &what);
        }
    }
}

impl Screen for Merge {
    fn title(&self) -> String {
        format!("merge \u{b7} {} #{}", self.repo, self.number)
    }

    fn focus(&mut self, sel: usize) {
        self.sel = sel;
        self.armed = None;
        self.status.clear();
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn tick(&mut self) -> Tick {
        if self.fetch.landed(&mut self.epoch_seen) {
            self.sync();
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
        // GitHub had not worked out yet whether it can merge: asked again
        // here, a few times, and then left to `r`.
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
                    let (badge, color) = if self.bypass && self.can_bypass() {
                        ("bypass", idx::RED)
                    } else {
                        (standing.word, standing.colour)
                    };
                    rows.push(
                        Row::leaf(format!("Merge PR #{}", pr.number))
                            .detail(self.method.short())
                            .badged(badge, color),
                    );
                }
            }
        }
        rows
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = crate::pull::pane(&self.reader, cols);
        let Some(a) = self.got() else {
            // How a merge went is still news when the read after it failed.
            if let Some(said) = self.outcome() {
                lines.extend([String::new(), said]);
            }
            return Pane { image: None, lines };
        };
        let pr = &a.pull;
        let mut said: Vec<String> = Vec::new();

        // Confirmation prompt, live progress, or result: first, since it is
        // what the last key was about.
        if let Some(armed) = &self.armed {
            said.push(match armed {
                Armed::Merge { bypass: true, .. } => format!(
                    "{RED}Cannot be undone.{OFF} {ORG}Press y to merge past the rules, any other key to cancel.{OFF}"
                ),
                Armed::Merge { bypass: false, .. } => format!(
                    "{ORG}Press y to merge #{}, any other key to cancel.{OFF}",
                    pr.number
                ),
                Armed::Update { .. } => format!(
                    "{ORG}Press y to update branch for #{}, any other key to cancel.{OFF}",
                    pr.number
                ),
                Armed::AutoOn { .. } => format!(
                    "{ORG}Press y to have #{} merge when it is ready, any other key to cancel.{OFF}",
                    pr.number
                ),
                Armed::AutoOff { .. } => format!(
                    "{ORG}Press y to stop auto-merge for #{}, any other key to cancel.{OFF}",
                    pr.number
                ),
            });
        }
        if let Phase::Running(flight) = &self.phase {
            said.push(format!(
                "{ORG}{} #{}\u{2026}{OFF}",
                flight.verb, self.number
            ));
        }
        said.extend(self.outcome());
        if !self.status.is_empty() {
            said.push(self.status.clone());
        }

        // What the row under the cursor does. Its command is in the corner.
        if pr.is_open() && self.armed.is_none() {
            let note: &[&str] = match self.at(sel) {
                At::MethodHead | At::MethodOpt(_) => {
                    &["Only methods enabled in this repository's settings are offered."]
                }
                At::DeleteBranch => &["Deletes the branch on GitHub once it has merged."],
                At::Bypass => &[
                    "Merges with --admin past failing checks or missing reviews,",
                    "pinned to the head commit (--match-head-commit).",
                ],
                At::UpdateBranch => &["Merges the base branch into this branch, on GitHub."],
                At::AutoOn => &[
                    "GitHub merges it by itself once its checks and reviews are in.",
                    "Nothing merges now.",
                ],
                At::AutoOff => &["It stays open until somebody merges it."],
                At::MergeNow if self.bypass && self.can_bypass() => {
                    &["Merging past branch protection rules cannot be undone."]
                }
                At::MergeNow | At::Status | At::Nothing => &[],
            };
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
            return Some(CommandLine::new(Self::typed(&flight.args)).acts(true));
        }
        if let Some(armed) = &self.armed {
            let line = CommandLine::new(Self::typed(armed.args()));
            return Some(line.acts(true).asks(true));
        }
        if !self.pr()?.is_open() {
            return None;
        }
        let (args, acts) = match self.at(self.sel) {
            At::UpdateBranch => (self.update_args(), true),
            At::AutoOn => (self.auto_on_args(), true),
            At::AutoOff => (self.auto_off_args(), true),
            At::MergeNow => (self.merge_args(), true),
            _ => (self.merge_args(), false),
        };
        Some(CommandLine::new(Self::typed(&args)).acts(acts))
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();

        // Two-key confirm: ONLY `y` acts, any other key withdraws.
        if let Some(armed) = self.armed.take() {
            if matches!(action, Action::Key('y')) {
                if matches!(self.phase, Phase::Running(_)) {
                    return Flow::Dirty;
                }
                let (verb, done_msg) = match &armed {
                    Armed::Merge { .. } => (
                        "merging",
                        format!(
                            "Merged #{} via {}{}",
                            self.number,
                            self.method.short(),
                            if self.delete_branch {
                                " \u{b7} deleted branch"
                            } else {
                                ""
                            }
                        ),
                    ),
                    Armed::Update { .. } => (
                        "updating branch for",
                        format!("Updated branch for #{}", self.number),
                    ),
                    Armed::AutoOn { .. } => (
                        "turning on auto-merge for",
                        format!("#{} merges when it is ready", self.number),
                    ),
                    Armed::AutoOff { .. } => (
                        "stopping auto-merge for",
                        format!("Auto-merge is off for #{}", self.number),
                    ),
                };
                let args = armed.args().to_vec();
                self.writes
                    .send(&self.fetch, Req::Do { args: args.clone() });
                self.phase = Phase::Running(InFlight {
                    verb,
                    done_msg,
                    args,
                    started: Instant::now(),
                });
                return Flow::Dirty;
            }
            return Flow::Dirty;
        }

        if matches!(self.phase, Phase::Running(_)) {
            return Flow::Continue;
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
                self.sel = 0;
                Flow::Retarget
            }
            (Action::Close, At::MethodOpt(_)) => {
                self.method_open = false;
                self.sel = 0;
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
            (Action::Activate, At::UpdateBranch) => {
                self.armed = Some(Armed::Update {
                    args: self.update_args(),
                });
                Flow::Dirty
            }
            (Action::Activate, At::AutoOn) => {
                self.armed = Some(Armed::AutoOn {
                    args: self.auto_on_args(),
                });
                Flow::Dirty
            }
            (Action::Activate, At::AutoOff) => {
                self.armed = Some(Armed::AutoOff {
                    args: self.auto_off_args(),
                });
                Flow::Dirty
            }
            (Action::Activate, At::MergeNow) => {
                self.armed = Some(Armed::Merge {
                    args: self.merge_args(),
                    bypass: self.bypass && self.can_bypass(),
                });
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
        if let Some(armed) = &self.armed {
            return match armed {
                Armed::Merge { bypass: true, .. } => {
                    "cannot be undone \u{b7} y merge past the rules \u{b7} any other key cancels"
                        .into()
                }
                Armed::Merge { bypass: false, .. } => {
                    "y confirm merge \u{b7} any other key cancels".into()
                }
                Armed::Update { .. } => {
                    "y confirm update branch \u{b7} any other key cancels".into()
                }
                Armed::AutoOn { .. } => {
                    "y confirm merge when ready \u{b7} any other key cancels".into()
                }
                Armed::AutoOff { .. } => {
                    "y confirm stop auto-merge \u{b7} any other key cancels".into()
                }
            };
        }
        if let Phase::Running(flight) = &self.phase {
            return format!(
                "{} {} #{}\u{2026}",
                flight.spinner(),
                flight.verb,
                self.number
            );
        }
        match self.at(self.sel) {
            At::MethodHead => "enter open/close \u{b7} o browser \u{b7} r refresh".into(),
            At::MethodOpt(_) => "enter pick method \u{b7} h collapse".into(),
            At::DeleteBranch | At::Bypass => {
                "enter/space toggle \u{b7} o browser \u{b7} r refresh".into()
            }
            At::UpdateBranch | At::AutoOn | At::AutoOff | At::MergeNow => {
                "enter ask to run \u{b7} o browser \u{b7} r refresh".into()
            }
            At::Status | At::Nothing => "o browser \u{b7} r refresh".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::unstyled;
    use crate::pull::tests::{seed, wire, wire_repo};
    use serde_json::{json, Value};

    const REPO: &str = "sam-dev/lighthouse";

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
        Merge::open(REPO, 214, Arc::clone(fetch), writes)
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
        seed(&fetch, 214, every);
        m.sync();
        for at in [At::Bypass, At::UpdateBranch, At::AutoOn, At::MergeNow] {
            assert!(m.layout().contains(&at), "{at:?} is not offered");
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
    fn bypass_row_appears_only_when_blocked_and_admin() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "CLEAN", true);
        let mut m = opened(&fetch, Writes::default());
        assert!(!m.layout().contains(&At::Bypass));

        seed_pr(&fetch, "BLOCKED", true);
        m.sync();
        assert!(m.layout().contains(&At::Bypass));

        // Behind as well: a rule holds it, and an admin may merge past that.
        seed_pr(&fetch, "BEHIND", true);
        m.sync();
        assert!(m.layout().contains(&At::Bypass));

        // Non-admin never sees Bypass even when blocked.
        seed_pr(&fetch, "BLOCKED", false);
        m.sync();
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
    }

    #[test]
    fn running_merge_wakes_on_a_timer_instead_of_spinning_changed() {
        let fetch = Arc::new(Fetcher::new(REPO));
        seed_pr(&fetch, "BLOCKED", true);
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
        assert!(matches!(m.tick(), Tick::Idle));
    }
}
