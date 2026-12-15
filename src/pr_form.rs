//! In-TUI pull request creation and editing form.
//!
//! Replaces `Flow::Detach` (`gh pr create` / `gh pr edit`) so creating or
//! editing a pull request never drops out of the TUI to answer `gh` prompts.
//! Uses `tui-core`'s centered `TextBox` modal (`Flow::Edit`) for title and
//! multi-line body editing, and runs `gh` asynchronously via
//! `Fetcher::send(Req::Exec)` after a two-key `y` confirmation.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tui_core::{nav::Action, Flow, Pane, Row, Screen, Tick};

use crate::about::wrap;
use crate::gh::{headline, Fetcher, Got, Req, IN_FLIGHT};
use crate::menu::{spinner, wrap_argv, Writes};
use crate::paint::{idx, BOLD, DIM, GRN, GRY, OFF, ORG, RED, YEL};

const SPINNER_EVERY: Duration = IN_FLIGHT;

#[derive(Debug, Clone, Deserialize)]
struct PrDetail {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
}

enum Mode {
    Create {
        dir: PathBuf,
        head: String,
        base: String,
        draft: bool,
    },
    Edit {
        number: u64,
        body_loaded: bool,
        body_error: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Head,
    Base,
    Title,
    Body,
    Draft,
    Submit,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asking {
    Head,
    Base,
    Title,
    Body,
}

struct Running {
    argv: Vec<String>,
    req: Req,
    started: Instant,
}

enum Outcome {
    Ok(Option<String>),
    Err(String),
}

pub struct PrForm {
    repo: String,
    fetch: Arc<Fetcher>,
    writes: Writes,
    epoch_seen: u64,
    mode: Mode,
    title: String,
    body: String,
    title_edited: bool,
    body_edited: bool,
    sel: usize,
    asking: Option<Asking>,
    armed: Option<Vec<String>>,
    /// What to know before the `y`. See `unpushed`.
    warning: Option<String>,
    running: Option<Running>,
    outcome: Option<Outcome>,
    status: String,
}

fn git_branch(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn detail_req(repo: &str, number: u64) -> Req {
    Req::Json {
        path: format!("repos/{repo}/pulls/{number}"),
    }
}

impl PrForm {
    /// Open an in-TUI form to create a new pull request.
    pub fn create(
        repo: &str,
        dir: &Path,
        head: Option<&str>,
        base: Option<&str>,
        fetch: Arc<Fetcher>,
        writes: Writes,
    ) -> Self {
        let head = head
            .map(str::to_string)
            .or_else(|| git_branch(dir, &["symbolic-ref", "--short", "HEAD"]))
            .unwrap_or_default();
        let base = base
            .map(str::to_string)
            .or_else(|| {
                git_branch(
                    dir,
                    &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
                )
                .map(|s| s.strip_prefix("origin/").unwrap_or(&s).to_string())
            })
            .unwrap_or_else(|| "main".into());
        Self {
            repo: repo.to_string(),
            epoch_seen: fetch.epoch(),
            fetch,
            writes,
            mode: Mode::Create {
                dir: dir.to_path_buf(),
                head,
                base,
                draft: false,
            },
            title: String::new(),
            body: String::new(),
            title_edited: false,
            body_edited: false,
            sel: 0,
            asking: None,
            armed: None,
            warning: None,
            running: None,
            outcome: None,
            status: String::new(),
        }
    }

    /// Open an in-TUI form to edit an existing pull request's title and body.
    pub fn edit(
        repo: &str,
        number: u64,
        current_title: &str,
        fetch: Arc<Fetcher>,
        writes: Writes,
    ) -> Self {
        // `refresh`, not `request`: what the fetcher remembers is from before
        // the last save, or is the failure that closing this and trying again
        // was meant to get past.
        fetch.refresh(detail_req(repo, number));
        let mut form = Self {
            repo: repo.to_string(),
            epoch_seen: fetch.epoch(),
            fetch,
            writes,
            mode: Mode::Edit {
                number,
                body_loaded: false,
                body_error: None,
            },
            title: current_title.to_string(),
            body: String::new(),
            title_edited: false,
            body_edited: false,
            sel: 0,
            asking: None,
            armed: None,
            warning: None,
            running: None,
            outcome: None,
            status: String::new(),
        };
        form.sync_detail();
        form
    }

    fn sync_detail(&mut self) {
        let Mode::Edit {
            number,
            body_loaded,
            body_error,
        } = &mut self.mode
        else {
            return;
        };
        // Until the answer just asked for is in, what is there is an old one.
        if *body_loaded || self.fetch.flying(&detail_req(&self.repo, *number)) {
            return;
        }
        match self.fetch.get(&detail_req(&self.repo, *number)) {
            Some(Got::Json(v)) => match PrDetail::deserialize(v.as_ref()) {
                Ok(d) => {
                    if !self.title_edited {
                        if let Some(t) = d.title {
                            self.title = t;
                        }
                    }
                    if !self.body_edited {
                        // GitHub keeps the line endings of whoever wrote it, and
                        // the text box has one kind.
                        self.body = d.body.unwrap_or_default().replace("\r\n", "\n");
                    }
                    *body_loaded = true;
                    *body_error = None;
                }
                Err(e) => *body_error = Some(e.to_string()),
            },
            Some(Got::Failed(why)) => *body_error = Some(why),
            Some(Got::Denied(d)) => *body_error = Some(crate::runs::denied(&d)),
            _ => {}
        }
    }

    /// Why the body cannot be opened yet. An empty box over a description that
    /// has not arrived reads as a pull request without one, and saving what was
    /// typed in it would replace what nobody was shown.
    fn body_unread(&self) -> Option<&'static str> {
        match &self.mode {
            Mode::Edit {
                body_loaded: false,
                body_error,
                ..
            } => Some(match body_error {
                Some(_) => "the current body could not be read \u{2014} r asks again",
                None => "the current body is still on its way",
            }),
            _ => None,
        }
    }

    fn layout(&self) -> Vec<At> {
        match &self.mode {
            Mode::Create { .. } => vec![
                At::Head,
                At::Base,
                At::Nothing,
                At::Title,
                At::Body,
                At::Draft,
                At::Nothing,
                At::Submit,
            ],
            Mode::Edit { .. } => vec![At::Title, At::Body, At::Nothing, At::Submit],
        }
    }

    fn at(&self, sel: usize) -> At {
        self.layout().get(sel).copied().unwrap_or(At::Nothing)
    }

    fn command_argv(&self) -> Result<(Vec<String>, Option<PathBuf>), String> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err("enter a title first".into());
        }
        match &self.mode {
            Mode::Create {
                dir,
                head,
                base,
                draft,
            } => {
                let head = head.trim();
                let base = base.trim();
                if head.is_empty() {
                    return Err("enter a head branch first".into());
                }
                if base.is_empty() {
                    return Err("enter a base branch first".into());
                }
                let mut argv = vec![
                    "gh".into(),
                    "pr".into(),
                    "create".into(),
                    "--repo".into(),
                    self.repo.clone(),
                    "--head".into(),
                    head.into(),
                    "--base".into(),
                    base.into(),
                    "--title".into(),
                    title.into(),
                    "--body".into(),
                    self.body.clone(),
                ];
                if *draft {
                    argv.push("--draft".into());
                }
                Ok((argv, Some(dir.clone())))
            }
            // Only what was changed here. Everything else on the pull request
            // is GitHub's to say, and what this form has for it can be missing:
            // a save before the body had loaded sent an empty one.
            Mode::Edit { number, .. } => {
                let mut argv = vec![
                    "gh".into(),
                    "pr".into(),
                    "edit".into(),
                    number.to_string(),
                    "--repo".into(),
                    self.repo.clone(),
                ];
                if self.title_edited {
                    argv.extend(["--title".into(), title.into()]);
                }
                if self.body_edited {
                    argv.extend(["--body".into(), self.body.clone()]);
                }
                if !self.title_edited && !self.body_edited {
                    return Err("nothing has been changed".into());
                }
                Ok((argv, None))
            }
        }
    }

