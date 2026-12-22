//! In-TUI pull request merge, branch update, and rule bypass.
//!
//! Replaces `Flow::Detach` (`gh pr merge`) so merging a pull request never
//! exits the TUI to answer `gh`'s interactive prompts and press Enter to come
//! back. Shared by both the Branches menu (`Merge PR #N`) and the Pull
//! Requests menu (`Merge`).
//!
//! Reads the repository's allowed merge methods (`GET repos/{owner}/{repo}`)
//! and the pull request's merge state (`GET repos/{owner}/{repo}/pulls/{N}`),
//! then runs `gh pr merge` or `gh pr update-branch` asynchronously through
//! `Fetcher::send(Req::Do)` after a two-key `y` confirmation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tui_core::{nav::Action, Flow, Pane, Row, Screen, Tick};

use crate::gh::{Fetcher, Got, Req, IN_FLIGHT};
use crate::menu::{wrap_argv, Writes};
use crate::paint::{idx, BOLD, DIM, GRN, GRY, OFF, ORG, PUR, RED, YEL};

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

#[derive(Debug, Clone, Deserialize)]
struct RepoPermissions {
    #[serde(default)]
    admin: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct RepoPolicy {
    #[serde(default = "yes")]
    allow_merge_commit: bool,
    #[serde(default = "yes")]
    allow_squash_merge: bool,
    #[serde(default = "yes")]
    allow_rebase_merge: bool,
    #[serde(default)]
    delete_branch_on_merge: bool,
    #[serde(default)]
    permissions: Option<RepoPermissions>,
}

fn yes() -> bool {
    true
}

impl RepoPolicy {
    fn admin(&self) -> bool {
        self.permissions.as_ref().is_some_and(|p| p.admin)
    }

