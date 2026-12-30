//! A row's actions, as a screen.
//!
//! The three-dots menu from the design doc, and the mechanism that makes "full
//! functionality, all in a TUI" affordable. It needs nothing from `tui-core`
//! that was not already there: a menu is a list of labelled rows, `Flow::Push`
//! opens it over the screen it came from, and `-` closes it.
//!
//! ## Why a menu rather than focusable buttons on the row
//!
//! The design draws `[PR]`, a trash can and a `…` on each branch row. The
//! FUNCTIONS all belong -- this repo's own rule is that a key you have to be
//! told about is a key nobody finds, so a visible, labelled action beats a
//! hidden keybinding. What a menu avoids is the only expensive part: putting
//! the cursor ON a button inside a row needs column-wise focus, a second
//! navigation axis, and it would collide with `h`/`l` meaning close/open
//! everywhere else. A menu gets the same functionality on one axis.
//!
//! The bash implementation already worked this way -- `enter` on a PR row
//! opens thirteen actions, `enter` on a branch row opens seven -- so this is
//! the shape being ported, not a new idea.
//!
//! ## Where a command runs
//!
//! Off the main thread, with this screen still drawn (`Fetcher::send`), and what
//! it answered is said in the pane. A menu with no `Fetcher`, or an item that
//! `detaches`, hands it the real terminal instead: `gh auth refresh` prints a
//! code and waits for a browser, which is the one thing that still needs it.
//! What a command needs to be told is asked here first, in a footer field or
//! the text box, because a command with no terminal cannot ask.
//!
//! ## How the screen underneath finds out
//!
//! It cannot ask: a pushed screen is gone by the time the one under it is
//! looked at again. So a screen that wants to know hands its menus a `Writes`
//! -- a shared count -- with `Menu::marks`. A command is handed to it on the way
//! out, and is counted once it lands, whoever is looking by then: `-` leaves a
//! menu whose command is still running. Looking at a menu and closing it adds
//! nothing, so nothing is fetched again for it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tui_core::{nav::Action, CommandLine, Flow, FooterItem, Pane, Row, Screen, Tick};

use crate::drafts::{Drafts, Fields};
use crate::gh::{headline, Fetcher, Got, Req, Secret, IN_FLIGHT};
use crate::keys::{key, note, said};
use crate::news::{News, HOLD};
use crate::paint::{idx, BOLD, DIM, GRN, GRY, OFF, ORG, RED};

/// One frame of "still going", from how long it has been. It is only ever in a
/// footer, which is drawn again on every wake: a pane is cleared to be drawn
/// again, and ten times a second that is a flicker. See `Merge::tick`.
pub(crate) fn spinner(started: Instant) -> &'static str {
    let step = started.elapsed().as_millis() / SPINNER_EVERY.as_millis();
    SPINNER[step as usize % SPINNER.len()]
}

const SPINNER: [&str; 10] = [
    "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}",
    "\u{2807}", "\u{280f}",
];
const SPINNER_EVERY: Duration = IN_FLIGHT;
/// The one field an `Act::Edit` has.
const TEXT: &str = "text";

/// How many times something may have written: to GitHub, or to a clone.
///
/// Shared between a screen and whatever it pushes, and read by the screen
/// once it is on top again. A count, not a flag, because several screens can
/// read one -- the environment list, one environment's menu and the reviewer
/// picker do -- and each has its own copy to throw away: a flag the first of
/// them cleared would leave the others acting on theirs. Each remembers the
/// count it last re-read at.
///
/// A command is counted when it LANDS, worked or not: one that failed may have
/// done half of what it was sent for, and a connection that dropped says nothing
/// about what arrived before it did. The commands still out are kept here and
/// not in the menu that sent them, because `-` closes a menu without asking it.
/// Counted by the menu, a command left running was never counted at all, and the
/// next one was composed from what GitHub said before it.
#[derive(Clone, Default)]
pub struct Writes(Rc<Wrote>);

#[derive(Default)]
struct Wrote {
    count: Cell<u64>,
    /// What was typed for a command that has not worked yet.
    drafts: Drafts,
    /// Sent and not answered yet, with where the answer will be.
    out: RefCell<Vec<(Arc<Fetcher>, Req)>>,
    /// What the ones that worked made true of each pull request, and when:
    /// see `news`.
    news: RefCell<HashMap<u64, (News, Instant)>>,
}

impl Writes {
    pub(crate) fn mark(&self) {
        self.0.count.set(self.0.count.get() + 1);
    }

    /// Send a command that changes something, to be counted when it lands.
    pub(crate) fn send(&self, fetch: &Arc<Fetcher>, req: Req) {
        crate::lost::back(fetch, &req);
        fetch.send(req.clone());
        self.0.out.borrow_mut().push((Arc::clone(fetch), req));
    }

    pub(crate) fn drafts(&self) -> &Drafts {
        &self.0.drafts
    }

    pub(crate) fn count(&self) -> u64 {
        let mut landed = 0;
        self.0.out.borrow_mut().retain(|(fetch, req)| {
            let got = fetch.get(req);
            let out = matches!(got, None | Some(Got::Pending));
            landed += u64::from(!out);
            if !out && !matches!(got, Some(Got::Failed(_) | Got::Denied(_))) {
                self.worked(req);
            }
            out
        });
        self.0.count.set(self.0.count.get() + landed);
        self.0.count.get()
    }

    fn worked(&self, req: &Req) {
        let Some(about) = crate::news::about(req) else {
            return;
        };
        let mut news = self.0.news.borrow_mut();
        for n in about.numbers {
            let (said, at) = news
                .entry(n)
                .or_insert_with(|| (News::default(), Instant::now()));
            // What is past its time is not brought back by a later command.
            if at.elapsed() >= HOLD {
                *said = News::default();
            }
            said.then(about.news.clone());
            *at = Instant::now();
        }
    }

    /// What a command that worked made true of pull request `number`, while
    /// that goes before what is read.
    pub(crate) fn news(&self, number: u64) -> Option<News> {
        self.count();
        let news = self.0.news.borrow();
        let (said, at) = news.get(&number)?;
        (at.elapsed() < HOLD).then(|| said.clone())
    }

    /// Does any command's word still go before what is read?
    pub(crate) fn has_news(&self) -> bool {
        let news = self.0.news.borrow();
        news.values().any(|(_, at)| at.elapsed() < HOLD)
    }

    /// Let that time pass. Tests only.
    #[cfg(test)]
    pub(crate) fn news_is_old(&self) {
        for (_, at) in self.0.news.borrow_mut().values_mut() {
            *at -= HOLD;
        }
    }

    /// What a command still out is doing to pull request `number`.
    pub(crate) fn doing(&self, number: u64) -> Option<&'static str> {
        self.count();
        let out = self.0.out.borrow();
        let abouts = out.iter().filter_map(|(_, req)| crate::news::about(req));
        abouts
            .filter(|a| a.numbers.contains(&number))
            .map(|a| a.doing)
            .next_back()
    }

    /// Is a command still out? What was read before it is about to be wrong,
    /// and nothing may be composed from it.
    pub(crate) fn busy(&self) -> bool {
        self.count();
        !self.0.out.borrow().is_empty()
    }

    /// Has anything been written since `seen`? Catches `seen` up, so the
    /// answer is yes once per write however often it is asked.
    pub(crate) fn since(&self, seen: &mut u64) -> bool {
        let now = self.count();
        if now == *seen {
            return false;
        }
        *seen = now;
        true
    }
}