    /// Said beside a create whose head branch this clone has not seen on
    /// GitHub. gh would offer to push it, and cannot: naming the branch with
    /// `--head` turns that off, and there is no terminal to ask on.
    fn unpushed(&self) -> Option<String> {
        let Mode::Create { dir, head, .. } = &self.mode else {
            return None;
        };
        // `owner:branch` is on somebody's fork.
        let head = head.trim();
        if head.contains(':') {
            return None;
        }
        let on_origin = format!("refs/remotes/origin/{head}");
        git_branch(dir, &["rev-parse", "--verify", "--quiet", &on_origin])
            .is_none()
            .then(|| format!("This clone has not seen {head} on origin. Push it first."))
    }

    fn send_submit(&mut self, argv: Vec<String>) {
        let dir = match &self.mode {
            Mode::Create { dir, .. } => Some(dir.clone()),
            Mode::Edit { .. } => None,
        };
        let req = Req::Exec {
            argv: argv.clone(),
            dir,
        };
        self.outcome = None;
        self.status.clear();
        self.writes.send(&self.fetch, req.clone());
        self.running = Some(Running {
            argv,
            req,
            started: Instant::now(),
        });
    }
}

fn body_summary(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "(empty)".into();
    }
    let lines = trimmed.lines().count();
    let chars = trimmed.chars().count();
    format!(
        "{lines} {} \u{b7} {chars} chars",
        if lines == 1 { "line" } else { "lines" }
    )
}

