//! Every key, on every row, of every screen the root can reach.
//!
//! The scenes in `shots/` drive each screen once, down one path. This drives
//! every path there is, four times over: with GitHub answering (from the
//! stand-in the scenes use, `shots/bin/gh`), not answering yet, failing, and
//! refusing. The last three are the states nobody takes a picture of and the
//! ones the rules in `AGENTS.md` were written about: a row standing in for a
//! list that failed, a pane that says "fetching" about something that is
//! never coming, a key that runs something from a row that is only a message.
//!
//! It starts where `main` does, at the user level, over the clones
//! `shots/setup` makes, and follows every `Flow::Push`. So a screen added
//! later is crawled without being listed anywhere, and a test below names the
//! ones no key could reach, so that gap is a list and not a guess. The one
//! door it cannot go through is a link under Neovim's cursor, so what is
//! behind one is opened for it (`LINKED`).
//!
//! What it holds every screen to:
//!
//! - Nothing panics, whichever key lands on whichever row.
//! - A command that changes something comes out of `y`, pressed straight
//!   after the key that asked, and out of nothing else; or it is in `ONE_KEY`
//!   with its reason.
//! - Another key in between, or the cursor moving, withdraws the question.
//! - `l` runs nothing and closes nothing.
//! - A `gh` or `git` command says which repository it means.
//! - `o` opens github.com and nowhere else, but on the screens in
//!   `OPENS_ELSEWHERE`, and there only a web address.
//! - `/` can open every group on it, or it is in `FOLDS_ITS_OWN`.
//! - Its footer names its keys one by one.
//! - A screen that asks GitHub for anything looks different once the answer
//!   is "no" than while it is still waiting.
//!
//! No `gh` runs and nothing reaches GitHub: the fetcher has no workers under
//! test, `gh::probe` lands the answers, and the only program it can start is
//! the stand-in. `shots/setup` does run `git`, to make the clones.
//!
//! Linux only, because `shots/setup` dates its commits with GNU `date`.
//! `CRAWL_SAYS=1 cargo test crawl -- --nocapture` prints how many keys each
//! crawl pressed and on which screens.

use crate::gh::{probe, Got, Req};
use crate::menu::check::{kind, names_repo, Kind};
use crate::scopes::{Denied, Granted};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tui_core::{Action, Flow, Row, Screen};

/// How GitHub answers for one crawl.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Net {
    /// As the invented account: what `shots/bin/gh` says.
    Answered,
    /// Nothing comes back.
    Waiting,
    /// Everything comes back failed.
    Failed,
    /// Everything `gh api` asked comes back refused for want of a scope.
    Denied,
}

const WHY: &str = "crawl: could not resolve host";
const SCOPE: &str = "read:crawl";

/// Commands that may run on a key other than `y`, and why each may.
///
/// `menu::check::kind` already says which `gh` verbs read and which stop and
/// ask for themselves. These are the rest: what the crawl found running on one
/// key, looked at, and left. A new entry is a decision, so it carries its
/// reason. `*` stands for any one argument.
const ONE_KEY: &[(&[&str], &str)] = &[
    (&["less"], "the pager, over a file this program just wrote"),
    (
        &["git", "-C", "*", "fetch"],
        "updates remote-tracking refs, which is what `f` says it does",
    ),
    (
        &["gh", "auth", "refresh"],
        "gh prints what it is about to grant and waits",
    ),
];

/// A document of a repository, opened as `enter` on a link to it opens it
/// (`readme::ReadmePane::follow`). A link is followed under Neovim's cursor and
/// no test starts a Neovim, so no key pressed here gets to one. Left out, a
/// document GitHub will not hand over would be a state no test draws (the
/// README's own is said before `v` opens anything), and the request for a
/// document would be in no `.calls` file for `shots/schema` to check.
const LINKED: &[(&str, &str)] = &[("sam-dev/lighthouse", "docs/wiring.md")];

/// The screens with a group row that `/` is not to open, and why.
const FOLDS_ITS_OWN: &[(&str, &str)] = &[
    (
        "Prs",
        "its count of ticks is a group so that `/` keeps it; there is nothing in it",
    ),
    (
        "Merge",
        "its group is a choice of method, and the rest is a form",
    ),
];

