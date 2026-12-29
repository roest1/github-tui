//! The root screen: your repos, grouped by where you filed them.
//!
//! This is the screen the port hangs off. `github` is repo-scoped today --
//! `__gh_repo` is `gh repo view` in the cwd, and every screen inherits that
//! ambient repo -- and the target is account-scoped, because the goal is not
//! opening a browser for anything done weekly. Adding a root later is cheap;
//! threading scope through screens written against an ambient repo is not.
//!
//! It reads the disk and nothing else. No API call happens before the first
//! frame, which is the rule the fzf implementation already follows and the
//! reason it opens instantly. Live data -- open PRs, failing runs, ahead/behind
//! -- fills in after, and is the next increment rather than a missing half:
//! "which of my repos are in what state" is already a question github.com
//! cannot answer, and this answers it offline.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tui_core::{nav::Action, Canvas, Flow, FooterItem, Pane, Row, Screen, Split, Tabs, Tick};

use crate::index::{self, Remote, Repo};
use crate::keys::{key, note, said};

/// Shared one-shot request from `Branches` to jump to the `Pull Requests` tab
/// focused on a specific PR number.
#[derive(Clone, Default)]
pub(crate) struct PrJump {
    switch: Arc<AtomicBool>,
    target: Arc<AtomicU64>,
}

impl PrJump {
    pub(crate) fn to(&self, pr: u64) {
        self.target.store(pr, Ordering::Relaxed);
        self.switch.store(true, Ordering::Relaxed);
    }

    pub(crate) fn take_switch(&self) -> bool {
        self.switch.swap(false, Ordering::Relaxed)
    }

    pub(crate) fn peek_target(&self) -> Option<u64> {
        let n = self.target.load(Ordering::Relaxed);
        (n > 0).then_some(n)
    }

    pub(crate) fn clear_target(&self) {
        self.target.store(0, Ordering::Relaxed);
    }
}

/// Thin wrapper around `tui_core::Host` for a repository's tabs.
///
/// Handles cross-tab signals that `Host` itself does not know about:
/// - jumping from a branch's `#N` badge straight to the Pull Requests tab
///   focused on PR `#N`, and
/// - notifying `About` when switching back onto it so its language bar animates.
struct RepoHost {
    host: tui_core::Host,
    jump: PrJump,
    about_entered: Arc<AtomicBool>,
}

const TAB_ABOUT: usize = 0;
const TAB_PRS: usize = 2;

impl RepoHost {
    fn switch_to_prs(&mut self) -> Flow {
        for _ in 0..5 {
            if self.host.tabs().is_some_and(|t| t.active == TAB_PRS) {
                break;
            }
            // The host keeps the row it is given here as where the tab was
            // left. Given 0, Branches came back on its first row.
            let at = self.host.initial_sel();
            self.host.on_action(Action::NextTab, at);
        }
        // Clear any remembered mark on Pull Requests so `Host::initial_sel`
        // asks `Prs::initial_sel()` for the jumped-to PR row.
        let _ = self.host.on_action(Action::Key('\0'), 0);
        Flow::Retarget
    }
}

impl Screen for RepoHost {
    fn status(&self, cols: u16) -> String {
        self.host.status(cols)
    }
    fn title(&self) -> String {
        self.host.title()
    }
    fn tabs(&self) -> Option<Tabs> {
        self.host.tabs()
    }
    fn rows(&mut self) -> Vec<Row> {
        self.host.rows()
    }
    fn folds(&mut self) -> Vec<&mut bool> {
        self.host.folds()
    }
    fn narrowed(&mut self, left: Option<&[usize]>) -> bool {
        self.host.narrowed(left)
    }
    fn split(&self) -> Split {
        self.host.split()
    }
    fn sidebar(&mut self) -> Vec<Row> {
        self.host.sidebar()
    }
    fn on_sidebar(&mut self, action: Action, sel: usize) -> Flow {
        self.host.on_sidebar(action, sel)
    }
    fn on_pane(&mut self, action: Action, sel: usize) -> Flow {
        self.host.on_pane(action, sel)
    }
    fn answered(&mut self, text: Option<String>) -> Flow {
        self.host.answered(text)
    }
    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        self.host.footer_items()
    }
    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        self.host.pane(sel, cols, rows)
    }
    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.host.canvas()
    }
    fn tick(&mut self) -> Tick {
        if self.jump.take_switch() {
            let _ = self.switch_to_prs();
            // Not `Changed`: that leaves the cursor at the branch's position,
            // which is some other pull request's row here.
            return Tick::Retarget;
        }
        self.host.tick()
    }
    fn focus(&mut self, sel: usize) {
        self.host.focus(sel);
    }
    fn initial_sel(&self) -> usize {
        self.host.initial_sel()
    }
    fn initial_side_sel(&self) -> Option<usize> {
        self.host.initial_side_sel()
    }
    fn opens_on_tabs(&self) -> bool {
        self.host.opens_on_tabs()
    }
    fn name(&self) -> &'static str {
        self.host.name()
    }
    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        let was = self.host.tabs().map(|t| t.active);
        let flow = self.host.on_action(action, sel);
        if self.jump.take_switch() {
            return self.switch_to_prs();
        }
        let now = self.host.tabs().map(|t| t.active);
        if now == Some(TAB_ABOUT) && was != Some(TAB_ABOUT) {
            self.about_entered.store(true, Ordering::Relaxed);
        }
        flow
    }
}