/// What an item does when chosen.
pub enum Act {
    /// Run this command asynchronously inside the TUI (via `Fetcher::send(Req::Exec)`)
    /// when the menu has a `Fetcher` attached and the item is not marked
    /// `.detaches()`. The program is first; nothing goes through a shell.
    Run(Vec<String>),
    /// Open a URL in the desktop browser via `crate::browse` without leaving
    /// the TUI.
    Browse(String),
    /// Open another screen on top. Built with `Act::open`.
    Open(Opens),
    /// Run a local UI action (such as switching tabs) and close the menu.
    Switch(Box<dyn Fn()>),
    /// Ask for one line via `Flow::Ask`, then run `argv` with `{}` replaced by
    /// the answer.
    Prompt {
        label: String,
        initial: String,
        /// The command, with `{}` standing for the answer.
        argv: Vec<String>,
    },
    /// Open a centered bordered in-TUI `TextBox` modal via `Flow::Edit`, then
    /// run `argv` with `{}` replaced by the answer.
    Edit {
        title: String,
        initial: String,
        multiline: bool,
        max_len: Option<usize>,
        /// The command, with `{}` standing for the answer.
        argv: Vec<String>,
    },
    /// Open a masked `•` `TextBox` modal for a secret value, then pipe the
    /// value via stdin to `argv` (never placing the secret in argv or previews).
    Secret { title: String, argv: Vec<String> },
    /// Two-step secret creation: ask for the secret's name via `Flow::Ask`,
    /// then open a masked `•` `TextBox` modal for its value and pipe the value
    /// via stdin to `argv` (with `{}` replaced by the name).
    PromptSecret { label: String, argv: Vec<String> },
}

/// The screen an item opens, and how to build it again.
pub struct Opens {
    ready: Option<Box<dyn Screen>>,
    make: Box<dyn Fn() -> Box<dyn Screen>>,
}

impl Act {
    /// Open the screen `make` builds.
    ///
    /// Built once HERE, so whatever it asks GitHub for is already on its way
    /// when the row is chosen -- and built again each time after that, because
    /// the menu is still there when the screen it opened is closed. This used
    /// to hold the one screen and hand it over, leaving a row that closed the
    /// menu: `-` out of the rules and `enter` on the same row again did that
    /// instead of opening them.
    pub fn open(make: impl Fn() -> Box<dyn Screen> + 'static) -> Self {
        Act::Open(Opens {
            ready: Some(make()),
            make: Box::new(make),
        })
    }

    /// `open`, for a screen few people open from this menu: it asks GitHub for
    /// something of its own, and a menu only looked at should not.
    pub fn open_later(make: impl Fn() -> Box<dyn Screen> + 'static) -> Self {
        Act::Open(Opens {
            ready: None,
            make: Box::new(make),
        })
    }
}

pub struct Item {
    pub label: String,
    /// Dim text beside the label: what it is about to do, in the tool's own
    /// terms. `gh pr merge --squash` rather than "squashes the commits".
    pub detail: String,
    /// Said in the pane, for anything whose consequences are worth a sentence
    /// before you press enter.
    pub note: Vec<String>,
    /// True for anything that cannot be undone: red, a `!` badge, and the
    /// pane says so. Implies `asks`.
    pub destructive: bool,
    /// Require a `y` before this runs.
    ///
    /// This used to be absent, on the reasoning that the tool being run does
    /// the confirming and two confirms is one too many. That premise was
    /// false and the distinction it missed is the whole point: `git push
    /// --delete` REPORTS afterwards, it does not ASK beforehand, and `gh api
    /// -X POST .../rename` does neither. So deleting a remote branch was one
    /// `enter` from a menu row, which is not a price anyone agreed to.
    ///
    /// Reporting is not confirming. Where the tool genuinely does ask -- `gh
    /// auth refresh` printing a code and waiting -- this stays false, and there
    /// is still only one prompt.
    pub asks: bool,
    /// Run the command from inside this directory, where it would otherwise
    /// run wherever `github` happened to be started. See `Item::in_dir`.
    pub dir: Option<std::path::PathBuf>,
    /// True only for commands that still require an interactive terminal or
    /// external pager: `gh auth refresh`.
    pub detach: bool,
    pub act: Act,
}

impl Menu {
    /// The items, for the structural tests that assert something about EVERY
    /// command a menu offers rather than about one of them.
    #[cfg(test)]
    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }
}

impl Item {
    pub fn new(label: impl Into<String>, detail: impl Into<String>, act: Act) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            note: Vec::new(),
            destructive: false,
            asks: false,
            dir: None,
            detach: false,
            act,
        }
    }

    /// Mark an item as still needing the real terminal (interactive prompt or
    /// external pager). All other items run asynchronously inside the TUI.
    pub fn detaches(mut self) -> Self {
        self.detach = true;
        self
    }

    pub fn note(mut self, lines: &[&str]) -> Self {
        self.note = lines.iter().map(|s| s.to_string()).collect();
        self
    }

    /// Ask before running. For anything that changes a shared thing --
    /// a default branch, a branch everyone has tracked.
    pub fn confirm(mut self) -> Self {
        self.asks = true;
        self
    }

    /// Cannot be undone. Implies `confirm`, because the one thing worse than
    /// an unconfirmed change is an unconfirmed irreversible one.
    pub fn danger(mut self) -> Self {
        self.destructive = true;
        self.asks = true;
        self
    }

    /// Run it from inside `dir`.
    ///
    /// For the commands that act on the git repository they are standing in
    /// and have no flag to be told otherwise -- `gh pr checkout` fetches into
    /// whichever clone that is. The directory is handed to the terminal with
    /// the command (`Flow::DetachIn`) and shown with it, rather than folded
    /// into a `sh -c 'cd …'` that the pane would then have to show instead of
    /// the command.
    pub fn in_dir(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.dir = Some(dir.into());
        self
    }
}

/// A command as a person would type it at a shell: one word for each
/// argument, quoted where a shell would otherwise read it as something else.
///
/// For the box in the corner, which is copied from as it stands, so a word
/// with a space, a `[` or a `$` in it has to arrive as the one argument it
/// is. `{}`, where what a field is asked for will go, is drawn as `\u{2026}`.
/// An argument under the home directory is drawn with `~` (`index::shown`),
/// which a shell reads as the same path. The argv that runs is untouched.
///
/// A command that runs inside a directory starts with the `cd` to it: where
/// it runs is part of what runs.
pub(crate) fn typed_words(argv: &[String], dir: Option<&std::path::Path>) -> Vec<String> {
    let mut words = Vec::with_capacity(argv.len() + 3);
    if let Some(dir) = dir {
        words.extend([
            "cd".to_string(),
            quoted(&dir.display().to_string()),
            "&&".to_string(),
        ]);
    }
    words.extend(argv.iter().map(|arg| {
        if long_text(arg) {
            let first = arg.lines().next().unwrap_or_default();
            let cut = tui_core::width::truncate(first, SHOWN_OF_LONG);
            return format!(
                "{}\u{2026}'",
                quoted_always(cut.trim_end_matches('\u{2026}'))
            );
        }
        let pieces: Vec<String> = arg
            .split("{}")
            .map(|p| {
                if p.is_empty() {
                    String::new()
                } else {
                    quoted(p)
                }
            })
            .collect();
        match pieces.len() {
            1 if arg.is_empty() => "''".to_string(),
            _ => pieces.join("\u{2026}"),
        }
    }));
    words
}

/// Cells of a long text that the box shows before `\u{2026}`.
const SHOWN_OF_LONG: usize = 48;

/// Whether an argument is text somebody wrote and not a word of the command:
/// a comment or a description, on several lines or longer than any name or
/// list of numbers gets. The box shows where it starts, since whole it took
/// the window, and the pane has all of it under the `y` (`Menu::said`).
pub(crate) fn long_text(arg: &str) -> bool {
    arg.contains('\n') || tui_core::width::width(arg) > 400
}

/// `arg` in quotes with the closing one left off, for a text that is cut.
fn quoted_always(arg: &str) -> String {
    format!("'{}", arg.replace('\'', "'\\''"))
}