fn one_key(argv: &[String]) -> bool {
    ONE_KEY.iter().any(|(shape, _)| {
        shape.len() <= argv.len()
            && shape
                .iter()
                .zip(argv)
                .all(|(want, got)| *want == "*" || want == got)
    })
}

/// The invented clones, in a folder of this test's own.
struct World(PathBuf);

impl World {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("github-crawl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp folder");
        let shots = Path::new(env!("CARGO_MANIFEST_DIR")).join("shots");
        let made = std::process::Command::new(shots.join("setup"))
            .env("HOME", &dir)
            .env_remove("GITHUB_DIR")
            // This machine's git config is not part of the invented world.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("shots/setup runs: it needs bash and git");
        assert!(
            made.status.success(),
            "shots/setup failed: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        probe::stand_in_is(
            shots.join("bin/gh"),
            vec![
                ("HOME".into(), dir.clone()),
                ("GITHUB_DIR".into(), dir.join("github")),
                ("GH_MISSED".into(), dir.join("missed")),
                ("SHOTS_CALLS".into(), dir.join("calls")),
            ],
        );
        Self(dir)
    }

    /// What `main` builds, signed in as the invented account.
    fn root(&self) -> Box<dyn Screen> {
        let fetch = Arc::new(crate::gh::Fetcher::new(""));
        let root = crate::Root::rooted(self.0.join("github")).as_me("sam-dev");
        Box::new(crate::lost::Told::new(crate::user::screen(
            fetch,
            root,
            Some("sam-dev"),
        )))
    }

    /// What the stand-in was asked for and had no answer to.
    fn missed(&self) -> BTreeSet<String> {
        self.lines("missed")
    }

    /// Everything the stand-in was asked for, once each. A commit's hash
    /// depends on the day the clones were made, so it is written `SHA`.
    fn asked(&self) -> BTreeSet<String> {
        let hex = |w: &str| w.len() == 40 && w.bytes().all(|b| b.is_ascii_hexdigit());
        self.lines("calls")
            .iter()
            .map(|line| {
                line.split_inclusive(['=', '&', ' ', '/'])
                    .map(|w| match w.strip_suffix(['=', '&', ' ', '/']) {
                        Some(word) if hex(word) => format!("SHA{}", &w[40..]),
                        _ if hex(w) => "SHA".to_string(),
                        _ => w.to_string(),
                    })
                    .collect()
            })
            .collect()
    }

    fn lines(&self, file: &str) -> BTreeSet<String> {
        std::fs::read_to_string(self.0.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The short name of a screen's type: `Prs` for `github::prs::Prs`.
fn short(screen: &dyn Screen) -> &'static str {
    let name = screen.name();
    name.rsplit("::").next().unwrap_or(name)
}

fn row_text(rows: &[Row]) -> String {
    let mut out = String::new();
    for r in rows {
        out.push_str(&r.label);
        if let Some(d) = &r.detail {
            out.push_str("  ");
            out.push_str(d);
        }
        for (b, _) in &r.badges {
            out.push_str("  ");
            out.push_str(b);
        }
        out.push('\n');
    }
    out
}

/// Rows a crawl presses keys on, per list. A list longer than this repeats a
/// shape already pressed.
const ROWS: usize = 12;
/// How far below the root to follow `Flow::Push`.
const DEPTH: usize = 6;
/// A key no screen binds, for the one rule about a key that is not `y`.
const OTHER: Action = Action::Key('~');

/// What a `y` is allowed to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum May {
    /// Nothing that writes: the usual case, for every key.
    Read,
    /// Whatever the key before it asked about.
    Confirm,
}

/// One screen as the crawl found it, before any key.
struct Drawn {
    kind: &'static str,
    text: String,
}