pub struct Root {
    /// The signed-in login, for the pull request screen's "me at the top".
    /// Empty when it could not be read without the network; never a
    /// placeholder, since it is offered on as a person to filter by.
    me: String,
    root: PathBuf,
    repos: Vec<Repo>,
    /// Lane names in display order, with the index of each repo under them.
    lanes: Vec<(String, Vec<usize>)>,
    open: Vec<bool>,
    status: String,
    focus_sel: usize,
    /// The row to open on, answered to `Screen::initial_sel`. Set by
    /// `focused_on`; 0 otherwise.
    start_sel: usize,
}

/// One row's meaning, resolved once so `pane`, `on_action` and `footer` cannot
/// disagree -- the same reason `dots::console::At` exists, and the same bug it
/// was introduced to stop.
enum At {
    Lane(usize),
    Repo(usize),
    Nothing,
}

impl Default for Root {
    fn default() -> Self {
        Self::new()
    }
}

/// Are these two clones of one GitHub repository?
///
/// Only a GitHub remote is an identity. `slug()` is not: it answers `local
/// only` for EVERY clone with no origin and the same `not github` line for
/// every clone on one foreign host, so comparing slugs matched a repo with no
/// remote to the first other repo with no remote, and `github` opened with
/// the cursor on a clone that had nothing to do with where you were standing.
///
/// Case is ignored because GitHub ignores it: `Roest1/Site` and `roest1/site`
/// are one repository, and remotes get typed both ways.
fn same_github_repo(a: &Repo, b: &Repo) -> bool {
    match (&a.remote, &b.remote) {
        (
            Remote::GitHub { owner, name },
            Remote::GitHub {
                owner: other_owner,
                name: other_name,
            },
        ) => owner.eq_ignore_ascii_case(other_owner) && name.eq_ignore_ascii_case(other_name),
        _ => false,
    }
}

impl Root {
    pub fn new() -> Self {
        Self::rooted(index::root_dir())
    }

    /// The index root injected, for the reason `dots::repo`'s functions take
    /// one: the tests must read a tree they built, not this machine's.
    pub fn rooted(root: PathBuf) -> Self {
        let repos = index::scan(&root);
        let mut lanes: Vec<(String, Vec<usize>)> = Vec::new();
        for (i, r) in repos.iter().enumerate() {
            // Organisations have their own top-level Orgs tab; keep Repos to
            // personal lanes (`private`, `public`, etc.). `self.repos` still
            // holds every clone so `repo_map()`, `clones()`, and `open_for()`
            // work for org clones too.
            if r.lane == "orgs" || r.lane.starts_with("orgs/") {
                continue;
            }
            match lanes.last_mut() {
                // `scan` sorts by lane, so equal lanes are already adjacent and
                // this is a run-length pass rather than a group-by.
                Some((name, ids)) if *name == r.lane => ids.push(i),
                _ => lanes.push((r.lane.clone(), vec![i])),
            }
        }
        // Start collapsed so `private` and `public` are two compact rows on
        // arrival; `focused_on` still opens the lane of the repo you are
        // standing in.
        let open = vec![false; lanes.len()];
        Self {
            me: String::new(),
            root,
            repos,
            lanes,
            open,
            status: String::new(),
            focus_sel: 0,
            start_sel: 0,
        }
    }