fn short_preview(s: &str, max_chars: usize) -> String {
    let flat = s.trim().replace(['\r', '\n'], " ");
    if flat.is_empty() {
        return "(required)".into();
    }
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let mut out: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}

impl Screen for PrForm {
    fn title(&self) -> String {
        match &self.mode {
            Mode::Create { .. } => format!("new pull request \u{b7} {}", self.repo),
            Mode::Edit { number, .. } => format!("edit PR #{number} \u{b7} {}", self.repo),
        }
    }

    fn focus(&mut self, sel: usize) {
        self.armed = None;
        self.status.clear();
        self.sel = sel;
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn tick(&mut self) -> Tick {
        let landed = self.fetch.landed(&mut self.epoch_seen);
        let mut changed = false;
        if landed {
            // Loaded, or failed: either way "loading" is over.
            let was = self.body_unread();
            self.sync_detail();
            changed = self.body_unread() != was;
        }
        if let Some(run) = self.running.as_ref() {
            match self.fetch.get(&run.req) {
                Some(Got::Json(v)) => {
                    let output = v.as_str().map(str::to_string);
                    self.running = None;
                    // Saved, so there is nothing left to save.
                    self.title_edited = false;
                    self.body_edited = false;
                    self.outcome = Some(Outcome::Ok(output));
                    return Tick::Changed;
                }
                Some(Got::Failed(why)) => {
                    self.running = None;
                    self.outcome = Some(Outcome::Err(why));
                    return Tick::Changed;
                }
                Some(Got::Denied(d)) => {
                    self.running = None;
                    self.outcome = Some(Outcome::Err(crate::runs::denied(&d)));
                    return Tick::Changed;
                }
                _ if changed => return Tick::Changed,
                _ => return Tick::Wake(SPINNER_EVERY),
            }
        }
        if changed {
            return Tick::Changed;
        }
        if matches!(
            self.mode,
            Mode::Edit {
                body_loaded: false,
                body_error: None,
                ..
            }
        ) {
            return self.fetch.waiting();
        }
        Tick::Idle
    }

    fn rows(&mut self) -> Vec<Row> {
        self.layout()
            .into_iter()
            .map(|at| match at {
                At::Nothing => Row::spacer(),
                At::Head => {
                    let detail = match &self.mode {
                        Mode::Create { head, .. } if !head.trim().is_empty() => head.clone(),
                        _ => "(required)".into(),
                    };
                    Row::leaf("Head branch").detail(detail)
                }
                At::Base => {
                    let detail = match &self.mode {
                        Mode::Create { base, .. } => base.clone(),
                        _ => String::new(),
                    };
                    Row::leaf("Base branch").detail(detail)
                }
                At::Title => Row::leaf("Title").detail(short_preview(&self.title, 32)),
                At::Body => {
                    let detail = match &self.mode {
                        Mode::Edit {
                            body_loaded: false,
                            body_error: None,
                            ..
                        } if !self.body_edited => "loading\u{2026}".into(),
                        Mode::Edit {
                            body_error: Some(_),
                            ..
                        } if !self.body_edited => "could not be read".into(),
                        _ => body_summary(&self.body),
                    };
                    Row::leaf("Body").detail(detail)
                }
                At::Draft => {
                    let draft = matches!(self.mode, Mode::Create { draft: true, .. });
                    let box_ = if draft { "[\u{2713}]" } else { "[ ]" };
                    Row::leaf(format!("{box_} Draft")).detail(if draft {
                        "draft pull request"
                    } else {
                        "ready for review"
                    })
                }
                At::Submit => match &self.mode {
                    Mode::Create { .. } => Row::leaf("Create pull request")
                        .detail("gh pr create")
                        .badged("create", idx::GRN),
                    Mode::Edit { .. } => Row::leaf("Save changes")
                        .detail("gh pr edit")
                        .badged("save", idx::GRN),
                },
            })
            .collect()
    }

    fn pane(&mut self, _sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = Vec::new();
        let wide = (cols as usize).saturating_sub(4);

        match &self.mode {
            Mode::Create {
                head, base, draft, ..
            } => {
                let kind = if *draft {
                    "draft pull request"
                } else {
                    "pull request"
                };
                lines.push(format!("{BOLD}New {kind}{OFF}"));
                lines.push(format!(
                    "{GRY}{}  \u{2190}  {}{OFF}",
                    if base.is_empty() { "?" } else { base },
                    if head.is_empty() { "?" } else { head }
                ));
            }
            Mode::Edit { number, .. } => {
                lines.push(format!("{BOLD}Pull request #{number}{OFF}"));
                lines.push(format!("{GRY}{}{OFF}", self.repo));
            }
        }
        lines.push(crate::paint::rule(cols));

        if let Some(run) = &self.running {
            lines.push(format!("{ORG}Submitting in github-tui\u{2026}{OFF}"));
            lines.push(String::new());
            for l in wrap_argv(&run.argv, wide) {
                lines.push(format!("  {DIM}{l}{OFF}"));
            }
            return Pane { image: None, lines };
        }

        if let Some(argv) = &self.armed {
            lines.push(format!("{ORG}About to run:{OFF}"));
            lines.push(String::new());
            for l in wrap_argv(argv, wide) {
                lines.push(format!("  {BOLD}{l}{OFF}"));
            }
            lines.push(String::new());
            if let Some(warning) = &self.warning {
                lines.extend(
                    wrap(warning, wide)
                        .into_iter()
                        .map(|l| format!("{YEL}{l}{OFF}")),
                );
                lines.push(String::new());
            }
            lines.push(format!(
                "{ORG}y{OFF} to go ahead \u{b7} any other key cancels"
            ));
            return Pane { image: None, lines };
        }

        if let Some(outcome) = &self.outcome {
            match outcome {
                Outcome::Ok(out) => {
                    let msg = match &self.mode {
                        Mode::Create { .. } => "Pull request created",
                        Mode::Edit { .. } => "Pull request updated",
                    };
                    lines.push(format!("{GRN}\u{2713} {msg}{OFF}"));
                    if let Some(url) = out {
                        for l in wrap(url, wide) {
                            lines.push(format!("  {GRY}{l}{OFF}"));
                        }
                    }
                    lines.push(String::new());
                }
                Outcome::Err(why) => {
                    lines.push(format!("{RED}\u{2717} Failed{OFF}"));
                    for l in why.lines().flat_map(|l| wrap(l, wide)) {
                        lines.push(format!("  {RED}{l}{OFF}"));
                    }
                    lines.push(String::new());
                }
            }
        }

        if let Mode::Edit {
            body_error: Some(why),
            ..
        } = &self.mode
        {
            lines.push(format!("{YEL}Could not load current body: {why}{OFF}"));
            lines.push(String::new());
        }

        lines.push(format!("{GRY}Title{OFF}"));
        if self.title.trim().is_empty() {
            lines.push(format!("  {DIM}(press enter on Title to write one){OFF}"));
        } else {
            for l in wrap(&self.title, wide) {
                lines.push(format!("  {BOLD}{l}{OFF}"));
            }
        }
        lines.push(String::new());

        lines.push(format!("{GRY}Body{OFF}"));
        if self.body.trim().is_empty() {
            let hint = match &self.mode {
                Mode::Edit {
                    body_loaded: false,
                    body_error: None,
                    ..
                } if !self.body_edited => "loading current body\u{2026}",
                Mode::Edit {
                    body_error: Some(_),
                    ..
                } if !self.body_edited => "(not known \u{2014} r asks again)",
                _ => "(empty — press enter on Body to open the multiline textbox)",
            };
            lines.push(format!("  {DIM}{hint}{OFF}"));
        } else {
            for para in self.body.lines() {
                if para.trim().is_empty() {
                    lines.push(String::new());
                } else {
                    for l in wrap(para, wide) {
                        lines.push(format!("  {l}"));
                    }
                }
            }
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        if self.running.is_some() {
            return Flow::Continue;
        }
        if let Some(argv) = self.armed.take() {
            return match action {
                Action::Key('y') | Action::Key('Y') => {
                    self.send_submit(argv);
                    Flow::Dirty
                }
                _ => Flow::Dirty,
            };
        }
        match (action, self.at(sel)) {
            (Action::Activate, At::Head) => {
                if let Mode::Create { head, .. } = &self.mode {
                    self.asking = Some(Asking::Head);
                    return Flow::Ask {
                        label: "head branch".into(),
                        initial: head.clone(),
                    };
                }
                Flow::Continue
            }
            (Action::Activate, At::Base) => {
                if let Mode::Create { base, .. } = &self.mode {
                    self.asking = Some(Asking::Base);
                    return Flow::Ask {
                        label: "base branch".into(),
                        initial: base.clone(),
                    };
                }
                Flow::Continue
            }
            (Action::Activate, At::Title) => {
                self.asking = Some(Asking::Title);
                Flow::Edit {
                    title: "Pull request title".into(),
                    initial: self.title.clone(),
                    multiline: false,
                    masked: false,
                    max_len: Some(256),
                }
            }
            (Action::Activate, At::Body) => {
                if let Some(why) = self.body_unread() {
                    self.status = why.into();
                    return Flow::Dirty;
                }
                self.asking = Some(Asking::Body);
                Flow::Edit {
                    title: "Pull request body".into(),
                    initial: self.body.clone(),
                    multiline: true,
                    masked: false,
                    max_len: None,
                }
            }
            (Action::Activate | Action::Key(' '), At::Draft) => {
                if let Mode::Create { draft, .. } = &mut self.mode {
                    *draft = !*draft;
                    return Flow::Dirty;
                }
                Flow::Continue
            }
            (Action::Activate, At::Submit) => match self.command_argv() {
                Ok((argv, _)) => {
                    self.warning = self.unpushed();
                    self.armed = Some(argv);
                    Flow::Dirty
                }
                Err(why) => {
                    self.status = why;
                    Flow::Dirty
                }
            },
            (Action::Key('r'), _) => {
                let Mode::Edit {
                    number,
                    body_loaded: false,
                    body_error,
                } = &mut self.mode
                else {
                    return Flow::Continue;
                };
                *body_error = None;
                self.fetch.refresh(detail_req(&self.repo, *number));
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn answered(&mut self, text: Option<String>) -> Flow {
        let Some(field) = self.asking.take() else {
            return Flow::Continue;
        };
        let Some(text) = text else {
            return Flow::Dirty;
        };
        match field {
            Asking::Head => {
                if let Mode::Create { head, .. } = &mut self.mode {
                    *head = text.trim().to_string();
                }
            }
            Asking::Base => {
                if let Mode::Create { base, .. } = &mut self.mode {
                    *base = text.trim().to_string();
                }
            }
            Asking::Title => {
                let title = text.trim();
                self.title_edited |= title != self.title;
                self.title = title.to_string();
            }
            Asking::Body => {
                self.body_edited |= text != self.body;
                self.body = text;
            }
        }
        Flow::Dirty
    }

    fn footer(&self) -> String {
        if let Some(run) = &self.running {
            let spin = spinner(run.started);
            return format!("{spin} submitting\u{2026}");
        }
        if self.armed.is_some() {
            return "y to go ahead \u{b7} any other key cancels".into();
        }
        if !self.status.is_empty() {
            return self.status.clone();
        }
        if let Some(outcome) = &self.outcome {
            return match outcome {
                Outcome::Ok(_) => "\u{2713} saved \u{b7} - back".into(),
                Outcome::Err(why) => format!("\u{2717} {}", headline(why)),
            };
        }
        match self.at(self.sel) {
            At::Title | At::Body => "enter opens textbox".into(),
            At::Draft => "enter or space toggles draft".into(),
            At::Submit => "enter asks, then y submits in-TUI".into(),
            _ => "enter edits".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLUG: &str = "roest1/dotfiles";

    #[test]
    fn create_form_requires_title_and_submits_in_tui_after_confirm() {
        let fetch = Arc::new(Fetcher::new(SLUG));
        let writes = Writes::default();
        let mut f = PrForm::create(
            SLUG,
            Path::new("/tmp"),
            Some("feat/test"),
            Some("main"),
            fetch.clone(),
            writes.clone(),
        );
        let submit = f.layout().iter().position(|a| *a == At::Submit).unwrap();
        let title_row = f.layout().iter().position(|a| *a == At::Title).unwrap();
        let body_row = f.layout().iter().position(|a| *a == At::Body).unwrap();
        let draft_row = f.layout().iter().position(|a| *a == At::Draft).unwrap();

        // Empty title is refused before arming.
        assert!(matches!(f.on_action(Action::Activate, submit), Flow::Dirty));
        assert!(f.armed.is_none());
        assert!(f.footer().contains("title"));

        // Edit title & body through Flow::Edit modals.
        assert!(matches!(
            f.on_action(Action::Activate, title_row),
            Flow::Edit {
                multiline: false,
                masked: false,
                ..
            }
        ));
        f.answered(Some("Add textbox".into()));
        assert!(matches!(
            f.on_action(Action::Activate, body_row),
            Flow::Edit {
                multiline: true,
                masked: false,
                ..
            }
        ));
        f.answered(Some("Line 1\nLine 2".into()));
        assert!(matches!(
            f.on_action(Action::Key(' '), draft_row),
            Flow::Dirty
        ));

        // Submit arms `y` confirm, then runs in-TUI without detaching.
        crate::gh::probe::commands();
        assert!(matches!(f.on_action(Action::Activate, submit), Flow::Dirty));
        assert!(f.armed.is_some());
        assert!(matches!(f.on_action(Action::Key('y'), submit), Flow::Dirty));
        assert!(f.running.is_some());
        let sent = crate::gh::probe::commands();
        let (argv, placed) = sent.into_iter().last().expect("gh pr create sent");
        assert!(placed);
        assert!(argv.windows(2).any(|w| w == ["--repo", SLUG]));
        assert!(argv.windows(2).any(|w| w == ["--title", "Add textbox"]));
        assert!(argv.windows(2).any(|w| w == ["--body", "Line 1\nLine 2"]));
        assert!(argv.iter().any(|a| a == "--draft"));

        crate::gh::probe::land(|_, _, _| {
            Got::Json(Arc::new(serde_json::Value::String(
                "https://github.com/roest1/dotfiles/pull/99".into(),
            )))
        });
        assert!(matches!(f.tick(), Tick::Changed));
        assert_eq!(writes.count(), 1);
        assert!(f.pane(0, 80, 30).lines.join("\n").contains("pull/99"));
    }

    fn argv_sent(f: &mut PrForm) -> Option<Vec<String>> {
        let submit = f.layout().iter().position(|a| *a == At::Submit).unwrap();
        crate::gh::probe::commands();
        f.on_action(Action::Activate, submit);
        f.on_action(Action::Key('y'), submit);
        crate::gh::probe::commands().into_iter().last().map(|s| s.0)
    }

    fn write(f: &mut PrForm, at: At, text: &str) {
        let row = f.layout().iter().position(|a| *a == at).unwrap();
        assert!(matches!(
            f.on_action(Action::Activate, row),
            Flow::Edit { .. }
        ));
        f.answered(Some(text.into()));
    }

    fn editing() -> (PrForm, Arc<Fetcher>, Writes) {
        let fetch = Arc::new(Fetcher::new(SLUG));
        let writes = Writes::default();
        let f = PrForm::edit(SLUG, 42, "Old title", fetch.clone(), writes.clone());
        (f, fetch, writes)
    }

    fn loads(f: &mut PrForm, title: &str, body: &str) {
        let pr = serde_json::json!({ "title": title, "body": body });
        crate::gh::probe::land(|_, _, _| Got::Json(Arc::new(pr.clone())));
        f.tick();
    }

    /// Opened on what is there now, and only what was changed is sent back.
    #[test]
    fn an_edit_sends_the_fields_that_were_changed() {
        let (mut f, _, _) = editing();
        loads(&mut f, "Old title", "one\r\ntwo");
        assert_eq!(f.body, "one\ntwo");
        assert_eq!(argv_sent(&mut f), None, "there was nothing to save");
        f.on_action(Action::Activate, 3);
        assert!(f.footer().contains("nothing"), "{}", f.footer());
        // Opened, read, and saved as it was is not a change either.
        write(&mut f, At::Body, "one\ntwo");
        assert_eq!(argv_sent(&mut f), None);

        write(&mut f, At::Title, "New title");
        let head = ["gh", "pr", "edit", "42", "--repo", SLUG];
        let title = [&head[..], &["--title", "New title"]].concat();
        assert_eq!(
            argv_sent(&mut f),
            Some(title.iter().map(|s| s.to_string()).collect())
        );
        crate::gh::probe::land(|_, _, _| Got::Json(Arc::new(serde_json::Value::Null)));
        f.tick();
        write(&mut f, At::Body, "three");
        let body = [&head[..], &["--body", "three"]].concat();
        assert_eq!(
            argv_sent(&mut f),
            Some(body.iter().map(|s| s.to_string()).collect())
        );
    }

    /// A save made before the body had arrived, or after it failed to, replaced
    /// the description with nothing.
    #[test]
    fn a_body_that_is_not_here_is_neither_opened_nor_sent() {
        for failed in [false, true] {
            let (mut f, fetch, _) = editing();
            if failed {
                crate::gh::probe::land(|_, _, _| Got::Failed("HTTP 502".into()));
                f.tick();
            }
            let row = f.layout().iter().position(|a| *a == At::Body).unwrap();
            assert!(matches!(f.on_action(Action::Activate, row), Flow::Dirty));
            assert!(f.footer().contains("current body"), "{}", f.footer());
            write(&mut f, At::Title, "New title");
            let sent = argv_sent(&mut f).expect("the title can be saved alone");
            assert!(!sent.iter().any(|a| a == "--body"), "{sent:?}");
            if failed {
                f.running = None;
                f.on_action(Action::Key('r'), 0);
                assert!(fetch.flying(&detail_req(SLUG, 42)), "r did not ask again");
            }
        }
    }

    /// The fetcher still has the body from before the save.
    #[test]
    fn reopening_after_a_save_waits_for_the_body_as_it_is_now() {
        let (mut f, fetch, writes) = editing();
        loads(&mut f, "Old title", "old body");
        let mut g = PrForm::edit(SLUG, 42, "Old title", fetch, writes);
        assert!(g.body_unread().is_some(), "opened on {:?}", g.body);
        loads(&mut g, "Old title", "new body");
        assert_eq!(g.body, "new body");
    }

    /// `-` closes the form with nothing left to tick it.
    #[test]
    fn a_form_left_while_it_submits_still_counts_its_write() {
        let fetch = Arc::new(Fetcher::new(SLUG));
        let writes = Writes::default();
        let mut f = PrForm::create(
            SLUG,
            Path::new("/nowhere"),
            Some("a"),
            Some("main"),
            fetch,
            writes.clone(),
        );
        write(&mut f, At::Title, "t");
        assert!(argv_sent(&mut f).is_some());
        drop(f);
        assert_eq!(writes.count(), 0);
        crate::gh::probe::land(|_, _, _| Got::Json(Arc::new(serde_json::Value::Null)));
        assert_eq!(writes.count(), 1);
    }

    /// With `--head`, gh does not offer to push the branch, so a create that is
    /// about to fail says so before the `y` and not after it.
    #[test]
    fn a_head_this_clone_has_not_seen_on_origin_is_said_before_the_y() {
        let form = |head: &str| {
            let fetch = Arc::new(Fetcher::new(SLUG));
            let mut f = PrForm::create(
                SLUG,
                Path::new("/nowhere"),
                Some(head),
                Some("main"),
                fetch,
                Writes::default(),
            );
            write(&mut f, At::Title, "t");
            let submit = f.layout().iter().position(|a| *a == At::Submit).unwrap();
            f.on_action(Action::Activate, submit);
            f.pane(submit, 80, 40).lines.join("\n")
        };
        assert!(form("feat").contains("has not seen feat on origin"));
        assert!(!form("someone:feat").contains("has not seen"));
    }
}