#[derive(Default)]
struct Crawl {
    /// Every rule broken, with where.
    broken: Vec<String>,
    /// Screens by where they are, each crawled once.
    drew: BTreeMap<String, Drawn>,
    presses: usize,
    /// Commands that changed something and came out of a `y` that was asked
    /// for. Counted so the rule about them cannot pass by never seeing one.
    confirmed: BTreeSet<String>,
    /// How many times a question was withdrawn and `y` then pressed.
    withdrawn: usize,
    /// The repository the screens being crawled belong to, when there is one.
    slug: Option<String>,
    /// What the stand-in already said, so a list re-read after every write is
    /// one process and not hundreds.
    said: RefCell<HashMap<(String, Req), Got>>,
}

impl Crawl {
    fn run(net: Net, world: &World) -> Self {
        let mut crawl = Self::default();
        let mut root = world.root();
        crawl.visit(net, root.as_mut(), "root", 0);
        for (repo, path) in LINKED {
            let fetch = Arc::new(crate::gh::Fetcher::new(repo));
            let mut doc = crate::doc::Doc::linked(repo, path, None, None, fetch);
            crawl.slug = Some(repo.to_string());
            crawl.visit(net, &mut doc, &format!("linked {path}"), 0);
        }
        crawl
    }

    fn answer(&self, net: Net, repo: &str, req: &Req, seen: &Mutex<Granted>) -> Got {
        // `Req::Cmd`, `Req::Do`, and `Req::Exec` do not go through `gh api`, so
        // there is no header to refuse them by: they can only fail.
        let plain = matches!(
            req,
            Req::Cmd { .. }
                | Req::Text { .. }
                | Req::Do { .. }
                | Req::Exec { .. }
                | Req::ExecStdin { .. }
        );
        match net {
            Net::Denied if !plain => Got::Denied(Denied {
                accepted: vec![SCOPE.into()],
                suggest: SCOPE.into(),
            }),
            Net::Answered => match req {
                // The stand-in answers nothing that writes. It worked, so the
                // screen goes on to whatever it does after a write.
                Req::Do { .. } | Req::Exec { .. } | Req::ExecStdin { .. } => {
                    Got::Json(Arc::new(serde_json::Value::Null))
                }
                _ => self
                    .said
                    .borrow_mut()
                    .entry((repo.to_string(), req.clone()))
                    .or_insert_with(|| probe::ask(repo, req, seen))
                    .clone(),
            },
            _ => Got::Failed(WHY.into()),
        }
    }

    /// Let what was asked for land, as this crawl's GitHub answers, until the
    /// screen stops asking.
    fn settle(&self, net: Net, screen: &mut dyn Screen) {
        for _ in 0..8 {
            let landed = match net {
                Net::Waiting => 0,
                net => probe::land(|repo, req, seen| self.answer(net, repo, req, seen)),
            };
            screen.tick();
            if landed == 0 {
                break;
            }
        }
    }

    /// One screen, or each tab of one that has tabs.
    fn visit(&mut self, net: Net, screen: &mut dyn Screen, trail: &str, depth: usize) {
        let Some(tabs) = screen.tabs() else {
            self.body(net, screen, trail, depth);
            return;
        };
        let outer = self.slug.clone();
        if let Some(label) = tabs.label.filter(|l| l.contains('/')) {
            self.slug = Some(label);
        }
        // From the tab it opened on, round to where it started.
        for i in 0..tabs.names.len() {
            let name = &tabs.names[(tabs.active + i) % tabs.names.len()];
            // The tab's words, without the glyph in front of them.
            let name = name.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
            self.body(net, screen, &format!("{trail} > {name}"), depth);
            screen.on_action(Action::NextTab, 0);
        }
        self.slug = outer;
    }