    /// Every clone of a GitHub repository, by `owner/name` in lower case,
    /// which is how GitHub compares them.
    pub fn clones(&self) -> std::collections::HashMap<String, PathBuf> {
        self.repos
            .iter()
            .filter_map(|r| match &r.remote {
                Remote::GitHub { owner, name } => {
                    Some((format!("{owner}/{name}").to_lowercase(), r.path.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Full `Repo` records by lowercase `owner/name`, including org clones, so
    /// the Orgs tab can open any org repository that is cloned locally.
    pub(crate) fn repo_map(&self) -> std::collections::HashMap<String, Repo> {
        self.repos
            .iter()
            .filter_map(|r| match &r.remote {
                Remote::GitHub { owner, name } => {
                    Some((format!("{owner}/{name}").to_lowercase(), r.clone()))
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn me(&self) -> &str {
        &self.me
    }

    pub fn as_me(mut self, me: &str) -> Self {
        self.me = me.to_string();
        self
    }

    /// Select this repo on arrival, opening its lane.
    ///
    /// What `github` run inside a repo does: the list opens with the cursor
    /// on the repo you are standing in, so `enter` is that repo and `q` back
    /// out of it lands where you started rather than at the top.
    pub fn focused_on(mut self, repo: &Repo) -> Self {
        let found = self
            .repos
            .iter()
            .position(|r| r.path == repo.path)
            // A repo outside ~/github has no row here. Matching on identity
            // rather than path then still lands on the right row if a second
            // clone of it happens to be filed in the index.
            .or_else(|| self.repos.iter().position(|r| same_github_repo(r, repo)));
        let Some(i) = found else {
            return self;
        };
        let Some(lane) = self.lanes.iter().position(|(_, ids)| ids.contains(&i)) else {
            return self;
        };
        self.open[lane] = true;
        self.start_sel = self.row_of_repo(i).unwrap_or(0);
        self
    }

    fn row_of_repo(&self, target: usize) -> Option<usize> {
        let mut row = 0;
        for (l, (_, ids)) in self.lanes.iter().enumerate() {
            row += 1;
            if self.open[l] {
                for &i in ids {
                    if i == target {
                        return Some(row);
                    }
                    row += 1;
                }
            }
            row += 1; // spacer
        }
        None
    }

    fn at(&self, sel: usize) -> At {
        let mut row = 0;
        for (l, (_, ids)) in self.lanes.iter().enumerate() {
            if sel == row {
                return At::Lane(l);
            }
            row += 1;
            if self.open[l] {
                for &i in ids {
                    if sel == row {
                        return At::Repo(i);
                    }
                    row += 1;
                }
            }
            row += 1; // spacer
        }
        At::Nothing
    }

    /// Distinct GitHub owners in a lane, most-repos-first.
    ///
    /// The first is the lane's expected owner, which is what lets a row stay
    /// quiet when it is the unremarkable case.
    fn lane_owners(&self, l: usize) -> Vec<String> {
        let mut counted: Vec<(String, usize)> = Vec::new();
        for &i in &self.lanes[l].1 {
            if let Remote::GitHub { owner, .. } = &self.repos[i].remote {
                match counted.iter_mut().find(|(o, _)| o == owner) {
                    Some((_, n)) => *n += 1,
                    None => counted.push((owner.clone(), 1)),
                }
            }
        }
        // Stable within equal counts, so the order does not flicker between
        // runs on a lane where two owners are tied.
        counted.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        counted.into_iter().map(|(o, _)| o).collect()
    }

    /// A row's second column: what is worth saying about THIS repo.
    ///
    /// Not always the slug. On the real tree most rows are `roest1/finpulse`
    /// sitting in a directory called `finpulse` inside a lane whose owner is
    /// already `roest1` — thirteen rows of a column repeating what the row and
    /// its heading both already said, which also pushed the genuinely different
    /// ones off the end of a truncated column. Same principle as the branch
    /// badge: say the unusual thing.
    ///
    ///   the directory was renamed        -> owner/name
    ///   someone else's, in your lane     -> owner/name
    ///   no remote, or not github         -> what it is instead
    ///   filed in a subfolder             -> that subfolder
    ///   otherwise                        -> nothing
    fn repo_detail(&self, l: usize, i: usize) -> String {
        let repo = &self.repos[i];
        match &repo.remote {
            Remote::GitHub { owner, name } => {
                let expected = self.lane_owners(l);
                if *name != repo.dir || expected.first().map(String::as_str) != Some(owner.as_str())
                {
                    repo.slug()
                } else {
                    repo.within.clone()
                }
            }
            _ => repo.slug(),
        }
    }

    /// What a lane is, in one line: who owns what is in it, and how much.
    ///
    /// The owners are the point rather than the count. `orgs/acme` holding
    /// `acme-co` repos is the disagreement between path and remote made
    /// visible, and it is the thing you would otherwise have to open a repo to
    /// discover.
    fn lane_detail(&self, l: usize) -> String {
        let ids = &self.lanes[l].1;
        let owners = self.lane_owners(l);
        let owners: Vec<&str> = owners.iter().map(String::as_str).collect();
        let n = ids.len();
        let count = if n == 1 {
            "1 repo".to_string()
        } else {
            format!("{n} repos")
        };
        match owners.len() {
            0 => count,
            1 => format!("{} · {count}", owners[0]),
            // Named rather than counted up to three: "roest1 +2 others" hides
            // exactly the fact this line exists to show.
            2..=3 => format!("{} · {count}", owners.join(", ")),
            k => format!("{}, +{} more · {count}", owners[..2].join(", "), k - 2),
        }
    }

    /// Open the repo's own screens.
    ///
    /// A `Host` now that there are two of them, which is what earns the tab
    /// strip -- a one-tab strip is a title that cost a row. Branches first
    /// because it is the one that answers "what is going on here" without a
    /// network round trip; Actions second because it is where you go when
    /// something is wrong.
    ///
    /// Refused rather than attempted for a clone with no GitHub remote: the
    /// API has nothing to say about a local-only repo, and an empty screen with
    /// an auth error in it is a worse answer than a sentence saying why there
    /// is nothing to show.
    /// Build the repo-level tabbed host for `repo`, or `None` if it has no
    /// GitHub remote. Used both when pressing Enter on a row and when `github`
    /// is launched inside a repo to land directly on its About tab.
    pub fn open_for(&self, repo: &Repo) -> Option<Box<dyn Screen>> {
        open_repo_screen(repo, &self.me)
    }

    fn open_repo(&mut self, i: usize) -> Flow {
        match self.open_for(&self.repos[i]) {
            Some(screen) => Flow::Push(screen),
            None => {
                self.status = match &self.repos[i].remote {
                    Remote::Elsewhere(host) => {
                        format!("origin is on {host} — GitHub Actions does not apply")
                    }
                    _ => "no github remote — nothing to ask about".into(),
                };
                Flow::Dirty
            }
        }
    }

    fn open_in_browser(&mut self, i: usize) -> Flow {
        let Remote::GitHub { owner, name } = &self.repos[i].remote else {
            self.status = "no github remote — nothing to open".into();
            return Flow::Dirty;
        };
        let url = format!("https://github.com/{owner}/{name}");
        self.status = crate::browse(&url);
        Flow::Dirty
    }
}

/// Build the repo-level tabbed host for any local clone of a GitHub repo.
pub(crate) fn open_repo_screen(repo: &Repo, me: &str) -> Option<Box<dyn Screen>> {
    let actions = crate::Actions::open(repo)?;
    let slug = repo.slug();
    let jump = PrJump::default();
    let about_entered = Arc::new(AtomicBool::new(false));
    let branches = crate::branches::Branches::open(&slug, &repo.path, actions.fetcher())
        .with_pr_jump(jump.clone());
    let prs =
        crate::prs::Prs::open(&slug, me, &repo.path, actions.fetcher()).with_pr_jump(jump.clone());
    let about = crate::about::About::open(&slug, &repo.path, actions.fetcher())
        .with_tab_enter(Arc::clone(&about_entered));
    let settings = crate::settings::RepoSettings::open(&slug, actions.fetcher());
    let host = tui_core::Host::new(
        Some(slug),
        vec![
            ("\u{1f4d3} About".into(), Box::new(about) as Box<dyn Screen>),
            ("\u{f418} Branches".into(), Box::new(branches)),
            ("\u{f407} Pull Requests".into(), Box::new(prs)),
            ("\u{f500} Actions".into(), Box::new(actions)),
            (crate::settings::TAB.into(), Box::new(settings)),
        ],
    )
    .opening_on(TAB_ABOUT)
    // Somebody opens a repository for any of its tabs. From a row of About, each
    // of the others was a `k` away first.
    .opening_on_strip()
    .pin_last();
    Some(Box::new(crate::lost::Told::new(RepoHost {
        host,
        jump,
        about_entered,
    })))
}

impl Screen for Root {
    fn title(&self) -> String {
        "github".into()
    }

    fn focus(&mut self, sel: usize) {
        self.focus_sel = sel;
    }

    fn initial_sel(&self) -> usize {
        self.start_sel
    }

    fn folds(&mut self) -> Vec<&mut bool> {
        self.open.iter_mut().collect()
    }

    fn rows(&mut self) -> Vec<Row> {
        if self.lanes.is_empty() {
            return vec![Row::leaf("no clones found")
                .detail(crate::index::shown(&self.root.display().to_string()))];
        }
        let mut rows = Vec::new();
        for (l, (name, ids)) in self.lanes.iter().enumerate() {
            if l > 0 {
                rows.push(Row::spacer());
            }
            let mut r = Row::leaf(name);
            r.group = true;
            r.expanded = self.open[l];
            rows.push(r.detail(self.lane_detail(l)));
            if self.open[l] {
                for &i in ids {
                    let repo = &self.repos[i];
                    let mut r = Row::leaf(&repo.dir);
                    r.depth = 1;
                    let mut r = r.detail(self.repo_detail(l, i));
                    // Badge only what is unusual. A branch badge on every row
                    // would put `main` down the whole column to say nothing;
                    // being on something else is the thing worth seeing from
                    // the list.
                    if let Remote::GitHub { owner, .. } = &repo.remote {
                        r = r.field("owner", owner);
                    }
                    if let Some(b) = &repo.branch {
                        r = r.field("branch", b);
                    }
                    match repo.branch.as_deref() {
                        Some("main") | Some("master") | None => {}
                        Some(b) => r = r.badged(b, 179),
                    }
                    rows.push(r);
                }
            }
        }
        rows
    }

    fn pane(&mut self, sel: usize, _cols: u16, _rows: u16) -> Pane {
        let mut lines: Vec<String> = Vec::new();
        match self.at(sel) {
            At::Lane(l) => {
                let (name, ids) = &self.lanes[l];
                lines.push(name.clone());
                lines.push(String::new());
                lines.push(format!(
                    "{}/{}",
                    crate::index::shown(&self.root.display().to_string()),
                    name
                ));
                lines.push(String::new());
                lines.push(self.lane_detail(l));
                lines.push(String::new());
                lines.push("Lanes come from where you filed a repo, not from".into());
                lines.push("its remote — a clone of someone else's project".into());
                lines.push("stays where you put it and still shows whose it".into());
                lines.push("is.".into());
                let strays = ids.iter().filter(|&&i| !self.repos[i].is_github()).count();
                if strays > 0 {
                    lines.push(String::new());
                    lines.push(match strays {
                        1 => "One here has no github remote.".to_string(),
                        n => format!("{n} here have no github remote."),
                    });
                }
            }
            At::Repo(i) => {
                let repo = &self.repos[i];
                lines.push(repo.slug());
                lines.push(String::new());
                lines.push(crate::index::shown(&repo.path.display().to_string()));
                lines.push(String::new());
                if !repo.within.is_empty() {
                    lines.push(format!("filed under  {}/{}", repo.lane, repo.within));
                } else {
                    lines.push(format!("filed under  {}", repo.lane));
                }
                match repo.branch.as_deref() {
                    Some(b) => lines.push(format!("on           {b}")),
                    None => lines.push("on           no commits yet".into()),
                }
                match &repo.remote {
                    Remote::GitHub { .. } => {}
                    Remote::Elsewhere(host) => {
                        lines.push(String::new());
                        lines.push(format!("origin points at {host}, so the GitHub"));
                        lines.push("screens do not apply to it.".into());
                    }
                    Remote::None => {
                        lines.push(String::new());
                        lines.push("No origin. It is on this disk and nowhere".into());
                        lines.push("else — listed because that is worth knowing,".into());
                        lines.push("not because there is anything to open.".into());
                    }
                }
            }
            At::Nothing => {}
        }
        if !self.status.is_empty() {
            lines.push(String::new());
            lines.push(self.status.clone());
        }
        Pane { image: None, lines }
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        match (action, self.at(sel)) {
            (Action::Activate, At::Lane(l)) => {
                self.open[l] = !self.open[l];
                Flow::Dirty
            }
            // `l` opens a closed lane and otherwise moves on into the pane.
            // As a toggle it closed an open lane, which is `h`'s job, and the
            // pane beside a lane heading could not be reached at all.
            (Action::Open, At::Lane(l)) if !self.open[l] => {
                self.open[l] = true;
                Flow::Dirty
            }
            (Action::Close, At::Lane(l)) => {
                self.open[l] = false;
                Flow::Dirty
            }
            // The repo's screens, as tabs -- see `open_repo`.
            // `Activate` only. `l` on a repo falls through to the pane, which
            // is what makes hjkl work as directions rather than as a second
            // enter -- see `Action::Open`.
            (Action::Activate, At::Repo(i)) => self.open_repo(i),
            // `o` keeps opening the browser, the way ctrl-o does in every fzf
            // screen -- the key that leaves the terminal is the same key
            // everywhere.
            (Action::Key('o'), At::Repo(i)) => self.open_in_browser(i),
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        Some(match self.at(self.focus_sel) {
            At::Lane(_) => vec![key("enter", "open/close")],
            At::Repo(i) if self.repos[i].is_github() => {
                vec![key("enter", "open"), key("o", "browser")]
            }
            At::Repo(_) => vec![key("o", "browser"), note("nothing on github to ask about")],
            At::Nothing => vec![key("j/k", "move"), key("h/l", "close/open")],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree(name: &str, repos: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("github-root-{name}"));
        let _ = fs::remove_dir_all(&root);
        for (rel, origin) in repos {
            let git = root.join(rel).join(".git");
            fs::create_dir_all(&git).expect("mkdir");
            fs::write(git.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
            fs::write(
                git.join("config"),
                format!("[remote \"origin\"]\n\turl = {origin}\n"),
            )
            .expect("config");
        }
        root
    }

    fn sample(name: &str) -> Root {
        Root::rooted(tree(
            name,
            &[
                ("public/mdgest", "git@github.com:roest1/mdgest.git"),
                ("public/site", "git@github.com:roest1/site.git"),
                ("orgs/acme/platform", "git@github.com:acme-co/platform.git"),
            ],
        ))
    }

    /// Same invariant as `dots`: every selectable index must resolve to the row
    /// actually drawn at it. Lanes collapse, so the mapping moves.
    fn walk_agrees(r: &mut Root) {
        let rows = r.rows();
        for (i, row) in rows.iter().enumerate() {
            if !row.selectable {
                assert!(matches!(r.at(i), At::Nothing), "spacer {i} resolves");
                continue;
            }
            match r.at(i) {
                At::Lane(l) => assert_eq!(row.label, r.lanes[l].0),
                At::Repo(x) => assert_eq!(row.label, r.repos[x].dir),
                At::Nothing => panic!("selectable row {i} ({}) resolves to nothing", row.label),
            }
        }
    }

    #[test]
    fn the_walk_matches_the_rows_open_and_closed() {
        let mut r = sample("walk");
        walk_agrees(&mut r);
        r.open[0] = true;
        walk_agrees(&mut r);
        for o in r.open.iter_mut() {
            *o = false;
        }
        walk_agrees(&mut r);
    }

    /// Orgs live on the Orgs tab, not on Repos; personal lanes still name the
    /// owners inside them and keep org clones in `repo_map` for Orgs to open.
    #[test]
    fn a_lane_names_the_owners_inside_it() {
        let r = sample("detail");
        assert!(
            !r.lanes.iter().any(|(n, _)| n.starts_with("orgs/")),
            "orgs lanes should stay on the Orgs tab: {:?}",
            r.lanes
        );
        assert!(r.repo_map().contains_key("acme-co/platform"));
        let public = r.lanes.iter().position(|(n, _)| n == "public").unwrap();
        assert_eq!(r.lane_detail(public), "roest1 · 2 repos");
    }

    /// Lanes start collapsed so `private` and `public` stay compact until opened.
    #[test]
    fn every_lane_starts_collapsed() {
        let mut r = sample("collapsed");
        let labels: Vec<String> = r.rows().iter().map(|x| x.label.clone()).collect();
        assert!(labels.contains(&"public".to_string()));
        assert!(!labels.contains(&"mdgest".to_string()));
    }

    /// `github` inside a repo lands on that repo's row, opening its lane.
    #[test]
    fn it_can_start_focused_on_the_repo_you_are_standing_in() {
        let r = sample("focused");
        let root = r.root.clone();
        let here = index::current(&root.join("public/site"), &root).expect("a repo");
        let mut r = r.focused_on(&here);
        let sel = r.initial_sel();
        let rows = r.rows();
        assert_eq!(rows[sel].label, "site");
    }

    /// A repo cloned outside the index has no row to land on. Falling back to
    /// the top is right; panicking or selecting the wrong row is not.
    #[test]
    fn starting_focused_on_an_unindexed_repo_falls_back_to_the_top() {
        let r = sample("stray");
        let other = tree("stray-src", &[("x", "git@github.com:someone/x.git")]);
        let here = index::current(&other.join("x"), &other).expect("a repo");
        assert_eq!(r.focused_on(&here).initial_sel(), 0);
    }

    /// A clone with no remote is not "the same repo" as another clone with no
    /// remote, and neither are two unrelated clones on one foreign host. From
    /// a stray one of either, the list opens at the top -- not on whichever
    /// indexed clone happens to describe itself in the same words.
    #[test]
    fn a_stray_repo_with_no_github_remote_matches_nothing_in_the_index() {
        let indexed = || {
            Root::rooted(tree(
                "no-identity",
                &[
                    ("public/mdgest", "git@github.com:roest1/mdgest.git"),
                    ("public/notes", ""),
                    ("public/work", "git@gitlab.example.com:team/work.git"),
                ],
            ))
        };
        let other = tree(
            "no-identity-src",
            &[
                ("scratch", ""),
                ("theirs", "git@gitlab.example.com:other/theirs.git"),
            ],
        );
        for dir in ["scratch", "theirs"] {
            let here = index::current(&other.join(dir), &other).expect("a repo");
            assert!(!here.is_github());
            // The premise: the old comparison would have found a match.
            let r = indexed();
            assert!(r.repos.iter().any(|x| x.slug() == here.slug()), "{dir}");
            assert_eq!(r.focused_on(&here).initial_sel(), 0, "{dir}");
        }
    }

    /// The fallback that IS right: a second clone of the same GitHub repo,
    /// outside the index, lands on the indexed one -- however its remote
    /// happens to be capitalised.
    #[test]
    fn a_stray_clone_of_an_indexed_github_repo_lands_on_it() {
        let r = sample("second-clone");
        let other = tree(
            "second-clone-src",
            &[("elsewhere", "https://github.com/Roest1/Site.git")],
        );
        let here = index::current(&other.join("elsewhere"), &other).expect("a repo");
        let mut r = r.focused_on(&here);
        let sel = r.initial_sel();
        assert_eq!(r.rows()[sel].label, "site");
    }

    /// `l` is a direction: it opens a closed lane, and on an open one it does
    /// nothing so the cursor can move on into the pane. `enter` toggles.
    #[test]
    fn l_opens_a_closed_lane_and_never_closes_one() {
        let mut r = sample("l-opens");
        assert!(!r.open[0], "lanes start collapsed");
        assert!(matches!(r.on_action(Action::Open, 0), Flow::Dirty));
        assert!(r.open[0], "l did not open a closed lane");
        assert!(matches!(r.on_action(Action::Open, 0), Flow::Continue));
        assert!(r.open[0], "l closed an open lane");
        assert!(matches!(r.on_action(Action::Activate, 0), Flow::Dirty));
        assert!(!r.open[0], "enter did not close it");
    }

    /// A blank row after the last group is a line of the window with no repo
    /// on it, once the list is scrolled to its end.
    #[test]
    fn the_list_ends_on_a_row_that_can_be_picked() {
        let mut r = sample("ends");
        for open in [false, true] {
            r.open.fill(open);
            let rows = r.rows();
            assert!(rows.last().unwrap().selectable, "open: {open}");
            let gaps = rows.iter().filter(|row| !row.selectable).count();
            assert_eq!(gaps, r.lanes.len() - 1, "open: {open}");
            walk_agrees(&mut r);
        }
    }

    #[test]
    fn an_empty_index_says_so_instead_of_drawing_nothing() {
        let empty = std::env::temp_dir().join("github-root-empty");
        let _ = fs::remove_dir_all(&empty);
        fs::create_dir_all(&empty).expect("mkdir");
        let mut r = Root::rooted(empty);
        let rows = r.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "no clones found");
        // That row is a placeholder, and no key may read it as a lane.
        assert!(matches!(r.at(0), At::Nothing));
    }

    /// The column earns its place by being quiet. Thirteen rows of
    /// `roest1/<same-name>` under a heading that already says `roest1` is a
    /// column that says nothing while truncating the rows that would have.
    #[test]
    fn a_row_only_names_its_owner_when_that_is_the_surprising_part() {
        let r = Root::rooted(tree(
            "row-detail",
            &[
                ("public/mdgest", "git@github.com:roest1/mdgest.git"),
                ("public/site", "git@github.com:roest1/site.git"),
                // Someone else's, filed in your lane.
                (
                    "public/gods-eye-view",
                    "https://github.com/bilawalsidhu/gods-eye-view.git",
                ),
                // Directory renamed away from the repo name.
                ("public/immich", "git@github.com:roest1/roest-immich.git"),
            ],
        ));
        let l = r.lanes.iter().position(|(n, _)| n == "public").unwrap();
        let detail = |dir: &str| {
            let i = r.repos.iter().position(|x| x.dir == dir).expect(dir);
            r.repo_detail(l, i)
        };
        assert_eq!(detail("mdgest"), "", "the unremarkable case says nothing");
        assert_eq!(detail("site"), "");
        assert_eq!(detail("gods-eye-view"), "bilawalsidhu/gods-eye-view");
        assert_eq!(detail("immich"), "roest1/roest-immich");
    }

    /// A repo filed in a subfolder says where, since the row is only its
    /// basename and two clones can share one.
    #[test]
    fn a_subfoldered_repo_shows_where_it_is_filed() {
        let r = Root::rooted(tree(
            "within",
            &[("private/repos/quant", "git@github.com:roest1/quant.git")],
        ));
        let l = 0;
        let i = r.repos.iter().position(|x| x.dir == "quant").unwrap();
        assert_eq!(r.repo_detail(l, i), "repos");
    }

    /// A menu's "Go to PR" closes the menu before anything here is told, so the
    /// tab is switched from `tick`. The cursor stayed at the branch's position:
    /// asked for #208, it was on #214, and `enter` opened that one's menu. The
    /// list may not be in yet, and then it is the list arriving that moves it.
    #[test]
    fn a_jump_from_a_menu_moves_the_cursor_and_not_only_the_tab() {
        for listed_first in [true, false] {
            let jump = PrJump::default();
            let fetch = Arc::new(crate::gh::Fetcher::new("a/b"));
            let mut prs =
                crate::prs::Prs::open("a/b", "me", std::path::Path::new("/nowhere"), fetch)
                    .with_pr_jump(jump.clone());
            let list = serde_json::json!([214, 213, 208].map(|n| serde_json::json!({
                "number": n, "title": "t", "author": {"login": "me"}, "state": "OPEN",
                "createdAt": format!("2026-12-03T10:{:02}:00Z", n - 200),
            })));
            let land = || {
                crate::gh::probe::land(|_, _, _| crate::gh::Got::Json(Arc::new(list.clone())));
            };
            if listed_first {
                land();
                prs.tick();
            }
            let tab = |s: Box<dyn Screen>| ("T".to_string(), s);
            let empty = || Box::new(crate::menu::Menu::new("k", "s", Vec::new()));
            let mut repo = RepoHost {
                host: tui_core::Host::new(
                    None,
                    vec![tab(empty()), tab(empty()), tab(Box::new(prs))],
                ),
                jump: jump.clone(),
                about_entered: Arc::default(),
            };
            repo.on_action(Action::NextTab, 0);
            repo.focus(1);
            jump.to(208);
            assert!(matches!(repo.tick(), Tick::Retarget));
            assert_eq!(repo.tabs().map(|t| t.active), Some(TAB_PRS));
            if !listed_first {
                land();
                assert!(matches!(repo.tick(), Tick::Retarget));
            }
            let at = repo.initial_sel();
            let row = repo.rows().swap_remove(at);
            assert!(row.label.contains("#208"), "{listed_first}: {}", row.label);
        }
    }

    /// The tab a jump leaves was told it had been left on row 0, so Branches
    /// came back on its first row and not on the branch jumped from.
    #[test]
    fn a_jump_to_a_pull_request_keeps_the_place_it_left() {
        for from_a_menu in [true, false] {
            let jump = PrJump::default();
            let fetch = Arc::new(crate::gh::Fetcher::new("a/b"));
            let prs = crate::prs::Prs::open("a/b", "me", std::path::Path::new("/nowhere"), fetch)
                .with_pr_jump(jump.clone());
            let tab = |s: Box<dyn Screen>| ("T".to_string(), s);
            let lines = |n: usize| {
                let lines = (0..n).map(|i| i.to_string()).collect();
                Box::new(crate::viewer::Viewer::from_lines("t", lines, None))
            };
            let mut repo = RepoHost {
                host: tui_core::Host::new(
                    None,
                    vec![tab(lines(9)), tab(lines(9)), tab(Box::new(prs))],
                ),
                jump: jump.clone(),
                about_entered: Arc::default(),
            };
            repo.focus(3);
            repo.on_action(Action::NextTab, 3);
            repo.focus(5);
            jump.to(208);
            if from_a_menu {
                repo.tick();
            } else {
                repo.on_action(Action::Key('p'), 5);
            }
            assert_eq!(repo.tabs().map(|t| t.active), Some(TAB_PRS));
            repo.on_action(Action::PrevTab, 1);
            assert_eq!(repo.initial_sel(), 5);
            repo.on_action(Action::PrevTab, 5);
            assert_eq!(repo.initial_sel(), 3);
        }
    }
}