/// One argument as a shell word.
fn quoted(arg: &str) -> String {
    // What a shell passes on as it is. `~` only where it leads, and no `#`,
    // `*`, `[` or `{`, each of which a shell may read as its own.
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    let shown = crate::index::shown(arg);
    let tail = shown.strip_prefix("~/").unwrap_or(&shown);
    if !shown.is_empty() && tail.chars().all(plain) {
        return shown;
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// What may be said about a secret about to be sent: how long it is, which is
/// how a paste that was cut short is noticed while there is still time.
pub(crate) fn typed(secret: &Secret) -> String {
    let n = secret.chars();
    format!(
        "with the hidden value on stdin \u{b7} {n} character{}",
        if n == 1 { "" } else { "s" }
    )
}

struct Running {
    item: usize,
    label: String,
    argv: Vec<String>,
    req: Req,
    started: Instant,
}

enum Outcome {
    Ok {
        item: usize,
        label: String,
        output: Option<String>,
    },
    Err {
        item: usize,
        label: String,
        why: String,
    },
}

/// A command waiting on its `y`.
struct Pending {
    item: usize,
    argv: Vec<String>,
    /// What goes to its stdin. Held here and nowhere that is drawn.
    secret: Option<Secret>,
}

enum MenuAsk {
    Item(usize),
    SecretValue { item: usize, argv: Vec<String> },
}

pub struct Menu {
    subject: String,
    kind: String,
    items: Vec<Item>,
    sel: usize,
    /// Optional fetcher for running non-interactive commands asynchronously
    /// inside the TUI instead of detaching to the terminal shell.
    fetch: Option<Arc<Fetcher>>,
    epoch_seen: u64,
    /// Counted up each time a command writes, for the screen underneath to
    /// read once this menu is gone. See `marks`.
    marks: Option<Writes>,
    /// The item whose question is outstanding. The screen has to remember
    /// what it asked -- `app` carries the text and nothing else.
    asking: Option<MenuAsk>,
    /// An item waiting on a `y`, with the command already resolved -- so the
    /// prompt can show exactly what is about to run, including whatever was
    /// typed into a field a moment ago.
    pending: Option<Pending>,
    /// What was typed into an `Act::Edit` whose command has not worked yet. A
    /// comment written over ten minutes went with one wrong key at the `y`, or
    /// with the network. The screen underneath's, once there is one: see `marks`.
    drafts: Drafts,
    /// An in-TUI command currently executing off the main thread.
    running: Option<Running>,
    /// Result of the most recent in-TUI command.
    outcome: Option<Outcome>,
    /// Transient footer message (e.g. `opened https://...`).
    status: String,
}

impl Menu {
    pub fn new(kind: impl Into<String>, subject: impl Into<String>, items: Vec<Item>) -> Self {
        Self {
            subject: subject.into(),
            kind: kind.into(),
            items,
            sel: 0,
            fetch: None,
            epoch_seen: 0,
            marks: None,
            asking: None,
            pending: None,
            drafts: Drafts::default(),
            running: None,
            outcome: None,
            status: String::new(),
        }
    }

    /// Run non-interactive items asynchronously in-TUI via `fetch` instead of
    /// detaching to the terminal shell.
    pub fn with_fetch(mut self, fetch: &Arc<Fetcher>) -> Self {
        self.epoch_seen = fetch.epoch();
        self.fetch = Some(Arc::clone(fetch));
        self
    }

    /// Count every command this menu runs in `writes`.
    ///
    /// For the screen that pushes it: what it shows may be out of date once
    /// something here has run, and only then. Marking itself stale as it
    /// opened the menu meant a re-read for a menu that was looked at and
    /// closed.
    pub fn marks(mut self, writes: &Writes) -> Self {
        self.marks = Some(writes.clone());
        self.drafts = writes.drafts().clone();
        self
    }

    /// Whether an in-TUI command is currently running off the main thread.
    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// What item `i`'s text is kept under: the command it is for, which says
    /// what it is about and stays the same when a title changes.
    fn draft_key(&self, i: usize) -> Option<String> {
        match self.items.get(i).map(|it| &it.act) {
            Some(Act::Edit { argv, .. }) => Some(argv.join(" ")),
            _ => None,
        }
    }

    fn draft(&self, i: usize) -> Option<String> {
        self.drafts.get(&self.draft_key(i)?)?.remove(TEXT)
    }

    /// Whether item `i` runs asynchronously in-TUI rather than detaching.
    fn runs_in_tui(&self, i: usize) -> bool {
        self.fetch.is_some() && self.items.get(i).is_some_and(|it| !it.detach)
    }

    /// Take over what the menu this one replaces had to say about the last
    /// command. For a menu built again from what that command changed.
    pub(crate) fn inherit(&mut self, mut old: Menu) {
        let here = |label: &str| self.items.iter().position(|i| i.label == label);
        self.outcome = old.outcome.take().map(|mut said| {
            let (Outcome::Ok { item, label, .. } | Outcome::Err { item, label, .. }) = &mut said;
            *item = here(label).unwrap_or(*item);
            said
        });
    }

    /// The item the pane is about: the one a `y` is waiting on or that is
    /// running, before the one under the cursor.
    fn about(&self, sel: usize) -> usize {
        self.running
            .as_ref()
            .map(|r| r.item)
            .or_else(|| self.pending.as_ref().map(|p| p.item))
            .unwrap_or(sel)
    }

    /// The name of the item the pane is about.
    pub(crate) fn label(&self, sel: usize) -> Option<&str> {
        self.items.get(self.about(sel)).map(|i| i.label.as_str())
    }

    /// What the pane says about that item, under whatever heads it: how the
    /// last command went, what this one costs, and what `y` is waited for.
    ///
    /// Not the command. That is in the corner (`command`), whole, where it
    /// can be read and copied; here it was a second copy that pushed
    /// everything else down.
    pub(crate) fn said(&self, sel: usize, cols: u16) -> Vec<String> {
        let mut lines = Vec::new();
        let about = self.about(sel);
        let Some(item) = self.items.get(about) else {
            return lines;
        };
        let wide = (cols as usize).saturating_sub(4);
        if self.running.is_some() {
            lines.push(format!("{ORG}Running in github-tui\u{2026}{OFF}"));
            return lines;
        }
        if let Some(Pending { secret, argv, .. }) = &self.pending {
            if item.destructive {
                lines.push(format!("{RED}This cannot be undone.{OFF}"));
            }
            if let Some(secret) = secret {
                lines.push(format!("{GRY}{}{OFF}", typed(secret)));
            }
            lines.push(format!(
                "{ORG}y{OFF} to go ahead \u{b7} any other key leaves it"
            ));
            // What the box cut short, whole: it is what is being sent.
            for text in argv.iter().filter(|a| long_text(a)) {
                lines.push(String::new());
                lines.push(format!("{GRY}with the text:{OFF}"));
                lines.extend(text.lines().flat_map(|l| crate::about::wrap(l, wide)));
            }
            return lines;
        }
        if let Some(outcome) = &self.outcome {
            match outcome {
                Outcome::Ok {
                    item: idx,
                    label,
                    output,
                } if *idx == about => {
                    lines.push(format!("{GRN}\u{2713} {label} succeeded{OFF}"));
                    if let Some(out) = output {
                        for line in crate::about::wrap(out, wide) {
                            lines.push(format!("  {GRY}{line}{OFF}"));
                        }
                    }
                    lines.push(String::new());
                }
                Outcome::Err {
                    item: idx,
                    label,
                    why,
                } if *idx == about => {
                    lines.push(format!("{RED}\u{2717} {label} failed{OFF}"));
                    for line in why.lines().flat_map(|l| crate::about::wrap(l, wide)) {
                        lines.push(format!("  {RED}{line}{OFF}"));
                    }
                    lines.push(String::new());
                }
                _ => {}
            }
        }
        if item.destructive {
            lines.push(format!("{RED}This cannot be undone.{OFF}"));
            lines.push(String::new());
        }
        lines.extend(item.note.iter().cloned());
        if !item.note.is_empty() {
            lines.push(String::new());
        }
        if let Some(key) = self.draft_key(about) {
            let said: &[&str] = if self.drafts.sending(&key).is_some() {
                &["What you wrote is still on its way to GitHub."]
            } else if self.drafts.get(&key).is_some() {
                &[
                    "What you wrote is kept: enter opens it again.",
                    "Saved with nothing in it, it is dropped.",
                ]
            } else {
                &[]
            };
            lines.extend(said.iter().map(|l| format!("{ORG}{l}{OFF}")));
            if !said.is_empty() {
                lines.push(String::new());
            }
        }
        match &item.act {
            Act::Run(_) if self.runs_in_tui(about) => {}
            Act::Run(_) => {
                lines.push(format!(
                    "{DIM}on the real terminal, so it can prompt and you see{OFF}"
                ));
                lines.push(format!("{DIM}its own output.{OFF}"));
            }
            Act::Browse(url) => {
                lines.push(format!("{GRY}opens:{OFF}"));
                lines.push(format!("  {ORG}{url}{OFF}"));
            }
            Act::Open(_) => lines.push(format!("{DIM}opens a screen{OFF}")),
            Act::Switch(_) => lines.push(format!("{DIM}switches to the pull requests tab{OFF}")),
            Act::Prompt { label, .. } => {
                lines.push(format!("{GRY}asks:{OFF}"));
                lines.push(format!("  {ORG}{label}{OFF}"));
            }
            Act::Edit { title, .. } => {
                lines.push(format!("{GRY}opens textbox:{OFF}"));
                lines.push(format!("  {ORG}{title}{OFF}"));
            }
            Act::Secret { title, .. } => {
                lines.push(format!("{GRY}opens hidden input:{OFF}"));
                lines.push(format!("  {ORG}{title}{OFF}"));
                lines.push(format!("{DIM}its value goes to the command on stdin.{OFF}"));
            }
            Act::PromptSecret { label, .. } => {
                lines.push(format!("{GRY}asks name, then hidden value:{OFF}"));
                lines.push(format!("  {ORG}{label}{OFF}"));
                lines.push(format!("{DIM}the value goes to the command on stdin.{OFF}"));
            }
        }
        // Nothing under the heading reads as a pane that failed to draw.
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    /// Either run it, or ask first.
    fn go(&mut self, item: usize, argv: Vec<String>, secret: Option<Secret>) -> Flow {
        let ready = Pending { item, argv, secret };
        if self.items.get(item).is_some_and(|it| it.asks) {
            self.pending = Some(ready);
            return Flow::Dirty;
        }
        self.run(ready)
    }

    /// Execute the command: asynchronously in-TUI when possible, or via
    /// `Flow::Detach` for what still needs the terminal.
    fn run(&mut self, ready: Pending) -> Flow {
        let Pending { item, argv, secret } = ready;
        let dir = self.items.get(item).and_then(|it| it.dir.clone());
        if self.runs_in_tui(item) || secret.is_some() {
            let Some(fetch) = &self.fetch else {
                return Flow::Dirty;
            };
            let label = self
                .items
                .get(item)
                .map(|it| it.label.clone())
                .unwrap_or_default();
            let req = match secret {
                Some(stdin) => Req::ExecStdin {
                    argv: argv.clone(),
                    dir,
                    stdin,
                },
                None => Req::Exec {
                    argv: argv.clone(),
                    dir,
                },
            };
            // Left and opened again, this menu does not know its command is
            // still out. Sent now it would be dropped and called done.
            if fetch.flying(&req) {
                self.status = "that is still running from before".into();
                return Flow::Dirty;
            }
            self.outcome = None;
            self.status.clear();
            match &self.marks {
                Some(writes) => writes.send(fetch, req.clone()),
                None => fetch.send(req.clone()),
            }
            if let Some(key) = self.draft_key(item) {
                self.drafts.sent(&key, fetch, &req);
            }
            self.running = Some(Running {
                item,
                label,
                argv,
                req,
                started: Instant::now(),
            });
            return Flow::Dirty;
        }
        if let Some(writes) = &self.marks {
            writes.mark();
        }
        match dir {
            Some(dir) => Flow::DetachIn { dir, argv },
            None => Flow::Detach(argv),
        }
    }
}

/// Closed with its command still out, which it was the one to hear about.
impl Drop for Menu {
    fn drop(&mut self) {
        if let (Some(run), Some(fetch)) = (&self.running, &self.fetch) {
            let what = format!("{} \u{b7} {}", run.label, self.subject);
            crate::lost::leave(fetch, &run.req, &what);
        }
    }
}

impl Screen for Menu {
    fn title(&self) -> String {
        format!("{} \u{b7} {}", self.kind, self.subject)
    }

    fn focus(&mut self, sel: usize) {
        // Any focus call withdraws a pending confirm, not only one that moves.
        // `app` calls this only when the cursor actually changed, so the
        // unconditional version is equivalent and has no guard to reason
        // about -- and the guarded version's subtlety is exactly the sort of
        // thing that leaves a delete armed.
        self.pending = None;
        self.status.clear();
        self.sel = sel;
    }

    fn tick(&mut self) -> Tick {
        let Some(fetch) = self.fetch.as_ref().map(Arc::clone) else {
            return Tick::Idle;
        };
        let _ = fetch.landed(&mut self.epoch_seen);
        let Some(run) = self.running.as_ref() else {
            return Tick::Idle;
        };
        match fetch.get(&run.req) {
            Some(Got::Json(v)) => {
                let output = v.as_str().map(str::to_string);
                let finished = self.running.take().unwrap();
                self.outcome = Some(Outcome::Ok {
                    item: finished.item,
                    label: finished.label,
                    output,
                });
                Tick::Changed
            }
            Some(Got::Failed(why)) => {
                let finished = self.running.take().unwrap();
                self.outcome = Some(Outcome::Err {
                    item: finished.item,
                    label: finished.label,
                    why,
                });
                Tick::Changed
            }
            Some(Got::Denied(d)) => {
                let finished = self.running.take().unwrap();
                self.outcome = Some(Outcome::Err {
                    item: finished.item,
                    label: finished.label,
                    why: crate::runs::denied(&d),
                });
                Tick::Changed
            }
            _ => Tick::Wake(SPINNER_EVERY),
        }
    }

    fn rows(&mut self) -> Vec<Row> {
        // The row says it too, and not the pane alone: the row is where the
        // eye was when `y` was pressed.
        let running = self.running.as_ref().map(|r| r.item);
        let went = match &self.outcome {
            _ if running.is_some() => None,
            Some(Outcome::Ok { item, .. }) => Some((*item, "\u{2713} done", idx::GRN)),
            Some(Outcome::Err { item, .. }) => Some((*item, "\u{2717} failed", idx::RED)),
            None => None,
        };
        self.items
            .iter()
            .enumerate()
            .map(|(at, i)| {
                let r = Row::leaf(&i.label).detail(i.detail.clone());
                if running == Some(at) {
                    return r.badged("running\u{2026}", idx::YEL);
                }
                if let Some((_, word, colour)) = went.filter(|(item, ..)| *item == at) {
                    return r.badged(word, colour);
                }
                if i.destructive {
                    r.badged("!", idx::RED)
                } else {
                    r
                }
            })
            .collect()
    }

    fn pane(&mut self, sel: usize, cols: u16, _rows: u16) -> Pane {
        let mut lines = Vec::new();
        let Some(label) = self.label(sel) else {
            return Pane { image: None, lines };
        };
        lines.push(format!("{BOLD}{label}{OFF}"));
        lines.push(format!("{GRY}{}{OFF}", self.subject));
        lines.push(crate::paint::rule(cols));
        lines.extend(self.said(sel, cols));
        Pane { image: None, lines }
    }

    /// The command the row under the cursor stands for, in the corner: what
    /// would be typed for it, lit amber where it changes something. While a
    /// `y` is waited on it is that command, with whatever was typed into a
    /// field in it, and `y` is this screen's and not the key that copies.
    fn command(&self) -> Option<CommandLine> {
        let dir = |i: usize| self.items.get(i).and_then(|it| it.dir.as_deref());
        if let Some(run) = &self.running {
            return Some(CommandLine::new(typed_words(&run.argv, dir(run.item))).acts(true));
        }
        if let Some(Pending { item, argv, .. }) = &self.pending {
            let line = CommandLine::new(typed_words(argv, dir(*item)));
            return Some(line.acts(true).asks(true));
        }
        let item = self.items.get(self.sel)?;
        let argv = match &item.act {
            Act::Run(argv)
            | Act::Prompt { argv, .. }
            | Act::Edit { argv, .. }
            | Act::Secret { argv, .. }
            | Act::PromptSecret { argv, .. } => argv,
            Act::Browse(_) | Act::Open(_) | Act::Switch(_) => return None,
        };
        Some(CommandLine::new(typed_words(argv, item.dir.as_deref())).acts(item.asks))
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        // Do not start a second write while one is already in flight.
        if self.running.is_some() {
            return Flow::Continue;
        }
        // A pending confirm consumes the very next key, whatever it is. Only
        // `y` acts; everything else withdraws. Safe by construction rather
        // than by bookkeeping -- a stale prompt cannot turn a later keystroke
        // into a delete, because the later keystroke is not a `y`.
        if let Some(ready) = self.pending.take() {
            return match action {
                Action::Key('y') | Action::Key('Y') => self.run(ready),
                _ => Flow::Dirty,
            };
        }
        // Enter alone. `l` would be a second key that runs a delete, which is
        // the one place in this program where an extra way to act is a cost
        // rather than a convenience.
        if action != Action::Activate {
            return Flow::Continue;
        }
        let draft = self.draft(sel);
        let Some(item) = self.items.get_mut(sel) else {
            return Flow::Continue;
        };
        match &mut item.act {
            Act::Run(argv) => {
                let argv = argv.clone();
                self.go(sel, argv, None)
            }
            Act::Browse(url) => {
                let url = url.clone();
                self.status = crate::browse(&url);
                Flow::Dirty
            }
            // The one built ahead of time, the first time; a new one after.
            Act::Open(opens) => Flow::Push(opens.ready.take().unwrap_or_else(|| (opens.make)())),
            Act::Switch(go) => {
                go();
                Flow::Pop
            }
            Act::Prompt { label, initial, .. } => {
                let (label, initial) = (label.clone(), initial.clone());
                self.asking = Some(MenuAsk::Item(sel));
                Flow::Ask { label, initial }
            }
            Act::Edit {
                title,
                initial,
                multiline,
                max_len,
                ..
            } => {
                let initial = draft.unwrap_or_else(|| initial.clone());
                let (title, multiline, max_len) = (title.clone(), *multiline, *max_len);
                self.asking = Some(MenuAsk::Item(sel));
                Flow::Edit {
                    title,
                    initial,
                    multiline,
                    masked: false,
                    max_len,
                }
            }
            Act::Secret { title, .. } => {
                let title = title.clone();
                self.asking = Some(MenuAsk::Item(sel));
                Flow::Edit {
                    title,
                    initial: String::new(),
                    multiline: false,
                    masked: true,
                    max_len: None,
                }
            }
            Act::PromptSecret { label, .. } => {
                let label = label.clone();
                self.asking = Some(MenuAsk::Item(sel));
                Flow::Ask {
                    label,
                    initial: String::new(),
                }
            }
        }
    }

    /// The answer to the one question a menu can ask.
    fn answered(&mut self, text: Option<String>) -> Flow {
        let Some(asking) = self.asking.take() else {
            return Flow::Continue;
        };
        let i = match asking {
            MenuAsk::Item(i) => i,
            MenuAsk::SecretValue { item, argv } => {
                let Some(val) = text.filter(|t| !t.is_empty()) else {
                    return Flow::Dirty;
                };
                return self.go(item, argv, Some(Secret::new(val)));
            }
        };
        if let Some(Act::Secret { argv, .. }) = self.items.get(i).map(|it| &it.act) {
            let Some(val) = text.filter(|t| !t.is_empty()) else {
                return Flow::Dirty;
            };
            let argv = argv.clone();
            return self.go(i, argv, Some(Secret::new(val)));
        }
        // Abandoned, or typed nothing. An empty answer is a cancel rather than
        // a command run with an empty argument -- `--delete ""` is not
        // something to find out about afterwards.
        let emptied = text.as_ref().is_some_and(|t| t.trim().is_empty());
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            if let Some(key) = self.draft_key(i).filter(|_| emptied) {
                self.drafts.forget(&key);
            }
            return Flow::Dirty;
        };
        if let Some(Act::PromptSecret { argv, .. }) = self.items.get(i).map(|it| &it.act) {
            let name = text.trim();
            let filled: Vec<String> = argv.iter().map(|a| a.replace("{}", name)).collect();
            self.asking = Some(MenuAsk::SecretValue {
                item: i,
                argv: filled,
            });
            return Flow::Edit {
                title: format!("Value for {name}"),
                initial: String::new(),
                multiline: false,
                masked: true,
                max_len: None,
            };
        }
        let argv = match self.items.get(i).map(|it| &it.act) {
            Some(Act::Prompt { argv, .. }) | Some(Act::Edit { argv, .. }) => argv,
            _ => return Flow::Continue,
        };
        let filled: Vec<String> = argv.iter().map(|a| a.replace("{}", text.trim())).collect();
        if let Some(key) = self.draft_key(i) {
            self.drafts.keep(&key, Fields::from([(TEXT, text)]));
        }
        // The confirm comes AFTER the field, so what it shows is the command
        // that will actually run, with the name just typed in it. Asking first
        // would be confirming a template.
        self.go(i, filled, None)
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        if let Some(run) = &self.running {
            let spin = spinner(run.started);
            return Some(vec![note(format!("{spin} running {}\u{2026}", run.label))]);
        }
        if self.pending.is_some() {
            return Some(vec![
                key("y", "to go ahead"),
                note("any other key leaves it"),
            ]);
        }
        if !self.status.is_empty() {
            return Some(vec![note(self.status.clone())]);
        }
        if let Some(outcome) = &self.outcome {
            return Some(match outcome {
                Outcome::Ok { label, .. } => {
                    vec![note(format!("\u{2713} {label} done")), key("-", "back")]
                }
                Outcome::Err { label, why, .. } => {
                    vec![note(format!("\u{2717} {label}: {}", headline(why)))]
                }
            });
        }
        Some(match self.items.get(self.sel) {
            Some(i) if i.destructive => {
                vec![key("enter", "asks, then y"), note("cannot be undone")]
            }
            Some(i) if i.asks => vec![key("enter", "asks, then y")],
            Some(_) => vec![key("enter", "runs it")],
            None => vec![note("nothing here")],
        })
    }
}

/// What the structural tests ask of every command a menu offers.
///
/// Each screen's test walks its own menus and counts its own items. What a
/// command has to satisfy is said once, here, so that one screen's test
/// cannot be quietly looser than another's.
#[cfg(test)]
pub(crate) mod check {
    use super::{Act, Item};

    /// The command an item runs, or the template of the one it asks a name
    /// for. `None` for an item that runs nothing.
    pub(crate) fn argv_of(item: &Item) -> Option<&Vec<String>> {
        match &item.act {
            Act::Run(argv)
            | Act::Prompt { argv, .. }
            | Act::Edit { argv, .. }
            | Act::Secret { argv, .. }
            | Act::PromptSecret { argv, .. } => Some(argv),
            // Another screen, browser open, or tab switch — runs no external command.
            Act::Browse(_) | Act::Open(_) | Act::Switch(_) => None,
        }
    }

    /// Does this command say which repository it means, rather than leaving
    /// it to the working directory?
    ///
    /// `github` is launched from anywhere -- that is what the repo index is
    /// for -- so a `gh` command has to name the repo and a `git` command has
    /// to carry `-C`. The slug has to be the VALUE of `--repo`: found merely
    /// somewhere in the arguments it could be a branch name or a field. `gh
    /// api` has no such flag and carries it in the path, and `gh repo` takes
    /// it as the argument after the verb.
    pub(crate) fn names_repo(argv: &[String], slug: &str) -> bool {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["git", "-C", dir, ..] => !dir.is_empty(),
            ["git", ..] => false,
            ["gh", "api", rest @ ..] => {
                let path = format!("repos/{slug}/");
                rest.iter().any(|a| a.starts_with(&path))
            }
            ["gh", "repo", _, named, ..] => *named == slug,
            _ => words.windows(2).any(|w| w == ["--repo", slug]),
        }
    }

    /// Where a command stands with the rule that a change asks first.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Kind {
        /// It changes nothing.
        Reads,
        /// It changes something, and gh stops and asks for itself before it
        /// does: a title, a comment's body. A second prompt in front of that is
        /// one too many.
        GhAsks,
        /// Everything else, which is the safe way round for a rule about
        /// deletes: the lists are of what need NOT ask, so a command added
        /// later has to ask unless someone says here that it need not.
        Writes,
    }

    pub(crate) fn kind(argv: &[String]) -> Kind {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["gh", "pr", "view" | "diff", ..] | ["gh", "browse", ..] => Kind::Reads,
            ["gh", "pr", "create", rest @ ..] if !rest.contains(&"--title") => Kind::GhAsks,
            ["gh", "pr", "comment", rest @ ..] if !rest.contains(&"--body") => Kind::GhAsks,
            // With no flag saying what to change, gh asks what to edit.
            ["gh", "pr", "edit", rest @ ..]
                if !rest
                    .iter()
                    .any(|a| a.starts_with("--add-") || *a == "--title" || *a == "--body") =>
            {
                Kind::GhAsks
            }
            _ => Kind::Writes,
        }
    }

    /// May this command run as it stands: it asks here, or it has no need to?
    pub(crate) fn asks_first(asks: bool, argv: &[String]) -> bool {
        asks || kind(argv) != Kind::Writes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shared audit refuses what it exists to refuse. A slug that is only
    /// somewhere in the arguments does not name the repository, and a command
    /// nobody has listed as a read has to ask.
    #[test]
    fn the_audit_wants_the_repo_named_and_a_write_asked_about() {
        let v = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let slug = "roest1/dotfiles";
        for named in [
            v(&["gh", "pr", "merge", "7", "--repo", slug]),
            v(&[
                "gh",
                "api",
                "-X",
                "DELETE",
                "repos/roest1/dotfiles/environments/x",
            ]),
            v(&["gh", "repo", "edit", slug, "--default-branch", "main"]),
            v(&["git", "-C", "/clone", "switch", "main"]),
            v(&["run", "cancel", "1", "--repo", slug]),
        ] {
            assert!(check::names_repo(&named, slug), "{named:?}");
        }
        for unnamed in [
            v(&["gh", "pr", "create", "--head", slug]),
            v(&["gh", "pr", "merge", "7", "--repo", "someone/else"]),
            v(&["gh", "pr", "merge", "7", "--repo"]),
            v(&[
                "gh",
                "api",
                "-X",
                "POST",
                "user/repos",
                "-f",
                "name=roest1/dotfiles",
            ]),
            v(&["gh", "repo", "edit", "--default-branch", slug]),
            v(&["git", "switch", "main", "-C"]),
        ] {
            assert!(!check::names_repo(&unnamed, slug), "{unnamed:?}");
        }

        assert!(check::asks_first(false, &v(&["gh", "pr", "view", "7"])));
        assert!(check::asks_first(false, &v(&["gh", "pr", "edit", "7"])));
        // Its value is piped to it, so gh has nothing left to stop and ask.
        assert!(!check::asks_first(false, &v(&["gh", "secret", "set", "X"])));
        for writes in [
            v(&["gh", "pr", "merge", "7"]),
            v(&["gh", "pr", "edit", "7", "--add-label", "x"]),
            v(&["gh", "secret", "delete", "X"]),
            v(&["git", "-C", "/clone", "push", "origin", "--delete", "x"]),
        ] {
            assert!(!check::asks_first(false, &writes), "{writes:?}");
            assert!(check::asks_first(true, &writes), "{writes:?}");
        }
    }

    /// `m`, and the count of what it runs.
    fn counted(m: Menu) -> (Menu, Writes) {
        let ran = Writes::default();
        (m.marks(&ran), ran)
    }

    fn menu() -> Menu {
        Menu::new(
            "branch",
            "feat/x",
            vec![
                Item::new(
                    "Checkout",
                    "git switch",
                    Act::Run(vec!["git".into(), "switch".into()]),
                ),
                Item::new("Delete", "git push --delete", Act::Run(vec!["git".into()])).danger(),
            ],
        )
    }

    /// A row that opens a screen can be chosen again once that screen is
    /// closed. It used to be good for one go and then close the menu.
    #[test]
    fn a_row_that_opens_a_screen_opens_it_every_time() {
        let mut m = Menu::new(
            "branch",
            "feat/x",
            vec![Item::new(
                "Effective rules",
                "",
                Act::open(|| Box::new(Menu::new("rules", "feat/x", Vec::new()))),
            )],
        );
        for go in 1..=3 {
            assert!(
                matches!(m.on_action(Action::Activate, 0), Flow::Push(_)),
                "enter number {go} did not open the screen"
            );
        }
    }

    /// The confirm names the item it is about to run, wherever the cursor is.
    #[test]
    fn the_confirm_is_about_the_pending_item_not_the_cursor_row() {
        let mut m = menu();
        m.on_action(Action::Activate, 1);
        let text = m.pane(0, 60, 40).lines.join("\n");
        assert!(text.contains("Delete"), "{text}");
        assert!(text.contains("cannot be undone"), "{text}");
        // And a pane too narrow to hold anything must not underflow.
        m.pane(1, 2, 40);
    }

    /// The command is in the corner, in the words you would have typed, and
    /// not in the pane as well. Reading it there is the confirmation.
    #[test]
    fn the_corner_names_the_command_before_you_run_it() {
        let mut m = menu();
        m.focus(0);
        let line = m.command().expect("no command for a row that runs one");
        assert!(line.words.join(" ").contains("git switch"), "{line:?}");
        let text = m.pane(0, 60, 40).lines.join("\n");
        assert!(!text.contains("git switch"), "{text}");
    }

    /// What is copied from the corner has to be the command that runs: an
    /// argument a shell would split or expand arrives quoted, and the flags
    /// of an environment's PUT, which is all brackets, are each one word.
    #[test]
    fn the_command_is_typed_as_a_shell_would_take_it() {
        let argv: Vec<String> = [
            "gh",
            "api",
            "-X",
            "PUT",
            "repos/vercel/next.js/environments/bot-approved",
            "-F",
            "reviewers[][id]=7",
            "--body",
            "it's two words",
            "",
            "-f",
            "name={}",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let words = typed_words(&argv, Some(std::path::Path::new("/srv/a b")));
        assert_eq!(
            words,
            [
                "cd",
                "'/srv/a b'",
                "&&",
                "gh",
                "api",
                "-X",
                "PUT",
                "repos/vercel/next.js/environments/bot-approved",
                "-F",
                "'reviewers[][id]=7'",
                "--body",
                r"'it'\''s two words'",
                "''",
                "-f",
                "name=\u{2026}",
            ]
        );
        // Text somebody wrote is cut in the corner, and whole in the pane.
        let text = "first line\nsecond line".to_string();
        let words = typed_words(&["--body".into(), text.clone()], None);
        assert_eq!(words, ["--body", "'first line\u{2026}'"]);
        assert!(long_text(&text) && !long_text("214 213 211"));
    }

    /// While a `y` is waited on the command says so, which is what sends the
    /// key here and not to the corner's copy.
    #[test]
    fn a_command_waiting_on_y_asks_for_the_key() {
        let mut m = menu();
        m.focus(1);
        let resting = m.command().unwrap();
        assert!(resting.acts && !resting.asks, "{resting:?}");
        m.on_action(Action::Activate, 1);
        let asking = m.command().unwrap();
        assert!(asking.asks, "{asking:?}");
        assert_eq!(asking.words, resting.words);
    }

    /// A destructive item is marked in the row, in the pane and in the footer.
    /// One of the three is easy to miss.
    #[test]
    fn a_destructive_item_says_so_three_times() {
        let mut m = menu();
        let rows = m.rows();
        assert!(rows[0].badges.is_empty());
        assert_eq!(rows[1].badges.first().map(|b| b.0.as_str()), Some("!"));
        m.focus(1);
        assert!(m.footer().contains("cannot be undone"), "{}", m.footer());
        assert!(m
            .pane(1, 60, 40)
            .lines
            .join("\n")
            .contains("cannot be undone"));
    }

    /// The hole Riley spotted, and it was wider than rename: deleting a remote
    /// branch was ONE `enter` from a menu row. The note claimed the tool does
    /// the confirming, but `git push --delete` only REPORTS afterwards and
    /// `gh api -X POST` does neither. Reporting is not confirming.
    #[test]
    fn a_destructive_item_cannot_run_on_one_keypress() {
        let (mut m, ran) = counted(menu());
        // Item 1 is the delete. Enter asks rather than acting.
        assert!(matches!(m.on_action(Action::Activate, 1), Flow::Dirty));
        assert_eq!(ran.count(), 0, "it ran on the first enter");
        assert!(m.footer().contains("y to go ahead"));
        // The corner shows the command about to run, which IS the confirmation.
        assert!(m.command().is_some_and(|c| c.asks && c.acts));
        assert!(matches!(m.on_action(Action::Key('y'), 1), Flow::Detach(_)));
        assert_eq!(ran.count(), 1);
    }

    /// Anything that is not `y` withdraws -- including a second `enter`, which
    /// is the key most likely to be leaned on.
    #[test]
    fn only_y_goes_ahead() {
        for a in [
            Action::Activate,
            Action::Key('n'),
            Action::Key('d'),
            Action::Down,
            Action::Close,
        ] {
            let (mut m, ran) = counted(menu());
            m.on_action(Action::Activate, 1);
            assert!(
                !matches!(m.on_action(a, 1), Flow::Detach(_)),
                "{a:?} ran it"
            );
            assert_eq!(ran.count(), 0, "{a:?} ran it");
        }
        // And moving the cursor withdraws it.
        let mut m = menu();
        m.focus(1);
        m.on_action(Action::Activate, 1);
        assert!(m.pending.is_some());
        m.focus(0);
        assert!(m.pending.is_none());
    }

    /// A prompt confirms AFTER the field, so what gets approved is the command
    /// with the name just typed in it rather than a template.
    #[test]
    fn a_prompt_that_confirms_shows_the_filled_command() {
        let (mut m, ran) = counted(Menu::new(
            "branch",
            "feat/x",
            vec![Item::new(
                "Rename",
                "gh api",
                Act::Prompt {
                    label: "to".into(),
                    initial: "feat/x".into(),
                    argv: vec!["gh".into(), "-f".into(), "new_name={}".into()],
                },
            )
            .confirm()],
        ));
        assert!(matches!(m.on_action(Action::Activate, 0), Flow::Ask { .. }));
        // The answer does not run it -- it asks.
        assert!(matches!(m.answered(Some("feat/y".into())), Flow::Dirty));
        assert_eq!(ran.count(), 0);
        let line = m.command().unwrap();
        assert!(
            line.asks && line.words.contains(&"new_name=feat/y".to_string()),
            "{line:?}"
        );
        match m.on_action(Action::Key('y'), 0) {
            Flow::Detach(argv) => assert_eq!(argv.last().unwrap(), "new_name=feat/y"),
            _ => panic!("y must run it"),
        }
    }

    /// Choosing an item detaches and counts it, which is how the screen
    /// underneath knows to refetch once this menu is gone.
    #[test]
    fn running_an_item_is_counted_for_the_screen_underneath() {
        let (mut m, ran) = counted(menu());
        assert_eq!(ran.count(), 0);
        assert!(matches!(m.on_action(Action::Activate, 0), Flow::Detach(_)));
        assert_eq!(ran.count(), 1);
    }

    /// A prompt asks before it runs, and runs with the answer substituted.
    #[test]
    fn a_prompt_fills_the_template_with_what_was_typed() {
        let (mut m, ran) = counted(Menu::new(
            "branch",
            "feat/x",
            vec![Item::new(
                "Rename",
                "gh api",
                Act::Prompt {
                    label: "rename feat/x to".into(),
                    initial: "feat/x".into(),
                    argv: vec!["gh".into(), "api".into(), "-f".into(), "new_name={}".into()],
                },
            )],
        ));
        // Enter asks rather than acting.
        match m.on_action(Action::Activate, 0) {
            Flow::Ask { label, initial } => {
                assert_eq!(label, "rename feat/x to");
                assert_eq!(initial, "feat/x", "a rename starts from the old name");
            }
            _ => panic!("a prompt must ask first"),
        }
        assert_eq!(ran.count(), 0, "nothing has run yet");
        match m.answered(Some("  feat/y  ".into())) {
            // Trimmed: a trailing space from a paste must not become part of
            // the branch name.
            Flow::Detach(argv) => assert_eq!(argv.last().unwrap(), "new_name=feat/y"),
            _ => panic!("an answer must run the command"),
        }
        assert_eq!(ran.count(), 1);
    }

    /// An abandoned or empty answer runs NOTHING. `--delete ""` is not
    /// something to find out about afterwards.
    #[test]
    fn an_empty_answer_is_a_cancel_rather_than_an_empty_argument() {
        let make = || {
            Menu::new(
                "branch",
                "feat/x",
                vec![Item::new(
                    "Rename",
                    "gh api",
                    Act::Prompt {
                        label: "to".into(),
                        initial: String::new(),
                        argv: vec!["gh".into(), "-f".into(), "new_name={}".into()],
                    },
                )],
            )
        };
        for answer in [None, Some(String::new()), Some("   ".into())] {
            let (mut m, ran) = counted(make());
            m.on_action(Action::Activate, 0);
            assert!(
                !matches!(m.answered(answer.clone()), Flow::Detach(_)),
                "{answer:?} ran a command"
            );
            assert_eq!(ran.count(), 0, "{answer:?} marked the menu as having run");
        }
    }

    /// An answer arriving when nothing was asked must not run the row the
    /// cursor happens to be on.
    #[test]
    fn an_unexpected_answer_does_nothing() {
        let (mut m, ran) = counted(menu());
        assert!(matches!(m.answered(Some("yes".into())), Flow::Continue));
        assert_eq!(ran.count(), 0);
    }

    /// Only enter acts. Every other key has to fall through, or a stray
    /// keystroke in a menu holding a delete would run it.
    #[test]
    fn no_other_key_can_trigger_an_item() {
        let (mut m, ran) = counted(menu());
        for a in [
            Action::Down,
            Action::Key('d'),
            Action::Key('y'),
            Action::Close,
        ] {
            assert!(matches!(m.on_action(a, 1), Flow::Continue), "{a:?} acted");
        }
        assert_eq!(ran.count(), 0);
    }

    #[test]
    fn in_tui_menu_runs_async_exec_shows_outcome_and_marks_writes() {
        let fetch = Arc::new(Fetcher::new("roest1/dotfiles"));
        let writes = Writes::default();
        let argv = vec![
            "gh".into(),
            "repo".into(),
            "edit".into(),
            "roest1/dotfiles".into(),
            "--description".into(),
            "hello".into(),
        ];
        let mut m = Menu::new(
            "description",
            "roest1/dotfiles",
            vec![Item::new(
                "Edit description",
                "gh repo edit",
                Act::Edit {
                    title: "Edit description".into(),
                    initial: "old".into(),
                    multiline: false,
                    max_len: Some(350),
                    argv: vec![
                        "gh".into(),
                        "repo".into(),
                        "edit".into(),
                        "roest1/dotfiles".into(),
                        "--description".into(),
                        "{}".into(),
                    ],
                },
            )
            .confirm()],
        )
        .with_fetch(&fetch)
        .marks(&writes);

        // Enter opens the TextBox modal (`Flow::Edit`).
        match m.on_action(Action::Activate, 0) {
            Flow::Edit {
                title,
                initial,
                multiline,
                masked,
                max_len,
            } => {
                assert_eq!(title, "Edit description");
                assert_eq!(initial, "old");
                assert!(!multiline);
                assert!(!masked);
                assert_eq!(max_len, Some(350));
            }
            _ => panic!("expected Flow::Edit"),
        }
        // Submitting text shows the `y` confirmation with the filled command.
        assert!(matches!(m.answered(Some("hello".into())), Flow::Dirty));
        assert_eq!(writes.count(), 0);
        // `y` executes in-TUI without detaching.
        assert!(matches!(m.on_action(Action::Key('y'), 0), Flow::Dirty));
        assert!(m.is_running());
        assert!(m.footer().contains("running Edit description"));

        // Completing the async command marks writes and shows green outcome.
        fetch.seed(
            Req::Exec { argv, dir: None },
            Got::Json(Arc::new(serde_json::Value::Null)),
        );
        assert!(matches!(m.tick(), Tick::Changed));
        assert!(!m.is_running());
        assert_eq!(writes.count(), 1);
        assert!(m.pane(0, 80, 20).lines.join("\n").contains("succeeded"));
    }

    #[test]
    fn browse_item_opens_url_without_detaching() {
        crate::OPENED.with_borrow_mut(Vec::clear);
        let mut m = Menu::new(
            "branch",
            "main",
            vec![Item::new(
                "Open in browser",
                "github.com/a/b",
                Act::Browse("https://github.com/a/b".into()),
            )],
        );
        assert!(matches!(m.on_action(Action::Activate, 0), Flow::Dirty));
        assert!(m.footer().contains("opened https://github.com/a/b"));
        crate::OPENED.with_borrow(|o| assert_eq!(o.as_slice(), ["https://github.com/a/b"]));
    }

    fn confirmed(act: Act) -> (Menu, Arc<Fetcher>, Writes) {
        let fetch = Arc::new(Fetcher::new("roest1/dotfiles"));
        let writes = Writes::default();
        let m = Menu::new("selection", "3", vec![Item::new("Do", "", act).confirm()])
            .with_fetch(&fetch)
            .marks(&writes);
        crate::gh::probe::commands();
        (m, fetch, writes)
    }

    /// Two of three were closed before the third failed, so what is on show is
    /// as out of date as if all three had been.
    #[test]
    fn a_command_that_failed_is_counted_as_a_write() {
        let (mut m, _, writes) = confirmed(Act::Run(vec!["sh".into()]));
        m.on_action(Action::Activate, 0);
        m.on_action(Action::Key('y'), 0);
        assert!(writes.busy());
        assert_eq!(writes.count(), 0);
        // A spinner is not news: `Changed` clears the screen each time.
        std::thread::sleep(SPINNER_EVERY + Duration::from_millis(20));
        assert!(matches!(m.tick(), Tick::Wake(_)));
        crate::gh::probe::land(|_, _, _| Got::Failed("to x\nerror: second of three".into()));
        m.tick();
        assert!(!writes.busy());
        assert_eq!(writes.count(), 1);
        // The footer has room for one line, so it is the one that says why.
        assert!(
            m.footer().ends_with("error: second of three"),
            "{}",
            m.footer()
        );
    }

    /// Opened again while the command it was left running is still out, a menu
    /// must not send it a second time: the fetcher drops that one, and the first
    /// one's answer would be read as its own.
    #[test]
    fn the_same_command_is_not_sent_over_one_still_out() {
        let (mut m, fetch, _) = confirmed(Act::Run(vec!["sh".into()]));
        fetch.send(Req::Exec {
            argv: vec!["sh".into()],
            dir: None,
        });
        m.on_action(Action::Activate, 0);
        m.on_action(Action::Key('y'), 0);
        assert!(!m.is_running());
        assert!(m.footer().contains("still running"), "{}", m.footer());
    }

    /// A secret's value is asked about like any other write, and is in none of
    /// what is drawn, sent as arguments, or printed for debugging.
    #[test]
    fn a_secret_waits_for_y_and_is_never_shown() {
        let (mut m, _, _) = confirmed(Act::Secret {
            title: "Value for X".into(),
            argv: vec!["gh".into(), "secret".into(), "set".into(), "X".into()],
        });
        let value = "hunter2-hunter2";
        for key in ['n', 'y'] {
            assert!(matches!(
                m.on_action(Action::Activate, 0),
                Flow::Edit { masked: true, .. }
            ));
            m.answered(Some(value.into()));
            assert!(crate::gh::probe::commands().is_empty(), "sent with no y");
            let shown = m.pane(0, 80, 40).lines.join("\n") + &m.footer();
            assert!(shown.contains("15 characters"), "{shown}");
            assert!(!shown.contains("hunter2"), "{shown}");
            m.on_action(Action::Key(key), 0);
        }
        let sent = crate::gh::probe::commands();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(!format!("{sent:?}").contains("hunter2"));
        let run = m.running.as_ref().expect("running");
        assert!(!format!("{:?}", run.req).contains("hunter2"));
        assert!(!m.pane(0, 80, 40).lines.join("\n").contains("hunter2"));
    }

    /// A comment is kept until GitHub has it: past a wrong key at the `y`, and
    /// past a send that failed.
    #[test]
    fn what_was_written_is_kept_until_it_is_sent() {
        let (mut m, _, _) = confirmed(Act::Edit {
            title: "Comment".into(),
            initial: String::new(),
            multiline: true,
            max_len: None,
            argv: vec!["gh".into(), "{}".into()],
        });
        let opens_on = |m: &mut Menu| match m.on_action(Action::Activate, 0) {
            Flow::Edit { initial, .. } => initial,
            _ => panic!("no text box"),
        };
        assert_eq!(opens_on(&mut m), "");
        m.answered(Some("ten minutes\nof this".into()));
        m.on_action(Action::Key('n'), 0);
        assert!(m.pane(0, 80, 40).lines.join("\n").contains("is kept"));
        assert_eq!(opens_on(&mut m), "ten minutes\nof this");
        for (answer, left) in [
            (Got::Failed("HTTP 502".into()), "again"),
            (Got::Json(Arc::new(serde_json::Value::Null)), ""),
        ] {
            m.answered(Some("again".into()));
            m.on_action(Action::Key('y'), 0);
            crate::gh::probe::land(|_, _, _| answer.clone());
            m.tick();
            assert_eq!(opens_on(&mut m), left);
        }
    }

    /// `esc` at the `y` closes the menu, and the comment went with it. The next
    /// menu for the same thing is another one, over the same screen.
    #[test]
    fn what_was_written_outlives_the_menu_it_was_written_in() {
        let fetch = Arc::new(Fetcher::new("a/b"));
        let writes = Writes::default();
        let open = |title: &str, number: &str| {
            let act = Act::Edit {
                title: "Comment".into(),
                initial: String::new(),
                multiline: true,
                max_len: None,
                argv: vec!["gh".into(), number.into(), "{}".into()],
            };
            Menu::new(
                "pull request",
                title,
                vec![Item::new("Do", "", act).confirm()],
            )
            .with_fetch(&fetch)
            .marks(&writes)
        };
        let opens_on = |m: &mut Menu| match m.on_action(Action::Activate, 0) {
            Flow::Edit { initial, .. } => initial,
            _ => panic!("no text box"),
        };
        let pane = |m: &mut Menu| m.pane(0, 80, 40).lines.join("\n");

        let mut m = open("#7 a title", "7");
        opens_on(&mut m);
        m.answered(Some("ten minutes of this".into()));
        drop(m);
        assert_eq!(opens_on(&mut open("#8 another", "8")), "");
        let mut m = open("#7 retitled since", "7");
        assert!(pane(&mut m).contains("is kept"));
        assert_eq!(opens_on(&mut m), "ten minutes of this");

        // Sent, and left while it was out.
        m.answered(Some("ten minutes of this".into()));
        m.on_action(Action::Key('y'), 0);
        drop(m);
        assert!(pane(&mut open("#7", "7")).contains("on its way"));
        crate::gh::probe::land(|_, _, _| Got::Json(Arc::new(serde_json::Value::Null)));
        assert_eq!(opens_on(&mut open("#7", "7")), "");

        // Emptied is how to be rid of one. Closing the box is not.
        for (answer, left) in [(None, "x"), (Some(String::new()), "")] {
            let mut m = open("#7", "7");
            opens_on(&mut m);
            m.answered(Some("x".into()));
            m.on_action(Action::Key('n'), 0);
            opens_on(&mut m);
            m.answered(answer);
            assert_eq!(opens_on(&mut m), left);
        }
    }
}