    fn body(&mut self, net: Net, screen: &mut dyn Screen, trail: &str, depth: usize) {
        if self.drew.contains_key(trail) {
            return;
        }
        self.settle(net, screen);
        let kind = short(screen);
        let text = self.draw(screen);
        self.drew.insert(trail.to_string(), Drawn { kind, text });
        self.folds(screen, kind, trail);
        let mut on = Press {
            net,
            trail,
            depth,
            side: false,
            sel: 0,
        };
        for side in [false, true] {
            on.side = side;
            let count = |s: &mut dyn Screen| {
                if side {
                    s.sidebar().len()
                } else {
                    s.rows().len()
                }
            };
            // Counted again at each row: a key that opens a group puts rows in
            // the list, and a count from before would leave the last ones out.
            let mut sel = 0;
            while sel < count(screen).min(ROWS) {
                on.sel = sel;
                self.row(screen, &on);
                sel += 1;
            }
            // Tick everything that ticks, then enter on every row again: what
            // a row offers can depend on what is ticked below it.
            for pass in [
                vec![Action::Key(' ')],
                vec![Action::Activate, Action::Key('y')],
            ] {
                let mut sel = 0;
                while sel < count(screen).min(ROWS) {
                    on.sel = sel;
                    screen.focus(sel);
                    for (i, action) in pass.iter().enumerate() {
                        let may = if i == 0 { May::Read } else { May::Confirm };
                        self.press(screen, &on, *action, may);
                    }
                    sel += 1;
                }
            }
            // `h` closes a group and takes the rows under it away, so it is
            // pressed last of all, from the bottom row up.
            for sel in (0..count(screen).min(ROWS)).rev() {
                on.sel = sel;
                screen.focus(sel);
                self.press(screen, &on, Action::Close, May::Read);
            }
        }
        for url in crate::OPENED.take() {
            let elsewhere = OPENS_ELSEWHERE.iter().any(|(k, _)| *k == kind)
                && (url.starts_with("https://") || url.starts_with("http://"));
            if !url.starts_with("https://github.com/") && !elsewhere {
                self.broken
                    .push(format!("{trail} [{kind}]: `o` opened {url}"));
            }
        }
    }

    /// Every key on one row.
    /// `/` opens the groups by what `folds` hands it, so that has to be every
    /// group, in the order they are drawn. Asked through the hosts around the
    /// screen, which have each to pass it on.
    fn folds(&mut self, screen: &mut dyn Screen, kind: &'static str, trail: &str) {
        let groups = |screen: &mut dyn Screen| -> Vec<bool> {
            let rows = screen.rows();
            rows.iter()
                .filter(|r| r.group)
                .map(|r| r.expanded)
                .collect()
        };
        let drawn = groups(screen);
        if drawn.is_empty() || FOLDS_ITS_OWN.iter().any(|(k, _)| *k == kind) {
            return;
        }
        let was: Vec<bool> = screen.folds().iter().map(|f| **f).collect();
        screen.folds().into_iter().for_each(|f| *f = !*f);
        let turned: Vec<bool> = drawn.iter().map(|open| !open).collect();
        if was != drawn || groups(screen) != turned {
            self.broken
                .push(format!("{trail} [{kind}]: `/` cannot open every group"));
        }
        for (f, was) in screen.folds().into_iter().zip(was) {
            *f = was;
        }
    }

    fn row(&mut self, screen: &mut dyn Screen, on: &Press) {
        // The cursor arrives, which is the only time the app says so.
        screen.focus(on.sel);
        // `y` with nothing asked.
        self.press(screen, on, Action::Key('y'), May::Read);
        for key in keys() {
            let before = on.rows(screen).len();
            self.press(screen, on, key, May::Read);
            let wrote = self.press(screen, on, Action::Key('y'), May::Confirm);
            let mut pressed = 1;
            if wrote {
                // It asked, and `y` did it. Asked again, anything else has
                // to withdraw the question: another key, or the cursor moving.
                self.press(screen, on, key, May::Read);
                self.press(screen, on, OTHER, May::Read);
                self.press(screen, on, Action::Key('y'), May::Read);
                self.press(screen, on, key, May::Read);
                // Away and back, as the app says it: only when it moved.
                let rows = on.rows(screen);
                let other = (0..rows.len()).find(|i| *i != on.sel && rows[*i].selectable);
                if let Some(other) = other.filter(|_| !on.side) {
                    screen.focus(other);
                    screen.focus(on.sel);
                    self.press(screen, on, Action::Key('y'), May::Read);
                    self.withdrawn += 1;
                }
                self.withdrawn += 1;
                pressed += 2;
            }
            // A key that opened or closed something is pressed once more, so
            // the rows below are there for the keys still to come.
            if on.rows(screen).len() != before && pressed % 2 == 1 {
                self.press(screen, on, key, May::Read);
            }
        }
    }