    fn allowed_methods(&self) -> Vec<Method> {
        let mut out = Vec::new();
        if self.allow_merge_commit {
            out.push(Method::Merge);
        }
        if self.allow_squash_merge {
            out.push(Method::Squash);
        }
        if self.allow_rebase_merge {
            out.push(Method::Rebase);
        }
        if out.is_empty() {
            out.push(Method::Merge);
        }
        out
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RefSide {
    #[serde(rename = "ref")]
    name: String,
    #[serde(default)]
    sha: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PullDetail {
    number: u64,
    title: String,
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    mergeable: Option<bool>,
    #[serde(default)]
    mergeable_state: Option<String>,
    head: RefSide,
    base: RefSide,
}

impl PullDetail {
    fn is_open(&self) -> bool {
        self.state.eq_ignore_ascii_case("open") && !self.merged
    }

    fn state_label(&self) -> (&'static str, u8) {
        if self.merged {
            return ("\u{1f7e3} merged", idx::GRY);
        }
        if !self.is_open() {
            return ("closed", idx::GRY);
        }
        if self.draft {
            return ("draft", idx::GRY);
        }
        match self.mergeable_state.as_deref() {
            Some("clean") => ("ready", idx::GRN),
            Some("behind") => ("behind", idx::YEL),
            Some("blocked") => ("blocked", idx::YEL),
            Some("dirty") => ("conflicts", idx::RED),
            Some("unstable") => ("checks", idx::YEL),
            Some("draft") => ("draft", idx::GRY),
            _ if self.mergeable == Some(false) => ("conflicts", idx::RED),
            _ => ("open", idx::DIM),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Status,
    MethodHead,
    MethodOpt(Method),
    DeleteBranch,
    Bypass,
    UpdateBranch,
    MergeNow,
    Nothing,
}

#[derive(Debug, Clone)]
enum Armed {
    Merge { args: Vec<String>, bypass: bool },
    Update { args: Vec<String> },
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
    policy: Option<RepoPolicy>,
    policy_err: Option<String>,
    pr: Option<PullDetail>,
    pr_err: Option<String>,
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
            fetch,
            writes,
            asked: false,
            epoch_seen: 0,
            policy: None,
            policy_err: None,
            pr: None,
            pr_err: None,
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

    fn repo_req(&self) -> Req {
        Req::Json {
            path: format!("repos/{}", self.repo),
        }
    }

    fn pr_req(&self) -> Req {
        Req::Json {
            path: format!("repos/{}/pulls/{}", self.repo, self.number),
        }
    }

    fn ensure_asked(&mut self) {
        if !std::mem::replace(&mut self.asked, true) {
            self.epoch_seen = self.fetch.epoch();
            self.fetch.request(self.repo_req());
            // `refresh`, not `request`: what the fetcher remembers is from the
            // last time this was opened. A pull request whose checks had passed
            // since was still blocked here, and one pushed to since was refused
            // for its old commit.
            self.fetch.refresh(self.pr_req());
        }
    }

    /// The pull request as GitHub has it now, or nothing until that is in. One
    /// from before is not shown meanwhile: its rows are other rows.
    fn answered_pr(&self) -> Option<Got> {
        let req = self.pr_req();
        (!self.fetch.flying(&req)).then(|| self.fetch.get(&req))?
    }

    fn allowed_methods(&self) -> Vec<Method> {
        self.policy
            .as_ref()
            .map(RepoPolicy::allowed_methods)
            .unwrap_or_else(|| vec![Method::Merge, Method::Squash, Method::Rebase])
    }

    fn can_bypass(&self) -> bool {
        self.pr
            .as_ref()
            .is_some_and(|p| p.is_open() && p.mergeable_state.as_deref() == Some("blocked"))
            && self.policy.as_ref().is_some_and(RepoPolicy::admin)
    }

    fn sync(&mut self) {
        match self.fetch.get(&self.repo_req()) {
            Some(Got::Json(v)) => match RepoPolicy::deserialize(v.as_ref()) {
                Ok(p) => {
                    self.policy = Some(p);
                    self.policy_err = None;
                }
                Err(e) => self.policy_err = Some(format!("unreadable repo settings: {e}")),
            },
            Some(Got::Denied(d)) => self.policy_err = Some(d.fix()),
            Some(Got::Failed(e)) => self.policy_err = Some(e),
            _ => {}
        }

        match self.answered_pr() {
            Some(Got::Json(v)) => match PullDetail::deserialize(v.as_ref()) {
                Ok(p) => {
                    self.pr = Some(p);
                    self.pr_err = None;
                }
                Err(e) => self.pr_err = Some(format!("unreadable pull request: {e}")),
            },
            Some(Got::Denied(d)) => {
                self.pr = None;
                self.pr_err = Some(d.fix());
            }
            Some(Got::Failed(e)) => {
                self.pr = None;
                self.pr_err = Some(e);
            }
            _ => {}
        }

        if !self.defaults_applied {
            if let Some(p) = &self.policy {
                let allowed = p.allowed_methods();
                self.method = if allowed.contains(&Method::Merge) {
                    Method::Merge
                } else {
                    allowed[0]
                };
                self.delete_branch = p.delete_branch_on_merge;
                self.defaults_applied = true;
            }
        } else {
            let allowed = self.allowed_methods();
            if !allowed.contains(&self.method) {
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
                self.fetch.refresh(self.pr_req());
            }
        }
    }

    fn merge_args(&self) -> Vec<String> {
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
        if self.bypass && self.can_bypass() {
            args.push("--admin".into());
        }
        if let Some(sha) = self
            .pr
            .as_ref()
            .map(|p| p.head.sha.as_str())
            .filter(|s| !s.is_empty())
        {
            args.push("--match-head-commit".into());
            args.push(sha.to_string());
        }
        args.push("--repo".into());
        args.push(self.repo.clone());
        args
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
        if self.pr_err.is_some() || self.pr.is_none() {
            return vec![At::Nothing];
        }
        let pr = self.pr.as_ref().unwrap();
        if !pr.is_open() {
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
        out.push(At::UpdateBranch);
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

    fn display_cmd(args: &[String]) -> Vec<String> {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("gh".to_string());
        full.extend(args.iter().cloned());
        full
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
        self.fetch.waiting()
    }

    fn rows(&mut self) -> Vec<Row> {
        self.ensure_asked();
        if self.pr.is_none() && self.pr_err.is_none() {
            self.sync();
        }
        if let Some(e) = &self.pr_err {
            return vec![Row::leaf("could not load pull request")
                .detail(e.clone())
                .badged("!", idx::RED)];
        }
        let Some(pr) = self.pr.clone() else {
            return vec![Row::leaf("asking github\u{2026}")
                .detail(format!("repos/{}/pulls/{}", self.repo, self.number))];
        };

        let mut rows = Vec::new();
        for at in self.layout() {
            match at {
                At::Nothing => rows.push(Row::spacer()),
                At::Status => {
                    let (badge, color) = pr.state_label();
                    rows.push(
                        Row::leaf(format!("#{} {}", pr.number, pr.title)).badged(badge, color),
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
                    let behind = pr.mergeable_state.as_deref() == Some("behind");
                    let mut r = Row::leaf("Update branch").detail(if behind {
                        format!("merge {} into {}", pr.base.name, pr.head.name)
                    } else {
                        "sync with base".into()
                    });
                    if behind {
                        r = r.badged("behind", idx::YEL);
                    }
                    rows.push(r);
                }
                At::MergeNow => {
                    let (badge, color) = if self.bypass && self.can_bypass() {
                        ("bypass", idx::RED)
                    } else {
                        pr.state_label()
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
        let mut lines = Vec::new();
        let wide = (cols as usize).saturating_sub(2);
        if let Some(e) = &self.pr_err {
            lines.push(format!("{RED}{e}{OFF}"));
            // How a merge went is still news when the read after it failed.
            if let Some(said) = self.outcome() {
                lines.extend([String::new(), said]);
            }
            return Pane { image: None, lines };
        }
        let Some(pr) = &self.pr else {
            lines.push(format!(
                "{DIM}fetching pull request #{} and merge settings\u{2026}{OFF}",
                self.number
            ));
            return Pane { image: None, lines };
        };

        lines.push(format!("{BOLD}#{} {}{OFF}", pr.number, pr.title));
        lines.push(format!(
            "{GRY}{} \u{2192} {}{OFF}",
            pr.head.name, pr.base.name
        ));
        lines.push(crate::paint::rule(cols));

        let (state_text, state_colour) = pr.state_label();
        let state_ansi = match state_colour {
            idx::GRN => GRN,
            idx::RED => RED,
            idx::YEL => YEL,
            _ => GRY,
        };
        lines.push(format!("{:10} {state_ansi}{state_text}{OFF}", "state"));
        if !pr.head.sha.is_empty() {
            let short = &pr.head.sha[..pr.head.sha.len().min(7)];
            lines.push(format!("{:10} {GRY}{short}{OFF}", "head"));
        }
        if let Some(e) = &self.policy_err {
            lines.push(format!(
                "{:10} {YEL}repo settings unavailable ({e}){OFF}",
                "policy"
            ));
        }

        // Action-specific notes and exact command preview.
        if pr.is_open() {
            lines.push(String::new());
            match self.at(sel) {
                At::MethodHead | At::MethodOpt(_) => {
                    lines.push(format!("{BOLD}Merge method{OFF}"));
                    lines.push(
                        "Only methods enabled in this repository's settings are offered.".into(),
                    );
                    lines.push(format!("{DIM}enter expands/selects{OFF}"));
                }
                At::DeleteBranch => {
                    lines.push(format!("{BOLD}Delete head branch{OFF}"));
                    lines.push(
                        "Deletes the PR branch on GitHub (and locally if checked out) once merged."
                            .into(),
                    );
                    lines.push(format!("{DIM}enter or space toggles{OFF}"));
                }
                At::Bypass => {
                    lines.push(format!("{RED}Bypass branch protection rules{OFF}"));
                    lines.push(
                        "Merges with --admin past failing checks or missing reviews, pinned to"
                            .into(),
                    );
                    lines.push("the head commit shown above (--match-head-commit).".into());
                }
                At::UpdateBranch => {
                    let cmd = Self::display_cmd(&self.update_args());
                    lines.push(format!("{BOLD}Update branch{OFF}"));
                    lines.extend(
                        wrap_argv(&cmd, wide)
                            .into_iter()
                            .map(|l| format!("{PUR}{l}{OFF}")),
                    );
                    lines.push(String::new());
                    lines.push("Merges the base branch into this PR branch on GitHub.".into());
                }
                At::MergeNow => {
                    let cmd = Self::display_cmd(&self.merge_args());
                    lines.push(format!("{BOLD}Command{OFF}"));
                    lines.extend(
                        wrap_argv(&cmd, wide)
                            .into_iter()
                            .map(|l| format!("{PUR}{l}{OFF}")),
                    );
                    if self.bypass && self.can_bypass() {
                        lines.push(String::new());
                        lines.push(format!(
                            "{RED}Merging past branch protection rules cannot be undone.{OFF}"
                        ));
                    }
                }
                At::Status | At::Nothing => {}
            }
        }

        // Confirmation prompt, live progress, or result.
        if let Some(armed) = &self.armed {
            lines.push(String::new());
            match armed {
                Armed::Merge { bypass: true, .. } => {
                    lines.push(format!(
                        "{RED}Cannot be undone.{OFF} {ORG}Press y to merge past the rules, any other key to cancel.{OFF}"
                    ));
                }
                Armed::Merge { bypass: false, .. } => {
                    lines.push(format!(
                        "{ORG}Press y to merge #{}, any other key to cancel.{OFF}",
                        pr.number
                    ));
                }
                Armed::Update { .. } => {
                    lines.push(format!(
                        "{ORG}Press y to update branch for #{}, any other key to cancel.{OFF}",
                        pr.number
                    ));
                }
            }
        }

        if let Phase::Running(flight) = &self.phase {
            lines.push(String::new());
            lines.push(format!(
                "{ORG}{} #{}\u{2026}{OFF}",
                flight.verb, self.number
            ));
        }
        if let Some(said) = self.outcome() {
            lines.extend([String::new(), said]);
        }

        if !self.status.is_empty() {
            lines.push(String::new());
            lines.push(self.status.clone());
        }

        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();

        // Two-key confirm: ONLY `y` acts, any other key withdraws.
        if let Some(armed) = self.armed.take() {
            if matches!(action, Action::Key('y')) {
                if matches!(self.phase, Phase::Running(_)) {
                    return Flow::Dirty;
                }
                let (verb, done_msg, args) = match armed {
                    Armed::Merge { args, .. } => (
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
                        args,
                    ),
                    Armed::Update { args } => (
                        "updating branch for",
                        format!("Updated branch for #{}", self.number),
                        args,
                    ),
                };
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
                self.fetch.refresh(self.repo_req());
                self.fetch.refresh(self.pr_req());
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
            At::UpdateBranch | At::MergeNow => {
                "enter ask to run \u{b7} o browser \u{b7} r refresh".into()
            }
            At::Status | At::Nothing => "o browser \u{b7} r refresh".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scopes::Denied;

    fn seed_repo(
        fetch: &Fetcher,
        allow_merge: bool,
        allow_squash: bool,
        allow_rebase: bool,
        delete: bool,
        admin: bool,
    ) {
        fetch.seed(
            Req::Json {
                path: "repos/sam-dev/lighthouse".into(),
            },
            Got::Json(Arc::new(serde_json::json!({
                "allow_merge_commit": allow_merge,
                "allow_squash_merge": allow_squash,
                "allow_rebase_merge": allow_rebase,
                "delete_branch_on_merge": delete,
                "permissions": {"admin": admin}
            }))),
        );
    }

    fn seed_pr(fetch: &Fetcher, state: &str, merged: bool, mergeable_state: &str) {
        fetch.seed(
            Req::Json {
                path: "repos/sam-dev/lighthouse/pulls/214".into(),
            },
            Got::Json(Arc::new(serde_json::json!({
                "number": 214,
                "title": "Keep the beam level",
                "state": state,
                "draft": false,
                "merged": merged,
                "mergeable": true,
                "mergeable_state": mergeable_state,
                "head": {"ref": "fix/beam-drift", "sha": "deadbeef12345678"},
                "base": {"ref": "main"}
            }))),
        );
    }

    fn merge(fetch: &Arc<Fetcher>, writes: Writes) -> Merge {
        Merge::open("sam-dev/lighthouse", 214, Arc::clone(fetch), writes)
    }

    /// The screen once what was seeded has answered what it asks on opening.
    fn opened(fetch: &Arc<Fetcher>, writes: Writes) -> Merge {
        let mut m = merge(fetch, writes);
        m.rows();
        fetch.settle();
        m.sync();
        m
    }

    /// `y` on the row that merges.
    fn send_merge(m: &mut Merge) {
        let row = m.layout().iter().position(|a| *a == At::MergeNow).unwrap();
        m.on_action(Action::Activate, row);
        m.on_action(Action::Key('y'), row);
        assert!(matches!(m.phase, Phase::Running(_)));
    }

    #[test]
    fn rows_and_at_agree_in_every_state() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let writes = Writes::default();
        let mut m = merge(&fetch, writes);

        // Waiting
        let rows = m.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(m.at(0), At::Nothing);
        fetch.settle();

        // Denied
        fetch.seed(
            m.pr_req(),
            Got::Denied(Denied {
                accepted: vec!["repo".into()],
                suggest: "repo".into(),
            }),
        );
        m.sync();
        let denied = m.rows();
        assert_eq!(denied.len(), 1);
        assert_ne!(denied[0].label, rows[0].label);
        assert_eq!(m.at(0), At::Nothing);

        // Open, blocked, admin, both collapsed and expanded dropdown.
        seed_repo(&fetch, true, true, false, true, true);
        seed_pr(&fetch, "open", false, "blocked");
        m.sync();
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
        seed_pr(&fetch, "closed", true, "clean");
        m.sync();
        let rows = m.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(m.at(0), At::Status);
    }

    #[test]
    fn defaults_to_merge_commit_and_respects_allowed_methods() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch, true, true, true, true, false);
        seed_pr(&fetch, "open", false, "clean");
        let m = opened(&fetch, Writes::default());
        assert_eq!(m.method, Method::Merge);
        assert!(m.delete_branch);

        // When merge commit is disabled, falls back to first allowed method.
        let fetch2 = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch2, false, true, false, false, false);
        seed_pr(&fetch2, "open", false, "clean");
        let m2 = opened(&fetch2, Writes::default());
        assert_eq!(m2.method, Method::Squash);
        assert!(!m2.delete_branch);
        assert_eq!(m2.allowed_methods(), vec![Method::Squash]);
    }

    #[test]
    fn bypass_row_appears_only_when_blocked_and_admin() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch, true, true, true, false, true);
        seed_pr(&fetch, "open", false, "clean");
        let mut m = opened(&fetch, Writes::default());
        assert!(!m.layout().contains(&At::Bypass));

        seed_pr(&fetch, "open", false, "blocked");
        m.sync();
        assert!(m.layout().contains(&At::Bypass));

        // Non-admin never sees Bypass even when blocked.
        seed_repo(&fetch, true, true, true, false, false);
        m.sync();
        assert!(!m.layout().contains(&At::Bypass));
    }

    #[test]
    fn merge_requires_y_after_enter_and_marks_writes_on_completion() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch, true, true, true, true, true);
        seed_pr(&fetch, "open", false, "blocked");
        let writes = Writes::default();
        let mut m = opened(&fetch, writes.clone());

        // Toggle bypass on.
        let bypass_row = m.layout().iter().position(|a| *a == At::Bypass).unwrap();
        assert!(matches!(
            m.on_action(Action::Activate, bypass_row),
            Flow::Dirty
        ));
        assert!(m.bypass);

        // Arm merge on MergeNow, then withdraw with another key.
        let merge_row = m.layout().iter().position(|a| *a == At::MergeNow).unwrap();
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
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch, true, true, true, true, true);
        seed_pr(&fetch, "open", false, "blocked");
        let mut m = opened(&fetch, Writes::default());

        let merge_row = m.layout().iter().position(|a| *a == At::MergeNow).unwrap();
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

        // Once the worker lands the result and bumps epoch, tick() reports Changed once.
        fetch.seed(
            Req::Do {
                args: expected_args,
            },
            Got::Json(Arc::new(serde_json::Value::Null)),
        );
        m.epoch_seen = u64::MAX;
        assert!(matches!(m.tick(), Tick::Changed));
        assert!(matches!(m.phase, Phase::Done(_)));
        assert!(!matches!(m.tick(), Tick::Changed));
    }

    /// The fetcher is the repository's, so it still has what the last visit was
    /// told. Checks pass and commits land between two visits.
    #[test]
    fn opened_again_it_shows_the_pull_request_as_it_is_now() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch, true, true, true, false, true);
        seed_pr(&fetch, "open", false, "blocked");
        assert!(opened(&fetch, Writes::default()).can_bypass());

        let mut again = merge(&fetch, Writes::default());
        assert_eq!(again.rows()[0].label, "asking github\u{2026}");
        assert!(matches!(again.tick(), Tick::Wake(_)));

        seed_pr(&fetch, "open", false, "clean");
        fetch.settle();
        again.sync();
        assert!(!again.can_bypass());
        assert_eq!(again.pr.as_ref().unwrap().state_label().0, "ready");
    }

    /// `gh` merges and then deletes the branch, so it can fail having merged.
    #[test]
    fn after_a_merge_that_failed_the_pull_request_is_read_again() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        seed_repo(&fetch, true, true, true, true, true);
        seed_pr(&fetch, "open", false, "clean");
        let mut m = opened(&fetch, Writes::default());
        send_merge(&mut m);

        let why = "failed to delete remote branch";
        crate::gh::probe::land(|_, _, _| Got::Failed(why.into()));
        m.tick();
        assert!(matches!(m.phase, Phase::Failed(_)));
        assert!(fetch.flying(&m.pr_req()), "nothing asked how it is now");

        // That read failing too does not hide what the merge said.
        fetch.seed(m.pr_req(), Got::Failed("HTTP 502".into()));
        fetch.settle();
        m.sync();
        let said = m.pane(0, 80, 20).lines.join("\n");
        assert!(said.contains("HTTP 502") && said.contains(why), "{said}");

        seed_pr(&fetch, "closed", true, "unknown");
        m.sync();
        assert_eq!(m.layout(), vec![At::Status]);
        let said = m.pane(0, 80, 20).lines.join("\n");
        assert!(said.contains("merged") && said.contains(why), "{said}");
    }
}
