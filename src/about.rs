//! About: what a repository says about itself, beside its README.
//!
//! github.com's front page of a repository, turned around: the right-hand
//! column (description, license, the counts, topics, languages, contributors)
//! is the list, and the README is the pane. Riley picked this over the
//! list-and-details screen before it on 2026-12-11, because the pane repeated
//! the row and was otherwise empty. Everything is in view without moving: the
//! whole description, every topic on a line or two, the language bar.
//!
//! The pane shows the README on every row but two kinds: the languages show
//! their sizes, and a contributor shows who they are.
//!
//! ## One GraphQL call, plus two REST ones
//!
//! Everything but the contributors and the README comes from a single `gh api graphql`, and
//! that is not only fewer round trips: REST's `/languages` hands back bytes per
//! language with no colours, and the colours ARE the bar. GraphQL carries
//! linguist's colour on each language node, so the bar here is painted with
//! what github.com paints it with, lightened where that would vanish on a dark
//! terminal (`on_dark`: Lua is navy). GraphQL has no contributors field,
//! so those are `/contributors` — and that list counts commit authors GitHub
//! can match to an account, so github.com's sidebar can name more than it
//! does (it showed `claude` on dotfiles where the API lists two).
//!
//! The README is `readme::ReadmePane`, shared with the Account tab, and `v`
//! opens it beside its headings (`doc`).
//!
//! ## Avatars: round, on the rows and in the pane
//!
//! Cut to a circle here, as github.com crops them with CSS: decoded, masked
//! with an anti-aliased edge and encoded again as PNG, once per avatar when it
//! lands. Both are kitty placements, which keep the transparent corners, and
//! only where the terminal answered kitty's support query; elsewhere the rows
//! and the pane are text. The row's (`Row::pictured`) is drawn in the shape of
//! the two cells it is stretched over. The pane's is square, and tui-core
//! works its box out from that. The first `EAGER_FACES` are asked for when the
//! list lands, and the rest as the cursor nears them. Until then a row wears
//! a grey disc, so the names do not shift as faces arrive.
//!
//! ## The languages bar lights up
//!
//! The ideas site's bar, in cells: block by block, with a beat before each
//! language, when the cursor arrives at the languages. Unlit blocks are drawn
//! dim, so the bar never changes length. That is the pane's bar; the one in
//! the list is always whole. `tick` asks for a redraw only when
//! another block is due, and nothing once the bar is whole.
//!
//! The avatar is fetched through `gh api`, which sends the token to GitHub's
//! API host only — never to `avatars.githubusercontent.com` (checked with
//! `--verbose`). Only that host is ever asked: the URL comes from an API
//! response, and an answer is not something to point the token at.
//!
//! ## Edits go through `gh repo edit`, and ask
//!
//! Description and topics are the two things this screen changes, both with
//! `gh repo edit`, which neither prompts nor confirms — so every item asks
//! (`Item::confirm`) and the confirm shows the filled command. A description
//! is edited from what it says now, not retyped from nothing. `enter` on the
//! topics opens one menu, to add some or remove any.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use image::{imageops::FilterType, ImageEncoder, RgbaImage};
use serde::Deserialize;
use tui_core::{
    nav::Action, width::width, Canvas, Flow, FooterItem, Image, Pane, Row, Screen, Tick,
};

use crate::charts;
use crate::gh::{Fetcher, Got, Maybe, Req, PAGE};
use crate::keys::{key, note, said};
use crate::menu::{Act, Item, Menu, Writes};
use crate::model::{Job, Run, Verdict};
use crate::paint::{idx, BLU, BOLD, DIM, GRN, GRY, OFF, RED, YEL};
use crate::readme::ReadmePane;
use crate::sync;
use crate::time;

/// The one host an avatar is fetched from. See the module header.
const AVATARS: &str = "https://avatars.githubusercontent.com/";

/// How tall the avatar is drawn, in rows.
pub(crate) const FACE_ROWS: u16 = 6;

/// The avatar is asked for at this size, and drawn in the pane at it.
pub(crate) const FACE_PX: u32 = 96;

/// How many contributors' avatars are asked for as soon as the list lands,
/// for their rows. The rest are asked for when the cursor reaches them: a
/// hundred `gh api` calls would hold up the four workers every other tab in
/// the repo shares.
const EAGER_FACES: usize = 24;

/// And this many either side of the cursor, as it moves.
const NEAR_FACES: usize = 20;

/// The bar's timing, from the ideas site's `TICK` and `BEAT`: each block
/// lights this long after the one before, and each language waits a beat
/// before its first. A frame is 16ms, so two or three blocks light per frame.
const BLOCK_MS: u128 = 8;
const BEAT_MS: u128 = 80;

/// Actions donut animation timing: sweeps counter-clockwise from 12 o'clock
/// back to 12 o'clock over ~640ms.
const PIE_MS: u128 = 640;
const PIE_STEP_MS: u128 = 32;
const PIE_ROWS: u16 = 8;
const PIE_PX: u32 = 200;

/// Contributor insights stacked spline chart size.
const CHART_ROWS: u16 = 12;
const CHART_W: u32 = 640;
const CHART_H: u32 = 280;

/// How many recent workflow runs to inspect for Actions analytics.
const MAX_ANALYTICS_RUNS: usize = 10;

/// The most cells a row's text is laid out to, and what it has in the list
/// column at 115 columns and more. `list_cells` is what there is now.
pub(crate) const LIST: usize = 41;

/// The cells a row's text has in the list column, which is narrower in a split
/// terminal. Asked of the terminal, because a list is never told.
///
/// Kept by a screen rather than asked for by each thing it lays out: `rows` and
/// `at` have to wrap to the same width, and the window can change in between.
pub(crate) fn list_cells() -> usize {
    #[cfg(test)]
    let cells = tests::ROOM.get();
    #[cfg(not(test))]
    let cells = match tui_core::term::Terminal::size() {
        Ok((cols, _)) if cols > 0 => tui_core::app::list_label_cells(cols) as usize,
        _ => LIST,
    };
    cells.min(LIST)
}

/// An icon and the space after it.
const ICON: usize = 3;

/// GitHub's grey, for a language linguist gives no colour.
const NO_COLOUR: [u8; 3] = [0x8b, 0x94, 0x9e];

/// Everything github.com's About column shows, bar the contributors. Topics
/// cap at twenty per repository, so `first: 20` is all of them.
const QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){\
description isFork isArchived visibility viewerPermission \
stargazerCount forkCount watchers{totalCount} licenseInfo{spdxId} \
pushedAt defaultBranchRef{name} latestRelease{tagName} \
repositoryTopics(first:20){nodes{topic{name}}} \
languages(first:20,orderBy:{field:SIZE,direction:DESC}){totalSize edges{size node{name color}}}}}";

/// The About call. `-f`, never `-F`, for owner and name: `-F` converts, so a
/// repository called `123` or `true` would be sent as a number or a boolean.
pub fn about_req(repo: &str) -> Req {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    Req::Cmd {
        args: vec![
            "api".into(),
            "graphql".into(),
            "-f".into(),
            format!("owner={owner}"),
            "-f".into(),
            format!("name={name}"),
            "-f".into(),
            format!("query={QUERY}"),
        ],
    }
}

pub fn contributors_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/contributors?per_page={PAGE}"),
    }
}

pub fn community_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/community/profile"),
    }
}

pub fn stats_req(repo: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/stats/contributors"),
    }
}

fn jobs_req(run: &Run) -> Req {
    Req::Jobs {
        run: run.id,
        attempt: run.run_attempt,
        persist: run.verdict().done(),
    }
}

fn actions_runs_req() -> Req {
    Req::Runs {
        query: "per_page=40".into(),
    }
}