    /// One key on one row, and everything that follows from it. Whether a
    /// command that changes something came of it.
    fn press(&mut self, screen: &mut dyn Screen, on: &Press, action: Action, may: May) -> bool {
        // An earlier key may have closed a group or emptied the list.
        let rows = on.rows(screen);
        let Some(row) = rows.get(on.sel).filter(|r| r.selectable) else {
            return false;
        };
        let at = format!(
            "{} [{}] row {} {action:?} ({})",
            on.trail,
            short(screen),
            on.sel,
            row.label
        );
        if !on.side {
            screen.pane(on.sel, 88, 36);
        }
        let was_tab = screen.tabs().map(|t| t.active);
        let flow = if on.side {
            screen.on_sidebar(action, on.sel)
        } else {
            screen.on_action(action, on.sel)
        };
        self.presses += 1;
        // Before the flow is followed: a screen it opens has keys of its own.
        let mut wrote = false;
        for (argv, placed) in probe::commands() {
            wrote |= self.ran(&argv, action, may, &at, placed);
        }
        wrote |= self.judge(screen, flow, on, action, may, &at);
        self.settle(on.net, screen);
        // If a key (e.g. `p` on a branch) switched tabs, step back to the tab
        // being crawled so the rest of its rows and keys are still exercised.
        if let Some(target) = was_tab {
            for _ in 0..8 {
                if screen.tabs().is_none_or(|t| t.active == target) {
                    break;
                }
                screen.on_action(Action::NextTab, 0);
            }
        }
        // A wrapper that forgets to hand them on answers `None`, and its whole
        // footer goes back to one grey.
        if screen.footer_items().is_none() {
            self.broken.push(format!("{at}: its footer names no keys"));
        }
        wrote
    }

    fn judge(
        &mut self,
        screen: &mut dyn Screen,
        flow: Flow,
        on: &Press,
        action: Action,
        may: May,
        at: &str,
    ) -> bool {
        match flow {
            Flow::Push(mut child) => {
                if on.depth < DEPTH {
                    let next = format!("{} > {}", on.trail, child.title());
                    self.visit(on.net, child.as_mut(), &next, on.depth + 1);
                }
                false
            }
            Flow::Detach(argv) => self.ran(&argv, action, may, at, false),
            Flow::DetachIn { argv, .. } => self.ran(&argv, action, may, at, true),
            Flow::EditPty { argv, .. } => {
                self.ran(crate::user::boxed_command(&argv), action, may, at, false)
            }
            Flow::Ask { .. } | Flow::Edit { .. } => {
                // Typed, and taken, and so is whatever is asked next: a secret's
                // name, then its value. What comes back is judged as the key
                // that asked: an answer is not a `y`.
                for _ in 0..4 {
                    match screen.answered(Some("crawl".into())) {
                        Flow::Ask { .. } | Flow::Edit { .. } => {}
                        flow => return self.judge(screen, flow, on, action, may, at),
                    }
                }
                self.broken.push(format!("{at}: never stopped asking"));
                false
            }
            Flow::Pop | Flow::Quit if action == Action::Open => {
                self.broken.push(format!("{at}: `l` closed the screen"));
                false
            }
            _ => false,
        }
    }

    /// A command a key produced: handed to the terminal, or sent to `gh`.
    /// `placed` when the folder it runs in was said beside the argv. Whether
    /// it changes something.
    fn ran(&mut self, argv: &[String], action: Action, may: May, at: &str, placed: bool) -> bool {
        let line = argv.join(" ");
        if action == Action::Open {
            self.broken.push(format!("{at}: `l` ran `{line}`"));
        }
        // The fetcher's commands are `gh` without the word.
        let mut whole = argv.to_vec();
        let named = matches!(
            whole.first().map(String::as_str),
            Some("gh" | "git" | "sh" | "less")
        );
        if !named {
            whole.insert(0, "gh".into());
        }
        let writes = kind(&whole) == Kind::Writes && !one_key(&whole);
        if writes && may == May::Confirm && action == Action::Key('y') {
            self.confirmed.insert(short_command(&whole));
        } else if writes {
            self.broken
                .push(format!("{at}: `{line}` ran without being asked about"));
        }
        let needs_repo = match whole.first().map(String::as_str) {
            Some("git") => true,
            Some("gh") => whole.get(1).map(String::as_str) != Some("auth"),
            _ => false,
        };
        if needs_repo && !placed {
            let said = self
                .slug
                .as_deref()
                .is_some_and(|slug| names_repo(&whole, slug));
            if !said {
                self.broken.push(format!(
                    "{at}: `{line}` does not say which repository ({:?})",
                    self.slug
                ));
            }
        }
        writes
    }

    /// Everything a screen is showing: its rows, and the pane beside each.
    fn draw(&self, screen: &mut dyn Screen) -> String {
        let mut out = format!("{}\n{}", screen.title(), row_text(&screen.sidebar()));
        let rows = screen.rows();
        out.push_str(&row_text(&rows));
        for (sel, row) in rows.iter().enumerate().take(ROWS) {
            if row.selectable {
                screen.focus(sel);
                out.push_str(&screen.pane(sel, 88, 36).lines.join("\n"));
                out.push('\n');
            }
        }
        out.push_str(&screen.footer());
        out
    }
}

/// Where a key is being pressed.
struct Press<'a> {
    net: Net,
    trail: &'a str,
    depth: usize,
    /// In the sidebar, not the list.
    side: bool,
    sel: usize,
}

impl Press<'_> {
    fn rows(&self, screen: &mut dyn Screen) -> Vec<Row> {
        if self.side {
            screen.sidebar()
        } else {
            screen.rows()
        }
    }
}

/// A command without what varies from row to row: its verbs and its flags,
/// and for `gh api` the method and what kind of thing the path is.
fn short_command(argv: &[String]) -> String {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    // The one command that goes through a shell: `gh`, once for each number.
    if let Some(at) = words
        .iter()
        .position(|w| *w == "gh")
        .filter(|_| words[0] == "sh")
    {
        return format!("each: {}", short_command(&argv[at..]));
    }
    let mut out: Vec<String> = Vec::new();
    // `gh pr merge`, but `git switch`: the word after that is a branch.
    let most = if words[0] == "git" { 2 } else { 3 };
    let mut verbs = true;
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        i += 1;
        match w {
            // Flags whose value is a place or a field, not a kind of change.
            "-C" | "--repo" | "-f" | "-F" | "--body" => i += 1,
            "--silent" => {}
            "-X" => {
                out.extend(words.get(i).map(|m| format!("-X {m}")));
                i += 1;
            }
            _ if w.starts_with("--") => {
                verbs = false;
                out.push(w.split('=').next().unwrap_or(w).to_string());
            }
            _ if w.starts_with("repos/") => {
                // repos/{owner}/{name}/{kind}/.../{last}
                let parts: Vec<&str> = w.split('/').collect();
                out.extend(parts.get(3).map(|kind| kind.to_string()));
                out.extend(
                    parts
                        .last()
                        .filter(|l| **l == "rename")
                        .map(|l| l.to_string()),
                );
            }
            _ if verbs
                && w.chars().all(|c| c.is_ascii_lowercase() || c == '-')
                && out.len() < most =>
            {
                out.push(w.to_string());
            }
            _ => verbs = verbs && out.len() < 2,
        }
    }
    out.join(" ")
}

/// What a row is sent besides `y`: `l`, every key a screen could bind, and
/// enter. `h` has a pass of its own, after.
fn keys() -> Vec<Action> {
    let letters = ('a'..='z').chain('A'..='Z').filter(|c| *c != 'y');
    let mut keys = vec![Action::Open];
    keys.extend(letters.chain([' ']).map(Action::Key));
    keys.push(Action::Activate);
    keys
}