fn profile_req(login: &str) -> Req {
    Req::Json {
        path: format!("users/{login}"),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Count {
    total_count: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct License {
    #[serde(default)]
    spdx_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    tag_name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Named {
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TopicNode {
    topic: Named,
}

#[derive(Debug, Clone, Deserialize)]
struct Topics {
    nodes: Vec<TopicNode>,
}

#[derive(Debug, Clone, Deserialize)]
struct LangNode {
    name: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct LangEdge {
    size: u64,
    node: LangNode,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Langs {
    total_size: u64,
    edges: Vec<LangEdge>,
}

/// The About answer. The counts and lists are REQUIRED, so an answer of some
/// other shape is an error to show rather than a repository of zeroes.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    #[serde(default)]
    description: Option<String>,
    is_fork: bool,
    is_archived: bool,
    visibility: String,
    #[serde(default)]
    viewer_permission: Option<String>,
    stargazer_count: u64,
    fork_count: u64,
    watchers: Count,
    #[serde(default)]
    license_info: Option<License>,
    /// Absent on a repository nothing was ever pushed to, as is the branch.
    #[serde(default)]
    pushed_at: Option<String>,
    #[serde(default)]
    default_branch_ref: Option<Named>,
    #[serde(default)]
    latest_release: Option<Release>,
    repository_topics: Topics,
    #[serde(default)]
    languages: Option<Langs>,
}

impl Info {
    fn description(&self) -> Option<&str> {
        self.description.as_deref().filter(|d| !d.trim().is_empty())
    }

    fn topics(&self) -> Vec<&str> {
        self.repository_topics
            .nodes
            .iter()
            .map(|n| n.topic.name.as_str())
            .collect()
    }

    fn langs(&self) -> &[LangEdge] {
        self.languages.as_ref().map_or(&[], |l| &l.edges)
    }

    fn lang_total(&self) -> u64 {
        self.languages.as_ref().map_or(0, |l| l.total_size)
    }

    /// Visibility, license, and the default branch with when it was last
    /// pushed to. GitHub does not say which license it is for one it cannot
    /// match, only that there is a file.
    fn facts(&self, cells: usize) -> String {
        let seen = self.visibility.to_lowercase();
        let mut parts = vec![format!(
            "{}{seen}{}",
            if seen == "public" { "\u{1f30e} " } else { "" },
            if self.is_fork { " fork" } else { "" },
        )];
        let license = match &self.license_info {
            Some(l) => match l.spdx_id.as_deref() {
                Some(id) if id != "NOASSERTION" => id,
                _ => "other license",
            },
            None => "no license",
        };
        parts.push(format!("\u{1f4dc} {license}"));
        if let Some(b) = &self.default_branch_ref {
            let age = self
                .pushed_at
                .as_deref()
                .and_then(crate::time::epoch)
                .map(
                    |at| match crate::time::age(crate::time::now() - at).as_str() {
                        "now" => " \u{b7} now".to_string(),
                        age => format!(" \u{b7} {age} ago"),
                    },
                );
            parts.push(format!("\u{1f33f} {}", b.name));
            let dated = format!("{}{}", parts[2], age.unwrap_or_default());
            // Whole or not at all: "2h" and half an "ago" is worse than neither.
            let whole = [&parts[..2], std::slice::from_ref(&dated)].concat();
            if width(&spaced(&whole, cells)) <= cells {
                parts[2] = dated;
            }
        }
        spaced(&parts, cells)
    }

    fn counts(&self, cells: usize) -> String {
        let mut parts = vec![
            format!("\u{2b50} {}", compact(self.stargazer_count)),
            format!("\u{1f440} {}", compact(self.watchers.total_count)),
            format!("\u{1f374} {}", compact(self.fork_count)),
        ];
        if let Some(r) = &self.latest_release {
            parts.push(r.tag_name.clone());
        }
        spaced(&parts, cells)
    }

    /// The description, broken to the list's width, or that there is none.
    fn description_lines(&self, cells: usize) -> Vec<String> {
        match self.description() {
            Some(d) => wrap(d, cells),
            None => vec!["no description".into()],
        }
    }

    fn topic_lines(&self, cells: usize) -> Vec<String> {
        match self.topics() {
            t if t.is_empty() => vec!["no topics".into()],
            t => flow(&t, "  ", cells - ICON),
        }
    }

    /// The biggest languages with their shares. The pane has all of them.
    fn legend(&self, cells: usize) -> Vec<String> {
        let named: Vec<String> = self
            .langs()
            .iter()
            .map(|l| {
                let [r, g, b] = colour(l);
                format!(
                    "\x1b[38;2;{r};{g};{b}m\u{25cf}{OFF} {} {GRY}{}{OFF}",
                    l.node.name,
                    share(l.size, self.lang_total())
                )
            })
            .collect();
        let named: Vec<&str> = named.iter().map(String::as_str).collect();
        let mut lines = flow(&named, "   ", cells - ICON);
        // Four of them, which is two lines at the full width and one each in a
        // column with no room for two abreast.
        lines.truncate(if cells < LIST { 4 } else { 2 });
        lines
    }

    /// Whether `gh repo edit` will be allowed. Admin and maintain may change
    /// the description and topics; write and below may not.
    fn can_edit(&self) -> bool {
        matches!(
            self.viewer_permission.as_deref(),
            Some("ADMIN" | "MAINTAIN")
        )
    }
}

fn parse_info(v: &serde_json::Value) -> Result<Info, serde_json::Error> {
    #[derive(Deserialize)]
    struct Data {
        repository: Option<Info>,
    }
    #[derive(Deserialize)]
    struct Answer {
        data: Data,
    }
    Answer::deserialize(v)?.data.repository.ok_or_else(|| {
        serde::de::Error::custom("GitHub has no such repository, or this token cannot see it")
    })
}

#[derive(Debug, Clone, Deserialize)]
struct Person {
    login: String,
    #[serde(default)]
    avatar_url: String,
    contributions: u64,
    #[serde(rename = "type", default)]
    kind: String,
}

impl Person {
    fn is_bot(&self) -> bool {
        self.kind == "Bot"
    }

    fn face(&self) -> Option<Req> {
        avatar_req(&self.avatar_url)
    }
}

/// An avatar at the size it is drawn, or nothing for a URL on any other host.
pub(crate) fn avatar_req(url: &str) -> Option<Req> {
    if !url.starts_with(AVATARS) {
        return None;
    }
    let join = if url.contains('?') { '&' } else { '?' };
    Some(Req::Image {
        url: format!("{url}{join}s={FACE_PX}"),
    })
}

#[derive(Debug, Clone, Deserialize)]
struct CommunityFiles {
    #[serde(default)]
    code_of_conduct: Option<serde_json::Value>,
    #[serde(default)]
    contributing: Option<serde_json::Value>,
    #[serde(default)]
    issue_template: Option<serde_json::Value>,
    #[serde(default)]
    pull_request_template: Option<serde_json::Value>,
    #[serde(default)]
    license: Option<serde_json::Value>,
    #[serde(default)]
    readme: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct CommunityProfile {
    #[serde(default)]
    health_percentage: u64,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    files: Option<CommunityFiles>,
}

#[derive(Debug, Clone, Deserialize)]
struct StatAuthor {
    login: String,
}

#[derive(Debug, Clone, Deserialize)]
struct StatWeek {
    #[allow(dead_code)]
    w: i64,
    #[serde(default)]
    a: u64,
    #[serde(default)]
    d: u64,
    #[serde(default)]
    c: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct ContributorStat {
    #[serde(default)]
    author: Option<StatAuthor>,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    weeks: Vec<StatWeek>,
}

#[derive(Debug, Clone)]
enum StatsState {
    /// GitHub returns HTTP 202 `{}` while computing contributor stats.
    Computing,
    Ready(Vec<ContributorStat>),
}

fn parse_stats(v: &serde_json::Value) -> Result<StatsState, serde_json::Error> {
    if v.as_object().is_some_and(|o| o.is_empty()) {
        return Ok(StatsState::Computing);
    }
    Vec::<ContributorStat>::deserialize(v).map(StatsState::Ready)
}

#[derive(Debug, Clone, Default)]
struct WorkflowSummary {
    name: String,
    passed: u64,
    failed: u64,
    other: u64,
    secs: i64,
}

#[derive(Debug, Clone, Default)]
struct ActionsMetrics {
    runs_seen: usize,
    runs_with_jobs: usize,
    total_jobs: u64,
    completed_jobs: u64,
    passed: u64,
    failed: u64,
    cancelled: u64,
    in_flight: u64,
    other: u64,
    total_secs: i64,
    timed_jobs: u64,
    queue_secs: i64,
    queued_jobs: u64,
    failed_secs: i64,
    workflows: Vec<WorkflowSummary>,
}

impl ActionsMetrics {
    fn compute(runs: &[Run], run_jobs: &HashMap<u64, Arc<Vec<Job>>>) -> Self {
        let mut m = Self {
            runs_seen: runs.len().min(MAX_ANALYTICS_RUNS),
            ..Self::default()
        };
        let mut by_wf: HashMap<String, WorkflowSummary> = HashMap::new();
        for run in runs.iter().take(MAX_ANALYTICS_RUNS) {
            let Some(jobs) = run_jobs.get(&run.id) else {
                continue;
            };
            m.runs_with_jobs += 1;
            let wf_name = run
                .name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("workflow")
                .to_string();
            let wf = by_wf
                .entry(wf_name.clone())
                .or_insert_with(|| WorkflowSummary {
                    name: wf_name,
                    ..WorkflowSummary::default()
                });
            for job in jobs.iter() {
                m.total_jobs += 1;
                let verdict = job.verdict();
                match verdict {
                    Verdict::Passed => {
                        m.passed += 1;
                        m.completed_jobs += 1;
                        wf.passed += 1;
                    }
                    Verdict::Failed => {
                        m.failed += 1;
                        m.completed_jobs += 1;
                        wf.failed += 1;
                    }
                    Verdict::Cancelled => {
                        m.cancelled += 1;
                        m.completed_jobs += 1;
                        wf.other += 1;
                    }
                    Verdict::Running | Verdict::Queued => {
                        m.in_flight += 1;
                        wf.other += 1;
                    }
                    Verdict::Skipped | Verdict::Other => {
                        m.other += 1;
                        m.completed_jobs += 1;
                        wf.other += 1;
                    }
                }
                if let Some(secs) = job.elapsed() {
                    m.total_secs += secs;
                    m.timed_jobs += 1;
                    wf.secs += secs;
                    if verdict == Verdict::Failed {
                        m.failed_secs += secs;
                    }
                }
                // The job's own. Counted from the RUN's, a job waiting on the
                // ones it `needs` was queued for as long as they took, and a
                // rerun for as long as the first attempt is old.
                if let (Some(created), Some(started)) = (
                    job.created_at.as_deref().and_then(time::epoch),
                    job.started_at.as_deref().and_then(time::epoch),
                ) {
                    m.queue_secs += (started - created).max(0);
                    m.queued_jobs += 1;
                }
            }
        }
        let mut workflows: Vec<WorkflowSummary> = by_wf.into_values().collect();
        workflows.sort_by(|a, b| {
            let at = a.passed + a.failed + a.other;
            let bt = b.passed + b.failed + b.other;
            bt.cmp(&at).then_with(|| a.name.cmp(&b.name))
        });
        m.workflows = workflows;
        m
    }

    fn avg_job_secs(&self) -> Option<i64> {
        (self.timed_jobs > 0).then(|| self.total_secs / self.timed_jobs as i64)
    }

    fn avg_queue_secs(&self) -> Option<i64> {
        (self.queued_jobs > 0).then(|| self.queue_secs / self.queued_jobs as i64)
    }

    fn failure_rate(&self) -> f64 {
        if self.completed_jobs == 0 {
            0.0
        } else {
            self.failed as f64 * 100.0 / self.completed_jobs as f64
        }
    }

    fn pie_signature(&self) -> (u64, u64, u64) {
        (self.passed, self.failed, self.cancelled + self.other)
    }
}

/// Format seconds as minutes for Actions usage metrics.
fn fmt_minutes(secs: i64) -> String {
    let s = secs.max(0);
    if s == 0 {
        "0.0 min".into()
    } else if s >= 3600 {
        format!("{} ({:.1} min)", time::dur(s), s as f64 / 60.0)
    } else {
        format!("{:.1} min", s as f64 / 60.0)
    }
}

/// Trim leading all-zero weeks before a contributor's first activity while
/// keeping at least the most recent 12 weeks when available.
fn active_series(weeks: &[StatWeek]) -> Weeks {
    let Some(first) = weeks.iter().position(|w| w.c > 0 || w.a > 0 || w.d > 0) else {
        return Vec::new();
    };
    let start = first.min(weeks.len().saturating_sub(12));
    weeks[start..].iter().map(|w| (w.c, w.a, w.d)).collect()
}

/// Where the cursor is. `layout` lists one per row, so the rows and this walk
/// are the same list read twice and cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// A spacer.
    Nothing,
    /// The About call is out, or failed: one row says which.
    Waiting,
    Description,
    Facts,
    Counts,
    Topics,
    Langs,
    Actions,
    People,
    Person(usize),
    /// The contributors list is out, failed, or empty: one row says which.
    PeopleNote,
    /// The rest of what the row above says, from its second line. Drawn, and
    /// never landed on.
    More(More, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum More {
    Description,
    Topics,
    Legend,
}

/// Commits, additions and deletions, a week each.
type Weeks = Vec<(u64, u64, u64)>;

type PieCache = ((u64, u64, u64), Arc<Vec<u8>>);

pub struct About {
    repo: String,
    fetch: Arc<Fetcher>,
    info: Maybe<Info>,
    people: Maybe<Vec<Person>>,
    /// The README, asked for by the first pane that shows it.
    readme: ReadmePane,
    /// `list_cells` when the rows were last laid out.
    cells: usize,
    sel: usize,
    status: String,
    epoch_seen: u64,
    writes: Writes,
    wrote_seen: u64,
    /// Each contributor's avatar as drawn, by login: decoded once, when it
    /// lands, rather than on every frame.
    faces: HashMap<String, Face>,
    /// The grey disc a row wears until its avatar arrives, so the names do
    /// not shift sideways as faces land one by one.
    no_face: Option<Arc<Vec<u8>>>,
    /// When the right-pane bar started lighting, while it is.
    bar_from: Option<Instant>,
    /// Its width the last time it was drawn, and how many blocks were lit.
    bar_cells: Cell<usize>,
    bar_lit: Cell<usize>,
    /// When the left-pane language bar started lighting (on opening/switching
    /// to About), and how many blocks were lit on its last draw.
    list_bar_from: Option<Instant>,
    list_bar_lit: Cell<usize>,
    /// Flag set by `RepoHost` when switching back to the About tab.
    tab_enter: Arc<AtomicBool>,
    /// Community health profile, fetched lazily when hovering repo metadata.
    community: Maybe<CommunityProfile>,
    community_asked: bool,
    /// Recent workflow runs & jobs for Actions analytics, fetched lazily.
    runs: Maybe<Arc<Vec<Run>>>,
    run_jobs: HashMap<u64, Arc<Vec<Job>>>,
    /// Runs whose jobs are not coming, and what was said about the last.
    jobs_lost: Option<(usize, String)>,
    actions_asked: bool,
    /// When the Actions donut started its CCW 12-to-12 sweep animation.
    pie_from: Option<Instant>,
    pie_step: Cell<u32>,
    /// Cached final (progress = 1.0) donut PNG keyed by `(passed, failed, other)`.
    pie_cache: Option<PieCache>,
    /// Contributor weekly insights, fetched lazily when hovering a contributor.
    stats: Maybe<StatsState>,
    stats_asked: bool,
    /// Each contributor's chart as drawn, by lowercase login, and the weeks it
    /// was drawn from. Emptied on `r` instead, it was filled again from the old
    /// weeks by the next frame, and the new ones were never drawn.
    insight_charts: HashMap<String, (Weeks, Vec<u8>)>,
}

/// One avatar, cut to a circle twice over: for the pane, and in the shape of
/// a row's picture box.
pub(crate) struct Face {
    pub(crate) pane: Arc<Vec<u8>>,
    pub(crate) row: Option<Arc<Vec<u8>>>,
}

impl About {
    /// What is on show from GitHub, for the age in the corner.
    fn shown(&self) -> Vec<Req> {
        let repo = &self.repo;
        vec![
            about_req(repo),
            contributors_req(repo),
            crate::readme::readme_req(repo),
            community_req(repo),
            stats_req(repo),
        ]
    }

    pub fn open(repo: &str, clone: &Path, fetch: Arc<Fetcher>) -> Self {
        fetch.request(about_req(repo));
        fetch.request(contributors_req(repo));
        Self {
            repo: repo.to_string(),
            fetch: fetch.clone(),
            info: Maybe::Waiting,
            people: Maybe::Waiting,
            readme: ReadmePane::new(repo, Some(clone.to_path_buf()), fetch.clone()),
            cells: list_cells(),
            sel: 0,
            status: String::new(),
            epoch_seen: 0,
            writes: Writes::default(),
            wrote_seen: 0,
            faces: HashMap::new(),
            no_face: None,
            bar_from: None,
            bar_cells: Cell::new(0),
            bar_lit: Cell::new(0),
            list_bar_from: None,
            list_bar_lit: Cell::new(0),
            tab_enter: Arc::new(AtomicBool::new(false)),
            community: Maybe::Waiting,
            community_asked: false,
            runs: Maybe::Waiting,
            run_jobs: HashMap::new(),
            jobs_lost: None,
            actions_asked: false,
            pie_from: None,
            pie_step: Cell::new(0),
            pie_cache: None,
            stats: Maybe::Waiting,
            stats_asked: false,
            insight_charts: HashMap::new(),
        }
    }

    pub(crate) fn with_tab_enter(mut self, flag: Arc<AtomicBool>) -> Self {
        self.tab_enter = flag;
        self
    }

    fn start_list_bar(&mut self) {
        // Under deterministic screenshot capture (`SHOTS_NOW`), render the bar
        // whole immediately so golden captures do not race the animation clock.
        if std::env::var_os("SHOTS_NOW").is_some() {
            self.list_bar_from = None;
            return;
        }
        self.list_bar_from = Some(Instant::now());
        self.list_bar_lit.set(0);
    }

    fn start_pie(&mut self) {
        if std::env::var_os("SHOTS_NOW").is_some() {
            self.pie_from = None;
            return;
        }
        self.pie_from = Some(Instant::now());
        self.pie_step.set(0);
    }

    /// GitHub keeps no community profile of a fork, and answers 404 for one. The
    /// README is the pane there, as it is on the other rows.
    fn has_community(&self) -> bool {
        self.got_info().is_some_and(|i| !i.is_fork)
    }

    fn ensure_community(&mut self) {
        if !self.community_asked && self.has_community() {
            self.community_asked = true;
            self.fetch.request(community_req(&self.repo));
        }
    }

    fn ensure_actions(&mut self) {
        if !self.actions_asked {
            self.actions_asked = true;
            self.fetch.request(actions_runs_req());
        }
        if let Maybe::Got(runs) = &self.runs {
            for run in runs.iter().take(MAX_ANALYTICS_RUNS) {
                self.ask_jobs(jobs_req(run));
            }
        }
    }

    /// Ask for a run's jobs, unless they were asked for and refused.
    ///
    /// Called for every answer that lands, and the fetcher asks for a finished
    /// run's jobs again until it has them. A refusal is an answer that lands, so
    /// each one sent the next: ten runs, back to back, into a rate limit. `r`
    /// asks again.
    fn ask_jobs(&self, req: Req) {
        if !matches!(self.fetch.get(&req), Some(Got::Failed(_) | Got::Denied(_))) {
            self.fetch.request(req);
        }
    }

    fn ensure_stats(&mut self) {
        if !self.stats_asked {
            self.stats_asked = true;
            self.fetch.request(stats_req(&self.repo));
        }
    }

    fn actions_metrics(&self) -> Option<ActionsMetrics> {
        match &self.runs {
            Maybe::Got(runs) => Some(ActionsMetrics::compute(runs, &self.run_jobs)),
            _ => None,
        }
    }

    fn sync(&mut self) {
        let had_info = self.got_info().is_some();
        self.info = Maybe::of(self.fetch.get(&about_req(&self.repo)), parse_info);
        if !had_info && self.got_info().is_some() {
            self.start_list_bar();
        }
        self.people = Maybe::of(self.fetch.get(&contributors_req(&self.repo)), |v| {
            Vec::<Person>::deserialize(v)
        });
        self.community = Maybe::of(self.fetch.get(&community_req(&self.repo)), |v| {
            CommunityProfile::deserialize(v)
        });
        let had_jobs = !self.run_jobs.is_empty();
        self.runs = match self.fetch.get(&actions_runs_req()) {
            Some(Got::Runs(r)) => Maybe::Got(r),
            Some(Got::Denied(d)) => Maybe::Cannot(crate::runs::denied(&d)),
            Some(Got::Failed(e)) => Maybe::Cannot(e),
            _ => Maybe::Waiting,
        };
        self.jobs_lost = None;
        if let Maybe::Got(runs) = &self.runs {
            let runs = Arc::clone(runs);
            for run in runs.iter().take(MAX_ANALYTICS_RUNS) {
                let req = jobs_req(run);
                if self.actions_asked {
                    self.ask_jobs(req.clone());
                }
                let why = match self.fetch.get(&req) {
                    Some(Got::Jobs(jobs)) => {
                        self.run_jobs.insert(run.id, jobs);
                        continue;
                    }
                    // A run still going is asked about again, and what it said
                    // last time is still here.
                    _ if self.run_jobs.contains_key(&run.id) => continue,
                    Some(Got::Failed(why)) => why,
                    Some(Got::Denied(d)) => crate::runs::denied(&d),
                    _ => continue,
                };
                let lost = self.jobs_lost.take().map_or(0, |(n, _)| n);
                self.jobs_lost = Some((lost + 1, why));
            }
        }
        if !had_jobs
            && !self.run_jobs.is_empty()
            && self.at(self.sel) == At::Actions
            && self.pie_from.is_none()
        {
            self.start_pie();
        }
        self.stats = Maybe::of(self.fetch.get(&stats_req(&self.repo)), parse_stats);
        // The 404 is the README's, unless the repository could not be read
        // either.
        let readable = !matches!(self.info, Maybe::Cannot(_));
        self.readme.sync(readable);
        let rows = tui_core::image::supported();
        let people = match &self.people {
            Maybe::Got(p) => p.clone(),
            _ => Vec::new(),
        };
        for (n, person) in people.iter().enumerate() {
            let Some(req) = person.face() else { continue };
            // Only a terminal that can put them on rows needs them before the
            // cursor gets there.
            if rows && n < EAGER_FACES {
                self.fetch.request(req.clone());
            }
            if self.faces.contains_key(&person.login) {
                continue;
            }
            if let Some(Got::Bytes(bytes)) = self.fetch.get(&req) {
                if let Some(face) = Face::cut(&bytes, rows) {
                    self.faces.insert(person.login.clone(), face);
                }
            }
        }
        if rows && self.no_face.is_none() {
            let (w, h) = tui_core::image::row_pixels();
            let grey = RgbaImage::from_pixel(8, 8, image::Rgba([0x48, 0x4f, 0x58, 255]));
            self.no_face = disc(grey, w, h).map(Arc::new);
        }
    }

    fn refresh(&mut self) {
        self.fetch.refresh(about_req(&self.repo));
        self.fetch.refresh(contributors_req(&self.repo));
        self.readme.refresh();
        if self.community_asked {
            self.fetch.refresh(community_req(&self.repo));
        }
        if self.actions_asked {
            self.fetch.refresh(actions_runs_req());
            // And the jobs that are not known for good: of a run still going,
            // and those that were refused.
            if let Maybe::Got(runs) = &self.runs {
                for run in runs.iter().take(MAX_ANALYTICS_RUNS) {
                    let req = jobs_req(run);
                    let known = matches!(self.fetch.get(&req), Some(Got::Jobs(_)));
                    if !known || !run.verdict().done() {
                        self.fetch.refresh(req);
                    }
                }
            }
            self.pie_cache = None;
        }
        if self.stats_asked {
            self.fetch.refresh(stats_req(&self.repo));
        }
    }

    fn layout(&self) -> Vec<At> {
        let mut v = Vec::new();
        match &self.info {
            Maybe::Got(info) => {
                let more = |what, lines: usize| (1..lines).map(move |n| At::More(what, n));
                v.push(At::Description);
                v.extend(more(
                    More::Description,
                    info.description_lines(self.cells).len(),
                ));
                v.extend([At::Nothing, At::Facts, At::Counts, At::Nothing, At::Topics]);
                v.extend(more(More::Topics, info.topic_lines(self.cells).len()));
                v.extend([At::Nothing, At::Langs]);
                v.extend((0..info.legend(self.cells).len()).map(|n| At::More(More::Legend, n)));
                v.extend([At::Nothing, At::Actions]);
            }
            _ => v.push(At::Waiting),
        }
        v.extend([At::Nothing, At::People]);
        match &self.people {
            Maybe::Got(list) if !list.is_empty() => v.extend((0..list.len()).map(At::Person)),
            _ => v.push(At::PeopleNote),
        }
        v
    }

    fn at(&self, sel: usize) -> At {
        self.layout().get(sel).copied().unwrap_or(At::Nothing)
    }

    fn got_info(&self) -> Option<&Info> {
        match &self.info {
            Maybe::Got(i) => Some(i),
            _ => None,
        }
    }

    fn got_people(&self) -> &[Person] {
        match &self.people {
            Maybe::Got(p) => p,
            _ => &[],
        }
    }

    fn edit(&self, flag: &str, value: &str) -> Vec<String> {
        vec![
            "gh".into(),
            "repo".into(),
            "edit".into(),
            self.repo.clone(),
            flag.into(),
            value.into(),
        ]
    }

    fn description_menu(&self, info: &Info) -> Menu {
        let mut items = vec![Item::new(
            "Edit description",
            "gh repo edit --description",
            Act::Edit {
                title: "Edit description".into(),
                initial: info.description().unwrap_or_default().to_string(),
                multiline: false,
                max_len: Some(350),
                argv: self.edit("--description", "{}"),
            },
        )
        .confirm()
        .note(&[
            "Opens a wrapped textbox on what it says now, with full",
            "cursor editing. Saves in-TUI after confirming.",
        ])];
        if info.description().is_some() {
            // `--description=` rather than `--description ""`: an empty
            // argument shows as nothing in the confirm, and a confirm you
            // cannot read is not one.
            let mut clear = self.edit("--description=", "");
            clear.truncate(5);
            items.push(
                Item::new(
                    "Clear description",
                    "gh repo edit --description=",
                    Act::Run(clear),
                )
                .confirm(),
            );
        }
        Menu::new("description", &self.repo, items)
            .with_fetch(&self.fetch)
            .marks(&self.writes)
    }

    /// Add some, or remove any: one menu for the one row the topics have.
    fn topics_menu(&self, info: &Info) -> Menu {
        let mut items = vec![Item::new(
            "Add topics",
            "gh repo edit --add-topic",
            Act::Prompt {
                label: "topic (commas for several)".into(),
                initial: String::new(),
                argv: self.edit("--add-topic", "{}"),
            },
        )
        .confirm()
        .note(&[
            "Lowercase letters, digits and hyphens, up to 50",
            "characters, at most 20 on a repository. GitHub",
            "refuses anything else, and gh says so.",
        ])];
        items.extend(info.topics().into_iter().map(|topic| {
            Item::new(
                format!("Remove {topic}"),
                "gh repo edit --remove-topic",
                Act::Run(self.edit("--remove-topic", topic)),
            )
            .confirm()
        }));
        Menu::new("topics", &self.repo, items)
            .with_fetch(&self.fetch)
            .marks(&self.writes)
    }

    /// The browser's answer to `o`: the thing under the cursor where it has a
    /// page of its own, the repository otherwise.
    fn url(&self, sel: usize) -> String {
        let repo = format!("https://github.com/{}", self.repo);
        match self.at(sel) {
            At::Facts | At::Counts if self.has_community() => format!("{repo}/community"),
            At::Actions => format!("{repo}/actions"),
            At::People => format!("{repo}/graphs/contributors"),
            At::Person(i) => match self.got_people().get(i) {
                Some(p) if p.is_bot() => repo,
                Some(p) => format!("https://github.com/{}", p.login),
                None => repo,
            },
            _ => repo,
        }
    }

    /// The block counts of the left-pane language bar.
    fn list_bar_counts(&self) -> Vec<usize> {
        let sizes: Vec<u64> = self
            .got_info()
            .map(|i| i.langs().iter().map(|l| l.size).collect())
            .unwrap_or_default();
        blocks(&sizes, self.cells - ICON)
    }

    /// How many of the left-pane bar's blocks are lit right now.
    fn list_lit(&self, counts: &[usize]) -> usize {
        let all = counts.iter().sum();
        match self.list_bar_from {
            Some(t) => lit_at(counts, t.elapsed().as_millis()).min(all),
            None => all,
        }
    }

    /// The block counts of the bar as last drawn.
    fn bar_counts(&self) -> Vec<usize> {
        let sizes: Vec<u64> = self
            .got_info()
            .map(|i| i.langs().iter().map(|l| l.size).collect())
            .unwrap_or_default();
        blocks(&sizes, self.bar_cells.get())
    }

    /// How many of the bar's blocks are lit: all of them, unless it is
    /// lighting.
    fn lit(&self, counts: &[usize]) -> usize {
        let all = counts.iter().sum();
        match self.bar_from {
            Some(t) => lit_at(counts, t.elapsed().as_millis()).min(all),
            None => all,
        }
    }

    fn lang_pane(&self, info: &Info, cols: u16, lines: &mut Vec<String>) {
        let langs = info.langs();
        let total = info.lang_total();
        let width = (cols as usize).saturating_sub(4).clamp(8, 60);
        let sizes: Vec<u64> = langs.iter().map(|l| l.size).collect();
        let counts = blocks(&sizes, width);
        let lit = self.lit(&counts);
        self.bar_cells.set(width);
        self.bar_lit.set(lit);
        lines.push(bar(langs, &counts, lit));
        lines.push(String::new());
        let mut before = 0;
        for (i, l) in langs.iter().enumerate() {
            // A language's line lights with its first block, as the ideas
            // site's chips do.
            let on = lit > before || counts[i] == 0 && lit >= before;
            before += counts[i];
            let pct = share(l.size, total);
            let name = &l.node.name;
            let size = kib(l.size);
            if on {
                let [r, g, b] = colour(l);
                lines.push(format!(
                    "\x1b[38;2;{r};{g};{b}m\u{25cf}{OFF} {name} {GRY}{pct}{OFF} {DIM}{size}{OFF}"
                ));
            } else {
                lines.push(format!("{UNLIT}\u{25cf} {name} {pct} {size}{OFF}"));
            }
        }
    }

    fn community_pane(&mut self, cols: u16, wide: usize, lines: &mut Vec<String>) {
        self.ensure_community();
        lines.push(format!("{BOLD}community standards{OFF}"));
        lines.push(crate::paint::rule(cols));
        match &self.community {
            Maybe::Waiting => {
                lines.push(format!("{DIM}asking github\u{2026}{OFF}"));
            }
            Maybe::Cannot(why) => {
                lines.extend(
                    wrap(why, wide)
                        .into_iter()
                        .map(|l| format!("{RED}{l}{OFF}")),
                );
            }
            Maybe::Got(profile) => {
                let pct = profile.health_percentage.min(100);
                let bar_w = (cols as usize).saturating_sub(14).clamp(10, 44);
                let filled = ((pct as usize * bar_w) + 50) / 100;
                let filled = filled.min(bar_w);
                let pct_col = if pct >= 80 {
                    GRN
                } else if pct >= 50 {
                    YEL
                } else {
                    RED
                };
                lines.push(format!(
                    "{pct_col}{}{UNLIT}{}{OFF}  {BOLD}{pct_col}{pct}%{OFF}",
                    "\u{25a0}".repeat(filled),
                    "\u{25a0}".repeat(bar_w - filled)
                ));
                lines.push(String::new());
                let has_desc = profile
                    .description
                    .as_deref()
                    .is_some_and(|d| !d.trim().is_empty())
                    || self.got_info().and_then(Info::description).is_some();
                let files = profile.files.as_ref();
                let items = [
                    ("Description", has_desc),
                    ("README", files.is_some_and(|f| f.readme.is_some())),
                    (
                        "Code of conduct",
                        files.is_some_and(|f| f.code_of_conduct.is_some()),
                    ),
                    (
                        "Contributing",
                        files.is_some_and(|f| f.contributing.is_some()),
                    ),
                    ("License", files.is_some_and(|f| f.license.is_some())),
                    (
                        "Issue templates",
                        files.is_some_and(|f| f.issue_template.is_some()),
                    ),
                    (
                        "Pull request template",
                        files.is_some_and(|f| f.pull_request_template.is_some()),
                    ),
                ];
                for (label, present) in items {
                    if present {
                        lines.push(format!("{GRN}\u{2713}{OFF} {label}"));
                    } else {
                        lines.push(format!("{DIM}\u{25cb} {label}{OFF}"));
                    }
                }
                lines.push(String::new());
                lines.push(format!("{DIM}o opens {}/community{OFF}", self.repo));
            }
        }
    }

    fn actions_pane(&mut self, cols: u16, wide: usize, lines: &mut Vec<String>) -> Option<Image> {
        self.ensure_actions();
        lines.push(format!("{BOLD}actions analytics{OFF}"));
        lines.push(crate::paint::rule(cols));
        let metrics = match &self.runs {
            Maybe::Waiting => {
                lines.push(format!("{DIM}asking github\u{2026}{OFF}"));
                return None;
            }
            Maybe::Cannot(why) => {
                lines.extend(
                    wrap(why, wide)
                        .into_iter()
                        .map(|l| format!("{RED}{l}{OFF}")),
                );
                return None;
            }
            Maybe::Got(runs) if runs.is_empty() => {
                lines.push(format!("{DIM}No workflow runs yet.{OFF}"));
                return None;
            }
            Maybe::Got(runs) => ActionsMetrics::compute(runs, &self.run_jobs),
        };

        let lost = self.jobs_lost.as_ref().map_or(0, |(n, _)| *n);
        let waiting = metrics
            .runs_seen
            .saturating_sub(metrics.runs_with_jobs + lost);
        let refused = self.jobs_lost.as_ref().map(|(n, why)| {
            let said = format!(
                "could not read the jobs of {n} of {} runs",
                metrics.runs_seen
            );
            wrap(&format!("{said} \u{2014} {why}"), wide)
                .into_iter()
                .map(|l| format!("{RED}{l}{OFF}"))
        });
        if metrics.total_jobs == 0 {
            if waiting > 0 {
                lines.push(format!("{DIM}loading job runs\u{2026}{OFF}"));
            } else if let Some(refused) = refused {
                lines.extend(refused);
                lines.push(String::new());
                lines.push(format!("{DIM}r asks again.{OFF}"));
            } else {
                lines.push(format!("{DIM}None of these runs has a job.{OFF}"));
            }
            return None;
        }

        let mut image = None;
        if metrics.completed_jobs > 0 {
            let slices = [
                (metrics.passed as f32, [0xaf, 0xd7, 0x87]),
                (metrics.failed as f32, [0xff, 0x5f, 0x5f]),
                (
                    (metrics.cancelled + metrics.other) as f32,
                    [0xff, 0xaf, 0x00],
                ),
            ];
            let progress = match self.pie_from {
                Some(t) => {
                    let ms = t.elapsed().as_millis();
                    self.pie_step.set((ms / PIE_STEP_MS) as u32);
                    charts::ease_out_cubic((ms as f32 / PIE_MS as f32).clamp(0.0, 1.0))
                }
                None => 1.0,
            };
            let sig = metrics.pie_signature();
            let png = if progress >= 0.999 {
                match &self.pie_cache {
                    Some((cached_sig, bytes)) if *cached_sig == sig => Some(bytes.to_vec()),
                    _ => charts::actions_donut(&slices, 1.0, PIE_PX).map(|b| {
                        let arc = Arc::new(b);
                        self.pie_cache = Some((sig, Arc::clone(&arc)));
                        arc.to_vec()
                    }),
                }
            } else {
                charts::actions_donut(&slices, progress, PIE_PX)
            };
            image = png.map(|p| Image {
                png: p,
                rows: PIE_ROWS,
            });
        }

        let mut legend = vec![
            format!(
                "{GRN}\u{25cf}{OFF} passed {} {GRY}({}){OFF}",
                metrics.passed,
                share(metrics.passed, metrics.completed_jobs)
            ),
            format!(
                "{RED}\u{25cf}{OFF} failed {} {GRY}({}){OFF}",
                metrics.failed,
                share(metrics.failed, metrics.completed_jobs)
            ),
        ];
        if metrics.cancelled > 0 {
            legend.push(format!(
                "{YEL}\u{25cf}{OFF} cancelled {}",
                metrics.cancelled
            ));
        }
        if metrics.in_flight > 0 {
            legend.push(format!("{YEL}\u{25cf}{OFF} active {}", metrics.in_flight));
        }
        lines.push(legend.join("   "));
        lines.push(String::new());

        let fail_col = if metrics.failed > 0 { RED } else { GRN };
        let avg_job = metrics
            .avg_job_secs()
            .map(time::dur)
            .unwrap_or_else(|| "\u{2014}".into());
        let avg_queue = metrics
            .avg_queue_secs()
            .map(time::dur)
            .unwrap_or_else(|| "\u{2014}".into());
        let failed_share = if metrics.total_secs > 0 {
            format!(
                " {GRY}({}){OFF}",
                share(metrics.failed_secs as u64, metrics.total_secs as u64)
            )
        } else {
            String::new()
        };
        let metric_row = |label: &str, value: String| format!("{GRY}{label:<20}{OFF}{value}");
        lines.push(metric_row(
            "total minutes",
            format!("{BOLD}{}{OFF}", fmt_minutes(metrics.total_secs)),
        ));
        lines.push(metric_row(
            "total job runs",
            format!(
                "{BOLD}{}{OFF} {GRY}across {} {}{OFF}",
                metrics.total_jobs,
                metrics.runs_with_jobs,
                if metrics.runs_with_jobs == 1 {
                    "run"
                } else {
                    "runs"
                }
            ),
        ));
        lines.push(metric_row("avg job time", format!("{BOLD}{avg_job}{OFF}")));
        lines.push(metric_row(
            "avg job queue time",
            format!("{BOLD}{avg_queue}{OFF}"),
        ));
        lines.push(metric_row(
            "job failure rate",
            format!("{BOLD}{fail_col}{:.1}%{OFF}", metrics.failure_rate()),
        ));
        lines.push(metric_row(
            "failed job usage",
            format!(
                "{BOLD}{fail_col}{}{OFF}{failed_share}",
                fmt_minutes(metrics.failed_secs)
            ),
        ));

        if !metrics.workflows.is_empty() {
            lines.push(String::new());
            lines.push(format!("{BOLD}workflows{OFF}"));
            let bar_w = 14usize;
            for wf in metrics.workflows.iter().take(5) {
                let total = wf.passed + wf.failed + wf.other;
                let counts = blocks(&[wf.passed, wf.failed, wf.other], bar_w);
                let wf_bar = format!(
                    "{GRN}{}{RED}{}{YEL}{}{OFF}",
                    "\u{25a0}".repeat(counts[0]),
                    "\u{25a0}".repeat(counts[1]),
                    "\u{25a0}".repeat(counts[2]),
                );
                let name = tui_core::width::pad(&wf.name, 16);
                lines.push(format!(
                    "{name} {wf_bar}  {GRY}{} {} · {}{OFF}",
                    total,
                    if total == 1 { "job" } else { "jobs" },
                    fmt_minutes(wf.secs)
                ));
            }
        }
        if waiting > 0 {
            lines.push(String::new());
            lines.push(format!(
                "{DIM}loading jobs ({}/{} runs)\u{2026}{OFF}",
                metrics.runs_with_jobs, metrics.runs_seen
            ));
        }
        if let Some(refused) = refused {
            lines.push(String::new());
            lines.extend(refused);
        }
        lines.push(String::new());
        lines.push(format!("{DIM}o opens {}/actions{OFF}", self.repo));
        image
    }

    fn contributor_stat(&self, login: &str) -> Option<&ContributorStat> {
        let Maybe::Got(StatsState::Ready(list)) = &self.stats else {
            return None;
        };
        list.iter().find(|s| {
            s.author
                .as_ref()
                .is_some_and(|a| a.login.eq_ignore_ascii_case(login))
        })
    }

    fn person_pane(
        &mut self,
        p: usize,
        cols: u16,
        wide: usize,
        lines: &mut Vec<String>,
    ) -> Option<Image> {
        self.ensure_stats();
        let person = self.got_people()[p].clone();
        if let Some(face) = person.face() {
            self.fetch.request(face);
        }
        lines.push(format!("{BOLD}{}{OFF}", person.login));
        if !person.is_bot() {
            let who = profile_req(&person.login);
            self.fetch.request(who.clone());
            if let Maybe::Got(Some(name)) = Maybe::of(self.fetch.get(&who), |v| {
                Option::<String>::deserialize(&v["name"])
            }) {
                lines.push(format!("{GRY}{name}{OFF}"));
            }
        }
        lines.push(crate::paint::rule(cols));

        let stat_series = self.contributor_stat(&person.login).map(|s| {
            let series = active_series(&s.weeks);
            let total_add: u64 = s.weeks.iter().map(|w| w.a).sum();
            let total_del: u64 = s.weeks.iter().map(|w| w.d).sum();
            let peak_c = series.iter().map(|(c, _, _)| *c).max().unwrap_or(0);
            let active_w = series.iter().filter(|(c, _, _)| *c > 0).count();
            (s.total, series, total_add, total_del, peak_c, active_w)
        });

        let image = if let Some((_total, series, total_add, total_del, peak_c, active_w)) =
            stat_series.filter(|(_, s, _, _, _, _)| !s.is_empty())
        {
            let key = person.login.to_lowercase();
            let png = match self.insight_charts.get(&key) {
                Some((of, png)) if *of == series => Some(png.clone()),
                _ => charts::contributor_charts(&series, CHART_W, CHART_H).inspect(|png| {
                    self.insight_charts
                        .insert(key, (series.clone(), png.clone()));
                }),
            };
            lines.push(format!(
                "{}   {GRN}+{}{OFF}  {RED}-{}{OFF}",
                plural(person.contributions, "commit", "commits"),
                compact(total_add),
                compact(total_del)
            ));
            lines.push(format!(
                "{GRY}peak week: {} \u{b7} {} active {} of {}{OFF}",
                plural(peak_c, "commit", "commits"),
                active_w,
                if active_w == 1 { "week" } else { "weeks" },
                series.len()
            ));
            lines.push(format!(
                "\x1b[38;2;122;202;202m\u{25cf}{OFF} commits   {GRN}\u{25cf}{OFF} additions   {RED}\u{25cf}{OFF} deletions"
            ));
            if !tui_core::image::supported() {
                let c_vals: Vec<u64> = series.iter().map(|(c, _, _)| *c).collect();
                let a_vals: Vec<u64> = series.iter().map(|(_, a, _)| *a).collect();
                let d_vals: Vec<u64> = series.iter().map(|(_, _, d)| *d).collect();
                let sw = wide.saturating_sub(14).clamp(10, 48);
                lines.push(String::new());
                lines.push(format!(
                    "{DIM}commits    {OFF}\x1b[38;2;122;202;202m{}{OFF}",
                    charts::sparkline(&c_vals, sw)
                ));
                lines.push(format!(
                    "{DIM}additions  {OFF}{GRN}{}{OFF}",
                    charts::sparkline(&a_vals, sw)
                ));
                lines.push(format!(
                    "{DIM}deletions  {OFF}{RED}{}{OFF}",
                    charts::sparkline(&d_vals, sw)
                ));
            }
            png.map(|p| Image {
                png: p,
                rows: CHART_ROWS,
            })
        } else {
            // Fall back to circular avatar until weekly insights arrive.
            lines.push(plural(person.contributions, "commit", "commits"));
            match &self.stats {
                Maybe::Waiting => {
                    lines.push(format!("{DIM}loading contributor insights\u{2026}{OFF}"));
                }
                Maybe::Got(StatsState::Computing) => {
                    lines.push(format!(
                        "{DIM}github is computing insights \u{2014} press r in a moment{OFF}"
                    ));
                }
                Maybe::Cannot(why) => {
                    lines.extend(
                        wrap(why, wide)
                            .into_iter()
                            .map(|l| format!("{RED}{l}{OFF}")),
                    );
                }
                Maybe::Got(StatsState::Ready(_)) => {}
            }
            self.faces.get(&person.login).map(|f| Image {
                png: f.pane.to_vec(),
                rows: FACE_ROWS,
            })
        };

        if person.is_bot() {
            lines.push(format!("{GRY}an app, not a person{OFF}"));
        } else {
            lines.push(String::new());
            lines.push(format!("{DIM}o opens their profile{OFF}"));
        }
        image
    }
}

/// A share of the total, the way github.com prints it.
fn share(part: u64, total: u64) -> String {
    if total == 0 {
        return "0%".into();
    }
    format!("{:.1}%", part as f64 * 100.0 / total as f64)
}

fn kib(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    }
}

/// How many blocks of `width` each language gets.
///
/// Largest remainder, so the blocks always add up to the width; then every
/// language with any code gets at least one, taken from the biggest — the
/// 0.9% of TypeScript is a block on github.com's bar and would otherwise
/// round away here.
pub(crate) fn blocks(sizes: &[u64], width: usize) -> Vec<usize> {
    let total: u128 = sizes.iter().map(|&s| s as u128).sum();
    if total == 0 || width == 0 {
        return vec![0; sizes.len()];
    }
    let w = width as u128;
    let mut out: Vec<usize> = sizes
        .iter()
        .map(|&s| (s as u128 * w / total) as usize)
        .collect();
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(sizes[i] as u128 * w % total));
    let short = width - out.iter().sum::<usize>();
    for &i in order.iter().take(short) {
        out[i] += 1;
    }
    for i in 0..sizes.len() {
        if sizes[i] > 0 && out[i] == 0 {
            let big = (0..out.len()).max_by_key(|&j| out[j]).unwrap_or(i);
            if out[big] > 1 {
                out[big] -= 1;
                out[i] = 1;
            }
        }
    }
    out
}

fn hex(s: &str) -> Option<[u8; 3]> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(s, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

fn colour(l: &LangEdge) -> [u8; 3] {
    on_dark(l.node.color.as_deref().and_then(hex).unwrap_or(NO_COLOUR))
}

/// A colour light enough to see on a dark terminal, moved towards white only
/// as far as it needs. github.com's own page is white by default, and
/// linguist's colours are picked for it: Lua is navy.
fn on_dark(mut rgb: [u8; 3]) -> [u8; 3] {
    let seen = |[r, g, b]: [u8; 3]| (2126 * r as u32 + 7152 * g as u32 + 722 * b as u32) / 10_000;
    while seen(rgb) < 90 {
        rgb = rgb.map(|c| c.saturating_add((255 - c) / 8 + 1));
    }
    rgb
}

/// A block not lit yet: there, so the bar's length never changes, and dim.
const UNLIT: &str = "\x1b[38;5;237m";

/// The bar: one block per cell, in linguist's colours, in truecolor, with the
/// first `lit` of them lit.
fn bar(langs: &[LangEdge], counts: &[usize], lit: usize) -> String {
    let mut s = String::new();
    let mut left = lit;
    for (l, &n) in langs.iter().zip(counts) {
        let on = n.min(left);
        left -= on;
        let [r, g, b] = colour(l);
        if on > 0 {
            s.push_str(&format!("\x1b[38;2;{r};{g};{b}m{}", "\u{25a0}".repeat(on)));
        }
        if n > on {
            s.push_str(&format!("{UNLIT}{}", "\u{25a0}".repeat(n - on)));
        }
    }
    s.push_str(OFF);
    s
}

/// How many blocks are lit `ms` into the animation: block `k` of language
/// `g` lights at `BLOCK_MS` per block before it plus a `BEAT_MS` per language
/// before it.
pub(crate) fn lit_at(counts: &[usize], ms: u128) -> usize {
    let mut lit = 0;
    let mut before = 0u128;
    for (g, &n) in counts.iter().enumerate() {
        for k in 0..n as u128 {
            if (before + k) * BLOCK_MS + g as u128 * BEAT_MS > ms {
                return lit;
            }
            lit += 1;
        }
        before += n as u128;
    }
    lit
}

/// The whole animation's length: when the last block lights.
fn lit_ms(counts: &[usize]) -> u128 {
    let all: usize = counts.iter().sum();
    let langs = counts.iter().filter(|&&n| n > 0).count();
    (all.saturating_sub(1) as u128) * BLOCK_MS + langs.saturating_sub(1) as u128 * BEAT_MS
}

impl Face {
    /// The pane's circle, and the row's when rows can show one. `None` when
    /// the bytes are not a PNG or JPEG this can read.
    pub(crate) fn cut(bytes: &[u8], rows: bool) -> Option<Self> {
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
        let pane = disc(img.clone(), FACE_PX, FACE_PX)?;
        let row = if rows {
            let (w, h) = tui_core::image::row_pixels();
            disc(img, w, h).map(Arc::new)
        } else {
            None
        };
        Some(Self {
            pane: Arc::new(pane),
            row,
        })
    }
}

/// `img` as a circle on transparency, as github.com crops an avatar, centred
/// in a `w` x `h` canvas and encoded as PNG.
///
/// The edge is anti-aliased by coverage, sixteen samples a pixel, because a
/// hard-edged circle twenty pixels across reads as a polygon.
pub(crate) fn disc(img: RgbaImage, w: u32, h: u32) -> Option<Vec<u8>> {
    let d = w.min(h).saturating_sub(2).max(4);
    let face = image::imageops::resize(&img, d, d, FilterType::Lanczos3);
    let mut canvas = RgbaImage::new(w, h);
    let (ox, oy) = ((w.saturating_sub(d)) / 2, (h.saturating_sub(d)) / 2);
    let r = d as f32 / 2.0;
    for y in 0..d {
        for x in 0..d {
            let mut inside = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0 - r;
                    let py = y as f32 + (sy as f32 + 0.5) / 4.0 - r;
                    if px * px + py * py <= r * r {
                        inside += 1;
                    }
                }
            }
            if inside == 0 {
                continue;
            }
            let mut p = *face.get_pixel(x, y);
            p.0[3] = (p.0[3] as u32 * inside / 16) as u8;
            canvas.put_pixel(ox + x, oy + y, p);
        }
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(canvas.as_raw(), w, h, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

/// `text` broken at spaces into lines of at most `width` cells.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(12);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty()
            && tui_core::width::width(&line) + 1 + tui_core::width::width(word) > width
        {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// `parts` on one row, three spaces apart, or two where three do not fit.
fn spaced(parts: &[String], cells: usize) -> String {
    let wide = parts.join("   ");
    if width(&wide) <= cells {
        wide
    } else {
        parts.join("  ")
    }
}

/// `parts` in order on as many lines of `cells` as they take, none split.
fn flow(parts: &[&str], between: &str, cells: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(l) if width(l) + width(between) + width(part) <= cells => {
                l.push_str(between);
                l.push_str(part);
            }
            _ => lines.push(part.to_string()),
        }
    }
    lines
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", compact(n), if n == 1 { one } else { many })
}

/// A count the way github.com prints one: `212k`, `18.7k`, `1011`.
fn compact(n: u64) -> String {
    match n {
        0..=9_999 => n.to_string(),
        10_000..=99_999 => format!("{:.1}k", n as f64 / 1000.0).replace(".0k", "k"),
        _ => format!("{}k", n / 1000),
    }
}

impl Screen for About {
    fn status(&self, cols: u16) -> String {
        sync::age(&self.fetch, &self.shown(), cols)
    }

    fn title(&self) -> String {
        "about".into()
    }

    /// Arriving at the languages from anywhere else lights the bar from
    /// nothing, as the ideas site does when its view arrives. Leaving stops it.
    fn focus(&mut self, sel: usize) {
        let prev = self.at(self.sel);
        let next = self.at(sel);
        match (prev == At::Langs, next == At::Langs) {
            (false, true) => {
                self.bar_from = Some(Instant::now());
                self.bar_lit.set(0);
            }
            (_, false) => self.bar_from = None,
            _ => {}
        }
        match (prev == At::Actions, next == At::Actions) {
            (false, true) => {
                self.ensure_actions();
                if !self.run_jobs.is_empty() {
                    self.start_pie();
                }
            }
            (_, false) => self.pie_from = None,
            _ => {}
        }
        match next {
            At::Facts | At::Counts => self.ensure_community(),
            At::Person(p) => {
                self.ensure_stats();
                // The faces around the cursor, so scrolling a long list fills them in
                // ahead of it rather than leaving grey discs until each is landed on.
                if tui_core::image::supported() {
                    let people = self.got_people();
                    let near = p.saturating_sub(NEAR_FACES)..(p + NEAR_FACES + 1).min(people.len());
                    for req in people[near].iter().filter_map(Person::face) {
                        self.fetch.request(req);
                    }
                }
            }
            _ => {}
        }
        self.sel = sel;
    }

    fn initial_sel(&self) -> usize {
        self.sel
    }

    fn tick(&mut self) -> Tick {
        // The rows wrap to the column, so another width is other rows, and the
        // cursor goes with what it was on.
        let cells = list_cells();
        if cells != self.cells {
            let at = self.at(self.sel);
            self.cells = cells;
            if let Some(row) = self.layout().iter().position(|a| *a == at) {
                self.sel = row;
            }
            return Tick::Retarget;
        }
        if self.writes.since(&mut self.wrote_seen) {
            self.refresh();
            return Tick::Changed;
        }
        if self.fetch.landed(&mut self.epoch_seen) {
            self.sync();
            return Tick::Changed;
        }
        if self.tab_enter.swap(false, Ordering::Relaxed) && self.got_info().is_some() {
            self.start_list_bar();
            return Tick::Changed;
        }
        // The bars, while either lights: redraw only when another block is due,
        // and settle back to idle once whole.
        let mut animating = false;
        if let Some(t) = self.list_bar_from {
            let counts = self.list_bar_counts();
            if counts.is_empty() || t.elapsed().as_millis() > lit_ms(&counts) {
                self.list_bar_from = None;
                return Tick::Changed;
            }
            if lit_at(&counts, t.elapsed().as_millis()) != self.list_bar_lit.get() {
                return Tick::Changed;
            }
            animating = true;
        }
        if let Some(t) = self.bar_from {
            let counts = self.bar_counts();
            if self.bar_cells.get() == 0 || t.elapsed().as_millis() > lit_ms(&counts) {
                self.bar_from = None;
                return Tick::Changed;
            }
            if lit_at(&counts, t.elapsed().as_millis()) != self.bar_lit.get() {
                return Tick::Changed;
            }
            animating = true;
        }
        if let Some(t) = self.pie_from {
            let ms = t.elapsed().as_millis();
            if ms >= PIE_MS {
                self.pie_from = None;
                return Tick::Changed;
            }
            if (ms / PIE_STEP_MS) as u32 != self.pie_step.get() {
                return Tick::Changed;
            }
            animating = true;
        }
        if animating {
            return Tick::Busy;
        }
        if let Some(t) = self.readme.tick() {
            return t;
        }
        sync::aging(&self.fetch, &self.shown(), self.fetch.waiting())
    }

    fn rows(&mut self) -> Vec<Row> {
        if self.tab_enter.swap(false, Ordering::Relaxed) && self.got_info().is_some() {
            self.start_list_bar();
        }
        let info = self.got_info();
        let people = self.got_people();
        // The second line on of something, under where its first one began.
        let more = |lines: Vec<String>, n: usize, indent: usize| {
            let mut r = Row::leaf(format!("{}{}", " ".repeat(indent), lines[n]));
            r.selectable = false;
            r
        };
        let child = |label: String| {
            let mut r = Row::leaf(label);
            r.depth = 1;
            r
        };
        // Wide enough for `dependabot[bot]`, so the commits are a column.
        let names = people.iter().map(|p| width(&p.login)).max().unwrap_or(0);
        let names = names.min(15);
        let commits = people.iter().map(|p| width(&compact(p.contributions)));
        let commits = commits.max().unwrap_or(0);
        // What a contributor's row takes: its indent, the face, the name, the
        // gap, the number and the word. Without room for all of it and a badge,
        // the number stands alone, and a bot's name says it is one.
        let spelled = 2 + 3 + names + 5 + commits + " commits".len() + 4 <= self.cells;
        self.layout()
            .into_iter()
            .map(|at| match (at, info) {
                (At::Nothing, _) => Row::spacer(),
                (At::Waiting, _) => match &self.info {
                    Maybe::Cannot(why) => Row::leaf("could not read the repository")
                        .detail(why.clone())
                        .badged("!", idx::RED),
                    _ => Row::leaf("asking github\u{2026}"),
                },
                (At::Description, Some(i)) => {
                    Row::leaf(format!("{BOLD}{}{OFF}", i.description_lines(self.cells)[0]))
                }
                (At::More(More::Description, n), Some(i)) => {
                    let bold = |l| format!("{BOLD}{l}{OFF}");
                    more(
                        i.description_lines(self.cells)
                            .into_iter()
                            .map(bold)
                            .collect(),
                        n,
                        0,
                    )
                }
                (At::Facts, Some(i)) => Row::leaf(i.facts(self.cells)),
                (At::Counts, Some(i)) => {
                    let r = Row::leaf(i.counts(self.cells));
                    if i.is_archived {
                        r.badged("archived", idx::YEL)
                    } else {
                        r
                    }
                }
                (At::Topics, Some(i)) => Row::leaf(format!(
                    "\u{1f516} {BLU}{}{OFF}",
                    i.topic_lines(self.cells)[0]
                )),
                (At::More(More::Topics, n), Some(i)) => {
                    let blue = |l| format!("{BLU}{l}{OFF}");
                    more(
                        i.topic_lines(self.cells).into_iter().map(blue).collect(),
                        n,
                        ICON,
                    )
                }
                (At::Langs, Some(i)) => {
                    let sizes: Vec<u64> = i.langs().iter().map(|l| l.size).collect();
                    let counts = blocks(&sizes, self.cells - ICON);
                    let lit = self.list_lit(&counts);
                    self.list_bar_lit.set(lit);
                    Row::leaf(if sizes.is_empty() {
                        "\u{1f9ec} no languages detected".into()
                    } else {
                        format!("\u{1f9ec} {}", bar(i.langs(), &counts, lit))
                    })
                }
                (At::More(More::Legend, n), Some(i)) => more(i.legend(self.cells), n, ICON),
                (At::Actions, Some(_)) => {
                    let detail = match self.actions_metrics() {
                        Some(m) if m.total_jobs > 0 => {
                            format!("{} jobs \u{b7} {:.0}% fail", m.total_jobs, m.failure_rate())
                        }
                        Some(m) if m.runs_seen > 0 => {
                            format!("{} recent runs", m.runs_seen)
                        }
                        Some(_) => "no runs yet".into(),
                        None => "analytics".into(),
                    };
                    Row::leaf("\u{f500} Actions").detail(detail)
                }
                (At::People, _) => Row::leaf(format!(
                    "\u{1f465} {}",
                    match &self.people {
                        Maybe::Got(p) if p.len() >= PAGE => format!("first {PAGE} contributors"),
                        Maybe::Got(p) => plural(p.len() as u64, "contributor", "contributors"),
                        _ => "contributors".into(),
                    }
                )),
                (At::Person(p), _) => {
                    let person = &people[p];
                    let mut r = child(tui_core::width::pad(&person.login, names)).detail(format!(
                        "{:>commits$}{}",
                        compact(person.contributions),
                        match person.contributions {
                            _ if !spelled => "",
                            1 => " commit",
                            _ => " commits",
                        }
                    ));
                    let face = self.faces.get(&person.login).and_then(|f| f.row.clone());
                    if let Some(png) = face.or_else(|| self.no_face.clone()) {
                        r = r.pictured(png);
                    }
                    if person.is_bot() && spelled {
                        r.badged("bot", idx::GRY)
                    } else {
                        r
                    }
                }
                (At::PeopleNote, _) => match &self.people {
                    Maybe::Cannot(why) => child("could not list contributors".into())
                        .detail(why.clone())
                        .badged("!", idx::RED),
                    Maybe::Waiting => child("asking github\u{2026}".into()),
                    Maybe::Got(_) => child("no contributors yet".into())
                        .detail("no commits on the default branch"),
                },
                // A row that needs the About answer, without one: unreachable,
                // because `layout` only lists them once it is here.
                (_, None) => Row::spacer(),
            })
            .collect()
    }

    fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.readme.canvas()
    }

    fn pane(&mut self, sel: usize, cols: u16, rows: u16) -> Pane {
        self.readme.leave();
        let mut lines = Vec::new();
        let wide = (cols as usize).saturating_sub(2);
        let mut image = None;
        let at = self.at(sel);
        let readme = match at {
            At::Description | At::Topics | At::People => true,
            At::Facts | At::Counts => !self.has_community(),
            _ => false,
        };
        if readme {
            let absent = ["This repository has no README.".to_string()];
            self.readme.draw(cols, rows, &absent, &mut lines);
            return Pane { image, lines };
        }
        match at {
            At::Nothing => {}
            At::Waiting => match &self.info {
                Maybe::Cannot(why) => {
                    lines.push(format!("{BOLD}{}{OFF}", self.repo));
                    lines.push(crate::paint::rule(cols));
                    lines.extend(
                        wrap(why, wide)
                            .into_iter()
                            .map(|l| format!("{RED}{l}{OFF}")),
                    );
                    lines.push(String::new());
                    lines.push(format!("{DIM}r asks again.{OFF}"));
                }
                _ => lines.push(format!("{DIM}asking github\u{2026}{OFF}")),
            },
            At::Facts | At::Counts => {
                self.community_pane(cols, wide, &mut lines);
            }
            At::Langs => {
                if let Some(i) = self.got_info() {
                    lines.push(format!("{BOLD}languages{OFF}"));
                    lines.push(crate::paint::rule(cols));
                    if i.langs().is_empty() {
                        lines.push(format!("{DIM}No code linguist recognizes.{OFF}"));
                    } else {
                        self.lang_pane(i, cols, &mut lines);
                    }
                }
            }
            At::Actions => {
                image = self.actions_pane(cols, wide, &mut lines);
            }
            At::Person(p) => {
                image = self.person_pane(p, cols, wide, &mut lines);
            }
            At::PeopleNote => {
                lines.push(format!("{BOLD}contributors{OFF}"));
                lines.push(crate::paint::rule(cols));
                match &self.people {
                    Maybe::Cannot(why) => lines.extend(
                        wrap(why, wide)
                            .into_iter()
                            .map(|l| format!("{RED}{l}{OFF}")),
                    ),
                    Maybe::Waiting => lines.push(format!("{DIM}asking github\u{2026}{OFF}")),
                    Maybe::Got(_) => lines.push(format!("{DIM}No commits yet.{OFF}")),
                }
            }
            _ => {}
        }
        Pane { image, lines }
    }

    fn on_pane(&mut self, action: Action, _sel: usize) -> Flow {
        self.readme.on_pane(action).unwrap_or(Flow::Continue)
    }

    fn on_action(&mut self, action: Action, sel: usize) -> Flow {
        self.status.clear();
        if let Some(said) = self.readme.act(action) {
            self.status = said;
            return Flow::Dirty;
        }
        let at = self.at(sel);
        let editable = matches!(at, At::Description | At::Topics);
        match (action, at) {
            (Action::Activate, _) if editable => {
                match self.got_info().map(Info::can_edit) {
                    None => return Flow::Continue,
                    Some(false) => {
                        self.status = format!("changing {} needs admin or maintain", self.repo);
                        return Flow::Dirty;
                    }
                    Some(true) => {}
                }
                let Some(info) = self.got_info() else {
                    return Flow::Continue;
                };
                let menu = match at {
                    At::Description => self.description_menu(info),
                    _ => self.topics_menu(info),
                };
                Flow::Push(Box::new(menu))
            }
            (Action::Key('v'), _) => match self.readme.view("this repository has no README") {
                Ok(screen) => Flow::Push(screen),
                Err(why) => {
                    self.status = why;
                    Flow::Dirty
                }
            },
            (Action::Key('o'), _) => {
                self.status = crate::browse(&self.url(sel));
                Flow::Dirty
            }
            (Action::Key('r'), _) => {
                self.refresh();
                Flow::Dirty
            }
            _ => Flow::Continue,
        }
    }

    fn footer(&self) -> String {
        said(self)
    }
    fn footer_items(&self) -> Option<Vec<FooterItem>> {
        if !self.status.is_empty() {
            return Some(vec![note(self.status.clone())]);
        }
        let edits = self.got_info().is_some_and(Info::can_edit);
        let read = key("v", "README");
        let mut items = match self.at(self.sel) {
            At::Description | At::Topics if edits => {
                vec![key("enter", "edit"), read, key("o", "browser")]
            }
            At::Facts | At::Counts if self.has_community() => vec![read, key("o", "community")],
            At::Actions => vec![read, key("o", "actions")],
            At::Person(_) => vec![read, key("o", "profile")],
            _ => vec![read, key("o", "browser")],
        };
        items.push(key("r", "refresh"));
        Some(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::check;
    use crate::readme::readme_req;
    use base64::{engine::general_purpose::STANDARD, Engine};

    const SLUG: &str = "roest1/dotfiles";

    thread_local! {
        /// What `list_cells` finds.
        pub(super) static ROOM: std::cell::Cell<usize> = const { std::cell::Cell::new(LIST) };
    }

    /// A split terminal's column: everything wraps to it, the rows and `at`
    /// still agree, and the cursor stays on what it was on.
    #[test]
    fn it_is_laid_out_again_for_a_narrower_column() {
        let mut a = full();
        let first = a.layout().iter().position(|x| *x == At::Person(0));
        a.sel = first.unwrap();
        let before = a.layout().len();
        ROOM.set(31);
        assert!(matches!(a.tick(), Tick::Retarget));
        assert!(a.layout().len() > before, "nothing wrapped");
        assert_eq!(a.at(a.initial_sel()), At::Person(0));
        assert_eq!(a.rows().len(), a.layout().len());
        for r in a.rows() {
            let detail = r.detail.as_ref().map_or(0, |d| 5 + width(d));
            let wide = usize::from(r.depth) * 2 + width(&r.label) + detail;
            assert!(wide <= 31, "{wide}: {:?} {:?}", r.label, r.detail);
        }
        ROOM.set(LIST);
        assert!(matches!(a.tick(), Tick::Retarget));
        assert_eq!(a.layout().len(), before);
        assert_eq!(a.at(a.initial_sel()), At::Person(0));
    }

    /// What GitHub answered for dotfiles on 2026-12-03, trimmed of nothing.
    fn measured() -> serde_json::Value {
        serde_json::json!({"data":{"repository":{
            "description":"Terminal / Editor config for any Bash Shell. One \"make install\" on Linux.",
            "isFork":false,"isArchived":false,
            "visibility":"PUBLIC","viewerPermission":"ADMIN",
            "stargazerCount":0,"forkCount":1,"watchers":{"totalCount":0},
            "licenseInfo":{"name":"MIT License","spdxId":"MIT"},
            "pushedAt":"2026-12-03T09:00:00Z","defaultBranchRef":{"name":"main"},
            "latestRelease":null,
            "repositoryTopics":{"nodes":[{"topic":{"name":"bashrc"}},
                {"topic":{"name":"dependency-managment"}},{"topic":{"name":"dotfiles"}}]},
            "languages":{"totalSize":466964,"edges":[
                {"size":270246,"node":{"name":"Shell","color":"#89e051"}},
                {"size":99868,"node":{"name":"Lua","color":"#000080"}},
                {"size":75305,"node":{"name":"Rust","color":"#dea584"}},
                {"size":17444,"node":{"name":"Makefile","color":"#427819"}},
                {"size":4101,"node":{"name":"TypeScript","color":"#3178c6"}}]}}}})
    }

    fn people() -> serde_json::Value {
        serde_json::json!([
            {"login":"roest1","avatar_url":"https://avatars.githubusercontent.com/u/95721769?v=4",
             "contributions":570,"type":"User"},
            {"login":"dependabot[bot]","avatar_url":"https://avatars.githubusercontent.com/in/29110?v=4",
             "contributions":7,"type":"Bot"}
        ])
    }

    fn screen(info: Option<Got>, people_got: Option<Got>) -> About {
        let fetch = Arc::new(Fetcher::new(""));
        let mut a = About::open(SLUG, Path::new("/nonexistent"), fetch.clone());
        if let Some(g) = info {
            fetch.seed(about_req(SLUG), g);
        }
        if let Some(g) = people_got {
            fetch.seed(contributors_req(SLUG), g);
        }
        a.sync();
        a
    }

    fn full() -> About {
        screen(
            Some(Got::Json(Arc::new(measured()))),
            Some(Got::Json(Arc::new(people()))),
        )
    }

    fn text(row: &Row) -> String {
        format!("{} {}", row.label, row.detail.clone().unwrap_or_default())
    }

    /// Rule 1: a placeholder or error row is a row, and the walk agrees with
    /// what is drawn in every shape — including the waiting, failed and empty
    /// ones, and with groups closed.
    #[test]
    fn rows_and_at_agree_in_every_shape() {
        let failed = || Some(Got::Failed("HTTP 502".into()));
        let mut shapes = vec![
            screen(None, None),
            screen(failed(), failed()),
            screen(Some(Got::Json(Arc::new(measured()))), failed()),
            screen(None, Some(Got::Json(Arc::new(serde_json::json!([]))))),
            full(),
        ];
        let mut bare = measured();
        let repo = &mut bare["data"]["repository"];
        for gone in ["description", "licenseInfo", "pushedAt", "defaultBranchRef"] {
            repo[gone] = serde_json::Value::Null;
        }
        repo["repositoryTopics"]["nodes"] = serde_json::json!([]);
        repo["languages"] = serde_json::json!({"totalSize": 0, "edges": []});
        shapes.push(screen(Some(Got::Json(Arc::new(bare))), None));
        for a in &mut shapes {
            let rows = a.rows();
            let layout = a.layout();
            assert_eq!(rows.len(), layout.len());
            for (i, (row, at)) in rows.iter().zip(&layout).enumerate() {
                assert_eq!(a.at(i), *at);
                let lands = !matches!(at, At::Nothing | At::More(..));
                assert_eq!(row.selectable, lands, "row {i}: {at:?}");
            }
        }
    }

    /// Rule 8: a failed call says so, on a row, rather than looking like a
    /// repository with nothing to say.
    #[test]
    fn a_failure_is_said_not_shown_as_empty() {
        let mut a = screen(
            Some(Got::Failed("HTTP 502".into())),
            Some(Got::Failed("HTTP 403: too large to list".into())),
        );
        let rows: Vec<String> = a.rows().iter().map(text).collect();
        assert!(
            rows.iter()
                .any(|r| r.contains("could not read") && r.contains("502")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("could not list") && r.contains("403")),
            "{rows:?}"
        );
    }

    /// A GraphQL answer with no repository in it is a reason, not a blank.
    #[test]
    fn no_repository_in_the_answer_is_an_error() {
        let a = screen(
            Some(Got::Json(Arc::new(
                serde_json::json!({"data":{"repository":null}}),
            ))),
            None,
        );
        assert!(matches!(&a.info, Maybe::Cannot(w) if w.contains("no such repository")));
    }

    #[test]
    fn the_measured_answer_reads_as_github_shows_it() {
        let mut a = full();
        let rows: Vec<String> = a
            .rows()
            .iter()
            .map(|r| crate::paint::unstyled(&text(r)))
            .collect();
        let has = |want: &str| assert!(rows.iter().any(|r| r.contains(want)), "{want}: {rows:#?}");
        assert!(rows[0].contains("Terminal / Editor config"));
        has("public");
        has("MIT");
        has("main \u{b7} ");
        has("\u{1f374} 1");
        has("Shell 57.9%");
        has("dependency-managment");
        has("2 contributors");
        assert!(rows
            .iter()
            .any(|r| r.contains("roest1") && r.contains("570 commits")));
    }

    /// Every row fits the column it is laid out for, whatever the words are.
    #[test]
    fn nothing_in_the_list_is_cut() {
        let mut v = measured();
        let repo = &mut v["data"]["repository"];
        repo["stargazerCount"] = 212_669.into();
        repo["latestRelease"] = serde_json::json!({"tagName": "v2.4.0"});
        let mut a = screen(
            Some(Got::Json(Arc::new(v))),
            Some(Got::Json(Arc::new(people()))),
        );
        for r in a.rows().iter().filter(|r| r.depth == 0) {
            assert!(width(&r.label) <= LIST, "{:?}", r.label);
        }
    }

    /// The counts are on one row and nowhere else.
    #[test]
    fn the_counts_appear_once() {
        let mut a = full();
        let n = a
            .rows()
            .iter()
            .filter(|r| r.label.contains('\u{1f374}'))
            .count();
        assert_eq!(n, 1);
    }

    /// Rule 2 and rule 4 over every item every menu here can build.
    #[test]
    fn every_edit_names_the_repo_and_asks_first() {
        let a = full();
        let info = a.got_info().unwrap();
        let menus = [a.description_menu(info), a.topics_menu(info)];
        let mut seen = 0;
        for m in &menus {
            for item in m.items() {
                let argv = check::argv_of(item).expect("every item runs something");
                assert!(check::names_repo(argv, SLUG), "{:?}: {argv:?}", item.label);
                assert!(
                    check::asks_first(item.asks, argv),
                    "{:?}: {argv:?}",
                    item.label
                );
                seen += 1;
            }
        }
        // Edit and clear; add, and remove each of the three.
        assert_eq!(seen, 6);
    }

    /// An empty argument is invisible in a confirm, so clearing says `=`.
    #[test]
    fn clearing_the_description_is_readable_in_the_confirm() {
        let a = full();
        let m = a.description_menu(a.got_info().unwrap());
        let clear = &m.items()[1];
        assert_eq!(
            check::argv_of(clear).unwrap(),
            &vec!["gh", "repo", "edit", SLUG, "--description="]
        );
    }

    #[test]
    fn without_admin_nothing_opens_an_edit() {
        let mut v = measured();
        v["data"]["repository"]["viewerPermission"] = "WRITE".into();
        let mut a = screen(Some(Got::Json(Arc::new(v))), None);
        for at in [At::Description, At::Topics] {
            let row = a.row_of(at);
            assert!(matches!(a.on_action(Action::Activate, row), Flow::Dirty));
            assert!(a.status.contains("needs admin"));
        }
    }

    fn readme_file(name: &str, text: &str) -> Got {
        Got::Json(Arc::new(serde_json::json!({
            "name": name, "path": name, "encoding": "base64",
            "content": STANDARD.encode(text) + "\n",
        })))
    }

    impl About {
        fn row_of(&self, at: At) -> usize {
            self.layout().iter().position(|a| *a == at).unwrap()
        }
    }

    fn pane_text(a: &mut About, at: At) -> String {
        let row = a.row_of(at);
        crate::paint::unstyled(&a.pane(row, 60, 30).lines.join("\n"))
    }

    /// Waiting, there, absent and failed are four different panes.
    #[test]
    fn the_readme_is_beside_the_list_in_every_state() {
        let mut a = full();
        assert!(pane_text(&mut a, At::Description).contains("asking github"));
        a.fetch.seed(
            readme_req(SLUG),
            readme_file("README.md", "# Dotfiles\n\nHi.\n"),
        );
        a.sync();
        assert!(pane_text(&mut a, At::Topics).contains("Dotfiles\n\nHi."));
        a.fetch.seed(
            readme_req(SLUG),
            Got::Failed("gh: Not Found (HTTP 404)".into()),
        );
        a.sync();
        assert!(pane_text(&mut a, At::People).contains("no README"));
        a.fetch
            .seed(readme_req(SLUG), Got::Failed("HTTP 502".into()));
        a.sync();
        assert!(pane_text(&mut a, At::Description).contains("502"));
    }

    /// A 404 for a repository nobody here can read is not "no README".
    #[test]
    fn a_missing_repository_does_not_read_as_a_missing_readme() {
        let mut a = screen(Some(Got::Failed("no such repository".into())), None);
        a.fetch.seed(
            readme_req(SLUG),
            Got::Failed("gh: Not Found (HTTP 404)".into()),
        );
        a.sync();
        assert!(matches!(a.readme.readme, Maybe::Cannot(_)));
    }

    /// Opening a repository on another tab must not ask for its README.
    #[test]
    fn the_readme_is_asked_for_by_the_pane_that_shows_it() {
        let mut a = full();
        assert!(!a.readme.asked);
        pane_text(&mut a, At::Langs);
        assert!(!a.readme.asked);
        pane_text(&mut a, At::Description);
        assert!(a.readme.asked);
    }

    #[test]
    fn the_avatar_is_asked_of_the_avatar_host_only() {
        let a = full();
        let p = &a.got_people()[0];
        assert_eq!(
            p.face(),
            Some(Req::Image {
                url: "https://avatars.githubusercontent.com/u/95721769?v=4&s=96".into()
            })
        );
        let elsewhere = Person {
            login: "x".into(),
            avatar_url: "https://api.github.com/user".into(),
            contributions: 1,
            kind: "User".into(),
        };
        assert_eq!(elsewhere.face(), None);
    }

    /// Kitty is sent PNG. Bytes that will not decode are not sent as they
    /// came, square or not a PNG at all; the name is still there.
    #[test]
    fn an_avatar_that_will_not_decode_shows_no_picture() {
        let mut a = full();
        let row = a.row_of(At::Person(0));
        assert!(a.pane(row, 60, 30).image.is_none());
        let face = a.got_people()[0].face().unwrap();
        a.fetch
            .seed(face, Got::Bytes(Arc::new(vec![0x89, b'P', b'N', b'G'])));
        a.sync();
        let pane = a.pane(row, 60, 30);
        assert!(pane.image.is_none());
        assert!(
            pane.lines[0].contains(&a.got_people()[0].login),
            "{:?}",
            pane.lines
        );
    }

    /// The blocks always fill the bar, and the smallest language still gets
    /// one — github.com draws TypeScript's 0.9% and so does this.
    #[test]
    fn the_bar_fills_its_width_and_drops_no_language() {
        let sizes = [270246, 99868, 75305, 17444, 4101];
        for width in [8, 30, 48, 60] {
            let b = blocks(&sizes, width);
            assert_eq!(b.iter().sum::<usize>(), width, "{width}: {b:?}");
            assert!(b.iter().all(|&n| n >= 1), "{width}: {b:?}");
            assert!(b[0] >= b[1] && b[1] >= b[2], "{width}: {b:?}");
        }
        assert_eq!(blocks(&[], 10), Vec::<usize>::new());
        assert_eq!(blocks(&[0, 0], 10), vec![0, 0]);
    }

    #[test]
    fn counts_are_compact_as_github_prints_them() {
        assert_eq!(compact(1011), "1011");
        assert_eq!(compact(18_712), "18.7k");
        assert_eq!(compact(20_000), "20k");
        assert_eq!(compact(212_669), "212k");
    }

    /// Every one of linguist's colours has to be seen on a dark terminal, the
    /// pure ones included.
    #[test]
    fn dark_colours_are_lightened_and_light_ones_left_alone() {
        for c in [[0, 0, 0], [0, 0, 0x80], [0, 0, 255], [255, 0, 0]] {
            let [r, g, b] = on_dark(c);
            assert!(r as u32 + g as u32 + b as u32 > 200, "{c:?}");
        }
        assert_eq!(on_dark([0x89, 0xe0, 0x51]), [0x89, 0xe0, 0x51]);
        assert_eq!(hex("#89e051"), Some([0x89, 0xe0, 0x51]));
        assert_eq!(hex("89e051"), None);
    }

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        out
    }

    /// A circle, as github.com crops one: the corners are transparent, the
    /// middle is the picture, and the canvas is the shape it was asked for.
    #[test]
    fn an_avatar_is_cut_to_a_circle_in_the_box_it_is_drawn_in() {
        let red = RgbaImage::from_pixel(40, 40, image::Rgba([200, 30, 30, 255]));
        for (w, h) in [(96, 96), (20, 22), (24, 22)] {
            let out = image::load_from_memory(&disc(red.clone(), w, h).unwrap())
                .unwrap()
                .to_rgba8();
            assert_eq!(out.dimensions(), (w, h));
            assert_eq!(out.get_pixel(0, 0).0[3], 0, "corner of {w}x{h}");
            assert_eq!(out.get_pixel(w - 1, h - 1).0[3], 0);
            assert_eq!(out.get_pixel(w / 2, h / 2).0, [200, 30, 30, 255]);
        }
    }

    #[test]
    fn the_pane_shows_the_circle_once_the_avatar_is_cut() {
        let mut a = full();
        let face = a.got_people()[0].face().unwrap();
        let photo = png(&RgbaImage::from_pixel(
            96,
            96,
            image::Rgba([10, 120, 200, 255]),
        ));
        a.fetch.seed(face, Got::Bytes(Arc::new(photo.clone())));
        a.sync();
        let row = a.row_of(At::Person(0));
        let shown = a.pane(row, 60, 30).image.expect("a picture").png;
        assert_ne!(shown, photo, "still the square");
        let img = image::load_from_memory(&shown).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
    }

    /// Every block lights, in order, and the last one lights when the
    /// timeline says the animation ends.
    #[test]
    fn the_bar_lights_from_nothing_to_whole() {
        let counts = [20, 8, 6, 2, 1];
        let all: usize = counts.iter().sum();
        assert_eq!(lit_at(&counts, 0), 1);
        assert_eq!(lit_at(&counts, lit_ms(&counts)), all);
        assert!(lit_at(&counts, lit_ms(&counts) - 1) < all);
        let mut last = 0;
        for ms in (0..=lit_ms(&counts)).step_by(16) {
            let n = lit_at(&counts, ms);
            assert!(n >= last);
            last = n;
        }
        // The beat: the second language waits after the first is whole.
        let first_whole = (counts[0] as u128 - 1) * BLOCK_MS;
        assert_eq!(lit_at(&counts, first_whole + BEAT_MS - 1), counts[0]);
    }

    #[test]
    fn unlit_blocks_are_drawn_dim_so_the_bar_keeps_its_length() {
        let a = full();
        let langs = a.got_info().unwrap().langs();
        let counts = [3, 2, 1, 1, 1];
        let half = crate::paint::unstyled(&bar(langs, &counts, 4));
        assert_eq!(half.chars().count(), 8);
        // Lua half lit, then three languages not lit at all: one dim run each.
        assert_eq!(bar(langs, &counts, 4).matches(UNLIT).count(), 4);
    }

    /// It lights on arriving at the languages and stops when the cursor leaves.
    #[test]
    fn the_bar_animates_on_arrival_only() {
        let mut a = full();
        let head = a.row_of(At::Langs);
        a.focus(head);
        assert!(a.bar_from.is_some());
        a.focus(a.row_of(At::Description));
        assert!(a.bar_from.is_none());
    }

    /// The left-pane language bar animates on open and on switching back to
    /// About, while keeping its constant `■` block width unchanged.
    #[test]
    fn the_list_language_bar_animates_on_open_and_tab_switch() {
        let mut a = full();
        assert!(a.list_bar_from.is_some());
        let rows = a.rows();
        let lang_row = &rows[a.row_of(At::Langs)];
        let plain = crate::paint::unstyled(&lang_row.label);
        let squares = plain.chars().filter(|&c| c == '\u{25a0}').count();
        assert_eq!(squares, LIST - ICON);

        a.list_bar_from = None;
        let enter = Arc::clone(&a.tab_enter);
        enter.store(true, Ordering::Relaxed);
        assert!(matches!(a.tick(), Tick::Changed));
        assert!(a.list_bar_from.is_some());
    }

    /// `-f`, so a repository named like a number or a boolean stays a string.
    #[test]
    fn owner_and_name_are_sent_as_strings() {
        let Req::Cmd { args } = about_req("roest1/123") else {
            panic!("a gh command")
        };
        assert!(args.windows(2).any(|w| w == ["-f", "name=123"]), "{args:?}");
        assert!(!args.iter().any(|a| a == "-F"));
    }

    #[test]
    fn community_standards_pane_shows_bar_and_checklist_on_metadata_rows() {
        let mut a = full();
        // Waiting state
        assert!(pane_text(&mut a, At::Facts).contains("asking github"));
        assert!(a.community_asked);
        // Loaded state
        a.fetch.seed(
            community_req(SLUG),
            Got::Json(Arc::new(serde_json::json!({
                "health_percentage": 85,
                "description": "Dotfiles",
                "files": {
                    "code_of_conduct": {"name": "Contributor Covenant"},
                    "contributing": {"url": "https://example.com"},
                    "issue_template": {"url": "https://example.com"},
                    "pull_request_template": null,
                    "license": {"spdx_id": "MIT"},
                    "readme": {"url": "https://example.com"}
                }
            }))),
        );
        a.sync();
        let txt = pane_text(&mut a, At::Counts);
        assert!(txt.contains("community standards"), "{txt}");
        assert!(txt.contains("85%"), "{txt}");
        assert!(txt.contains("\u{2713} License"), "{txt}");
        assert!(txt.contains("\u{25cb} Pull request template"), "{txt}");
        assert_eq!(
            a.url(a.row_of(At::Facts)),
            format!("https://github.com/{SLUG}/community")
        );

        // Failure state stays distinct from empty/waiting
        a.fetch.seed(
            community_req(SLUG),
            Got::Failed("HTTP 404: private repo".into()),
        );
        a.sync();
        assert!(pane_text(&mut a, At::Facts).contains("private repo"));
    }

    #[test]
    fn actions_analytics_computes_all_six_metrics_and_renders_donut() {
        let mut a = full();
        let run1: Run = serde_json::from_value(serde_json::json!({
            "id": 101,
            "name": "ci",
            "display_title": "Test",
            "head_branch": "main",
            "head_sha": "abcdef1",
            "event": "push",
            "status": "completed",
            "conclusion": "success",
            "html_url": "https://github.com/roest1/dotfiles/actions/runs/101",
            "created_at": "2026-12-03T10:00:00Z",
            "run_started_at": "2026-12-03T10:00:10Z",
            "updated_at": "2026-12-03T10:03:10Z",
            "run_number": 10,
            "run_attempt": 1,
            "actor": {"login": "roest1"}
        }))
        .unwrap();
        let run2: Run = serde_json::from_value(serde_json::json!({
            "id": 102,
            "name": "ci",
            "display_title": "Fail",
            "head_branch": "feat",
            "head_sha": "abcdef2",
            "event": "pull_request",
            "status": "completed",
            "conclusion": "failure",
            "html_url": "https://github.com/roest1/dotfiles/actions/runs/102",
            "created_at": "2026-12-03T11:00:00Z",
            "run_started_at": "2026-12-03T11:00:20Z",
            "updated_at": "2026-12-03T11:02:20Z",
            "run_number": 11,
            "run_attempt": 1,
            "actor": {"login": "roest1"}
        }))
        .unwrap();
        let job_ok: Job = serde_json::from_value(serde_json::json!({
            "id": 1010,
            "name": "rust",
            "status": "completed",
            "conclusion": "success",
            "created_at": "2026-12-03T10:00:00Z",
            "started_at": "2026-12-03T10:00:10Z",
            "completed_at": "2026-12-03T10:03:10Z",
            "runner_name": "ubuntu",
            "html_url": null,
            "steps": []
        }))
        .unwrap();
        let job_fail: Job = serde_json::from_value(serde_json::json!({
            "id": 1020,
            "name": "rust",
            "status": "completed",
            "conclusion": "failure",
            "created_at": "2026-12-03T11:00:00Z",
            "started_at": "2026-12-03T11:00:20Z",
            "completed_at": "2026-12-03T11:01:20Z",
            "runner_name": "ubuntu",
            "html_url": null,
            "steps": []
        }))
        .unwrap();

        a.fetch
            .seed(actions_runs_req(), Got::Runs(Arc::new(vec![run1, run2])));
        a.fetch.seed(
            Req::Jobs {
                run: 101,
                attempt: 1,
                persist: true,
            },
            Got::Jobs(Arc::new(vec![job_ok])),
        );
        a.fetch.seed(
            Req::Jobs {
                run: 102,
                attempt: 1,
                persist: true,
            },
            Got::Jobs(Arc::new(vec![job_fail])),
        );
        a.sync();

        let row = a.row_of(At::Actions);
        a.focus(row);
        assert!(a.pie_from.is_some());
        let pane = a.pane(row, 80, 30);
        let img = pane.image.expect("actions donut png");
        let decoded = image::load_from_memory(&img.png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (PIE_PX, PIE_PX));
        let txt = crate::paint::unstyled(&pane.lines.join("\n"));
        assert!(txt.contains("total minutes"), "{txt}");
        assert!(txt.contains("4.0 min"), "{txt}");
        assert!(txt.contains("total job runs"), "{txt}");
        assert!(txt.contains("2 across 2 runs"), "{txt}");
        assert!(txt.contains("avg job time"), "{txt}");
        assert!(txt.contains("2m0s"), "{txt}");
        assert!(txt.contains("avg job queue time"), "{txt}");
        assert!(txt.contains("15s"), "{txt}");
        assert!(txt.contains("job failure rate"), "{txt}");
        assert!(txt.contains("50.0%"), "{txt}");
        assert!(txt.contains("failed job usage"), "{txt}");
        assert!(txt.contains("1.0 min"), "{txt}");
        assert_eq!(a.url(row), format!("https://github.com/{SLUG}/actions"));
    }

    #[test]
    fn contributor_insights_handles_computing_and_renders_gradient_charts() {
        let mut a = full();
        let row = a.row_of(At::Person(0));
        // HTTP 202 empty object => computing notice, not an error.
        a.fetch
            .seed(stats_req(SLUG), Got::Json(Arc::new(serde_json::json!({}))));
        a.sync();
        let txt = pane_text(&mut a, At::Person(0));
        assert!(txt.contains("computing insights"), "{txt}");

        // Ready weekly stats => gradient spline PNG + summary.
        a.fetch.seed(
            stats_req(SLUG),
            Got::Json(Arc::new(serde_json::json!([
                {
                    "author": {"login": "roest1"},
                    "total": 42,
                    "weeks": [
                        {"w": 1700000000, "a": 120, "d": 30, "c": 4},
                        {"w": 1700604800, "a": 850, "d": 210, "c": 16},
                        {"w": 1701209600, "a": 400, "d": 90, "c": 12},
                        {"w": 1701814400, "a": 620, "d": 140, "c": 10}
                    ]
                }
            ]))),
        );
        a.sync();
        let pane = a.pane(row, 80, 30);
        let img = pane.image.expect("contributor chart png");
        let decoded = image::load_from_memory(&img.png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (CHART_W, CHART_H));
        let txt = crate::paint::unstyled(&pane.lines.join("\n"));
        assert!(txt.contains("+1990"), "{txt}");
        assert!(txt.contains("-470"), "{txt}");
        assert!(txt.contains("peak week: 16 commits"), "{txt}");
    }

    fn run_row(id: u64, attempt: u32, created: &str) -> Run {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "ci", "display_title": "T", "head_branch": "main",
            "head_sha": "a", "event": "push", "status": "completed",
            "conclusion": "success", "html_url": "https://github.com/x",
            "created_at": created, "run_started_at": created, "updated_at": created,
            "run_number": 1, "run_attempt": attempt, "actor": null
        }))
        .unwrap()
    }

    fn job_row(created: &str, started: &str, completed: &str) -> Job {
        serde_json::from_value(serde_json::json!({
            "id": 1, "name": "j", "status": "completed", "conclusion": "success",
            "created_at": created, "started_at": started, "completed_at": completed,
            "runner_name": null, "html_url": null, "steps": []
        }))
        .unwrap()
    }

    /// Jobs that could not be read said "loading" for as long as you looked.
    #[test]
    fn jobs_that_could_not_be_read_are_not_loading() {
        let mut a = full();
        let jobs = |run| Req::Jobs {
            run,
            attempt: 1,
            persist: true,
        };
        let runs = vec![
            run_row(1, 1, "2026-12-03T10:00:00Z"),
            run_row(2, 1, "2026-12-03T10:00:00Z"),
        ];
        a.fetch.seed(actions_runs_req(), Got::Runs(Arc::new(runs)));
        a.fetch.seed(jobs(1), Got::Failed("HTTP 502".into()));
        a.sync();
        assert!(pane_text(&mut a, At::Actions).contains("loading"));
        a.fetch.seed(jobs(2), Got::Failed("HTTP 502".into()));
        a.sync();
        let txt = pane_text(&mut a, At::Actions);
        assert!(txt.contains("2 of 2 runs") && txt.contains("502"), "{txt}");
        assert!(!txt.contains("loading"), "{txt}");
        // One of the two: what there is, and what is missing from it.
        let job = job_row(
            "2026-12-03T10:00:00Z",
            "2026-12-03T10:00:05Z",
            "2026-12-03T10:01:00Z",
        );
        a.fetch.seed(jobs(2), Got::Jobs(Arc::new(vec![job])));
        a.sync();
        let txt = pane_text(&mut a, At::Actions);
        assert!(
            txt.contains("1 of 2 runs") && txt.contains("passed 1"),
            "{txt}"
        );
        assert!(!txt.contains("loading"), "{txt}");
    }

    /// A rerun two days on, picked up five seconds after it was asked for. From
    /// the run's own time it had queued for two days.
    #[test]
    fn a_job_queues_from_when_it_was_created_not_its_run() {
        let runs = [run_row(1, 2, "2026-12-01T10:00:00Z")];
        let job = job_row(
            "2026-12-03T10:00:00Z",
            "2026-12-03T10:00:05Z",
            "2026-12-03T10:01:00Z",
        );
        let jobs = HashMap::from([(1, Arc::new(vec![job]))]);
        assert_eq!(
            ActionsMetrics::compute(&runs, &jobs).avg_queue_secs(),
            Some(5)
        );
    }

    /// Each refusal landed, and landing asked again: ten runs, back to back, for
    /// as long as About was open. `r` is what asks again.
    #[test]
    fn jobs_that_were_refused_are_asked_for_again_by_r_alone() {
        let mut a = full();
        let mut live = run_row(2, 1, "2026-12-03T10:00:00Z");
        live.status = Some("in_progress".into());
        live.conclusion = None;
        let runs = vec![run_row(1, 1, "2026-12-03T10:00:00Z"), live];
        let (done, live) = (jobs_req(&runs[0]), jobs_req(&runs[1]));
        let job = job_row(
            "2026-12-03T10:00:00Z",
            "2026-12-03T10:00:05Z",
            "2026-12-03T10:01:00Z",
        );
        let land = |a: &mut About, refuse: bool| {
            let n = crate::gh::probe::land(|_, req, _| match req {
                Req::Jobs { .. } if refuse => Got::Failed("HTTP 403".into()),
                Req::Jobs { .. } => Got::Jobs(Arc::new(vec![job.clone()])),
                Req::Runs { .. } => Got::Runs(Arc::new(runs.clone())),
                _ => Got::Json(Arc::new(measured())),
            });
            a.tick();
            pane_text(a, At::Actions);
            n
        };
        pane_text(&mut a, At::Actions);
        land(&mut a, true);
        assert!(a.fetch.flying(&done) && a.fetch.flying(&live));
        land(&mut a, true);
        assert_eq!(land(&mut a, true), 0, "a refusal was asked about again");

        a.refresh();
        assert!(a.fetch.flying(&done) && a.fetch.flying(&live));
        land(&mut a, false);
        land(&mut a, false);
        // Known for good, and known for now.
        a.refresh();
        assert!(!a.fetch.flying(&done) && a.fetch.flying(&live));
    }

    /// GitHub has no community profile of a fork and answers 404. That error
    /// was the pane, on the two rows whose pane had been the README.
    #[test]
    fn a_fork_shows_its_readme_where_it_has_no_community_profile() {
        let mut a = full();
        let mut fork = measured();
        fork["data"]["repository"]["isFork"] = true.into();
        a.fetch.seed(about_req(SLUG), Got::Json(Arc::new(fork)));
        a.fetch.seed(
            readme_req(SLUG),
            readme_file("README.md", "Hi from the fork.\n"),
        );
        a.sync();
        for at in [At::Facts, At::Counts] {
            a.focus(a.row_of(at));
            assert!(pane_text(&mut a, at).contains("Hi from the fork."));
            assert!(!a.footer().contains("community"), "{}", a.footer());
            assert_eq!(a.url(a.row_of(at)), format!("https://github.com/{SLUG}"));
        }
        assert!(
            !a.fetch.flying(&community_req(SLUG)),
            "asked for all the same"
        );
    }

    /// `r` emptied the charts, the next frame drew the old weeks again, and the
    /// new ones were not drawn until the `r` after.
    #[test]
    fn a_contributors_chart_is_of_the_weeks_that_are_in() {
        let mut a = full();
        let row = a.row_of(At::Person(0));
        let chart = |a: &mut About| a.pane(row, 80, 30).image.expect("a chart").png;
        let weeks_in = |a: &mut About, commits: [u64; 3]| {
            let weeks = commits.map(|c| serde_json::json!({"w": 1, "a": 2, "d": 8, "c": c}));
            let stats =
                serde_json::json!([{"author": {"login": "roest1"}, "total": 1, "weeks": weeks}]);
            a.fetch.seed(stats_req(SLUG), Got::Json(Arc::new(stats)));
            a.sync();
        };
        weeks_in(&mut a, [1, 2, 3]);
        let before = chart(&mut a);
        a.refresh();
        // Drawn while the new ones are on their way.
        assert_eq!(chart(&mut a), before);
        weeks_in(&mut a, [9, 1, 4]);
        assert_ne!(chart(&mut a), before);
    }
}