/// What the crawls found, as text: nothing of the screens is kept.
struct Found {
    broken: Vec<String>,
    drew: BTreeMap<String, (&'static str, String)>,
    presses: usize,
    confirmed: BTreeSet<String>,
    withdrawn: usize,
}

struct Crawled {
    by: BTreeMap<Net, Found>,
    missed: BTreeSet<String>,
    asked: BTreeSet<String>,
}

/// The four crawls, run once for every test here.
fn crawled() -> &'static Crawled {
    static ONCE: OnceLock<Crawled> = OnceLock::new();
    ONCE.get_or_init(|| {
        let world = World::new();
        let mut by = BTreeMap::new();
        for net in [Net::Answered, Net::Waiting, Net::Failed, Net::Denied] {
            let crawl = Crawl::run(net, &world);
            let found = Found {
                broken: crawl.broken,
                drew: crawl
                    .drew
                    .into_iter()
                    .map(|(trail, d)| (trail, (d.kind, d.text)))
                    .collect(),
                presses: crawl.presses,
                confirmed: crawl.confirmed,
                withdrawn: crawl.withdrawn,
            };
            by.insert(net, found);
        }
        Crawled {
            by,
            missed: world.missed(),
            asked: world.asked(),
        }
    })
}

/// The rules, over everything the crawl reached, in all four states.
#[test]
fn no_key_on_any_row_breaks_a_rule() {
    let mut broken: Vec<String> = Vec::new();
    for (net, found) in &crawled().by {
        if std::env::var_os("CRAWL_SAYS").is_some() {
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for (kind, _) in found.drew.values() {
                *kinds.entry(kind).or_default() += 1;
            }
            eprintln!(
                "{net:?}: {} keys on {} screens {kinds:?}",
                found.presses,
                found.drew.len()
            );
        }
        broken.extend(found.broken.iter().map(|b| format!("{net:?}: {b}")));
    }
    broken.sort();
    broken.dedup();
    assert!(
        broken.is_empty(),
        "{} broken:\n{}",
        broken.len(),
        broken.join("\n")
    );
}

/// Every kind of command the crawl saw change something, each after its `y`.
///
/// The rule about `y` is only worth its pass if the crawl saw writes come out
/// of one. A command that leaves this list is a write the crawl stopped
/// reaching; one that joins it is a new way to change something.
const CONFIRMED: &[&str] = &[
    "each: gh pr close",
    "each: gh pr edit --add-label",
    "each: gh pr edit --add-reviewer",
    "each: gh pr reopen",
    "gh api -X DELETE environments",
    "gh api -X POST branches rename",
    "gh api -X PUT environments",
    "gh pr checkout",
    "gh pr comment",
    "gh pr create --head --base --title",
    "gh pr edit --add-label",
    "gh pr edit --add-reviewer",
    "gh pr edit --title",
    "gh pr merge --disable-auto",
    "gh pr merge --merge --delete-branch --auto",
    "gh pr merge --merge --delete-branch --match-head-commit",
    "gh pr ready",
    "gh pr ready --undo",
    "gh pr review --approve",
    "gh pr review --request-changes",
    "gh pr update-branch",
    "gh repo edit --add-topic",
    "gh repo edit --default-branch",
    "gh repo edit --description",
    "gh repo edit --remove-topic",
    "gh run cancel",
    "gh run rerun",
    "gh run rerun --failed",
    "gh secret delete",
    "gh secret delete --env",
    "gh secret set",
    "gh secret set --env",
    "gh workflow run --ref",
    "git push --delete",
    "git switch",
];

#[test]
fn the_crawl_confirms_the_writes_it_is_there_to_watch() {
    let found = &crawled().by[&Net::Answered];
    let seen: Vec<&str> = found.confirmed.iter().map(String::as_str).collect();
    assert_eq!(seen, CONFIRMED, "left: what the crawl confirmed with `y`");
    assert!(
        found.withdrawn > 20,
        "{} questions withdrawn",
        found.withdrawn
    );
}

/// Screens whose `o` may open a web address off github.com, and why each may.
const OPENS_ELSEWHERE: &[(&str, &str)] = &[
    (
        "Account",
        "the profile's own links, a website and accounts elsewhere, which the \
         signed-in user typed into their profile; only http and https (`Link::new`)",
    ),
    (
        "Doc",
        "the links of a document, each with its address on its row, as on \
         github.com; only http and https (`doc::goes`)",
    ),
];

/// Screens that draw the same thing whether GitHub has not answered or has
/// refused, because they ask it for nothing: what they show comes from the
/// disk or from the screen that opened them.
///
/// Every other screen has to look different once the answer is "no", which is
/// rule 8: failed is not loading. A screen that lands in this list by
/// mistake is one that says "fetching" forever.
const ASKS_NOTHING: &[&str] = &["Menu", "RepoSettings", "Root"];

#[test]
fn a_screen_that_was_refused_does_not_look_like_one_still_waiting() {
    let by = &crawled().by;
    let mut wrong: BTreeSet<String> = BTreeSet::new();
    for other in [Net::Failed, Net::Denied] {
        for (trail, (kind, text)) in &by[&other].drew {
            let Some((_, waiting)) = by[&Net::Waiting].drew.get(trail) else {
                continue;
            };
            let quiet = ASKS_NOTHING.contains(kind)
                || (*kind == "PrForm" && trail.contains("new pull request"))
                || (*kind == "Viewer"
                    && !trail.contains("\u{b7} diff")
                    && !trail.contains("\u{b7} changed files"));
            if (text == waiting) != quiet {
                wrong.insert(format!("{other:?}: {trail} [{kind}] drew the same"));
            }
            // And says why. What `gh` runs for itself cannot be refused for
            // a scope, only fail, so a refused screen may be saying either.
            let says = text.contains(WHY) || (other == Net::Denied && text.contains(SCOPE));
            if !quiet && !says {
                wrong.insert(format!("{other:?}: {trail} [{kind}] does not say why"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "refused has to look different from waiting and say why, unless in ASKS_NOTHING:\n{}",
        wrong.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// Screens no key reaches. Empty, and meant to stay so.
const NOT_REACHED: &[&str] = &[];

#[test]
fn the_crawl_reaches_every_screen() {
    let reached: BTreeSet<&str> = crawled()
        .by
        .values()
        .flat_map(|f| f.drew.values().map(|(kind, _)| *kind))
        .collect();
    let all: BTreeSet<&str> = crate::tests::SHOWN.iter().map(|(name, _)| *name).collect();
    let missed: BTreeSet<&str> = all.difference(&reached).copied().collect();
    let named: BTreeSet<&str> = NOT_REACHED.iter().copied().collect();
    assert_eq!(missed, named, "left: screens the crawl did not reach");
    let unknown: Vec<&&str> = reached.difference(&all).collect();
    assert!(
        unknown.is_empty(),
        "the crawl reached screens that are in no scene: {unknown:?}"
    );
}

/// What the app asks for that the stand-in cannot answer. A picture of that
/// screen would show a failure, and so would this crawl.
#[test]
fn the_stand_in_answers_everything_the_crawl_asks() {
    let missed = &crawled().missed;
    assert!(
        missed.is_empty(),
        "shots/bin/gh has no answer to:\n{}",
        missed.iter().cloned().collect::<Vec<_>>().join("\n")
    );
}

/// Every request the app can be made to send, kept in `shots/crawl.calls`.
///
/// The scenes keep what each picture asked for; this is the rest, down every
/// path a key opens. So a new request, or one that stops, is a line in the
/// pull request, and `shots/schema` holds each REST one to GitHub's own
/// description of its API. After a change that is meant:
/// `CRAWL_UPDATE=1 cargo test crawl`, then read the diff.
#[test]
fn the_crawl_asks_for_what_is_written_down() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("shots/crawl.calls");
    let asked: String = crawled().asked.iter().map(|l| format!("{l}\n")).collect();
    if std::env::var_os("CRAWL_UPDATE").is_some() {
        std::fs::write(&file, &asked).expect("shots/crawl.calls is written");
        return;
    }
    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    let (now, then): (BTreeSet<&str>, BTreeSet<&str>) =
        (asked.lines().collect(), kept.lines().collect());
    let new: Vec<&&str> = now.difference(&then).collect();
    let gone: Vec<&&str> = then.difference(&now).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "the app's requests changed. New: {new:#?}\nNo longer asked: {gone:#?}\n\
         If that is meant: CRAWL_UPDATE=1 cargo test crawl, and commit shots/crawl.calls"
    );
}
