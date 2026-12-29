//! What is this pull request, and what stands between it and merging?
//!
//! One `gh api graphql` for everything github.com's merge box shows: each
//! check, the review decision and how many approvals the rules ask for, how
//! far the branch is behind its base, whether auto-merge is on, and the
//! repository's merge settings. REST has no review decision, and the rest is
//! five requests there.
//!
//! The pull request's menu and the merge screen both read it through `Reader`
//! and draw it with `facts`, so the two cannot disagree about a pull request.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::gh::{Fetcher, Maybe, Req};
use crate::menu::Writes;
use crate::model::Verdict;
use crate::paint::{idx, BOLD, DIM, GRN, GRY, OFF, PUR, RED, YEL};
use crate::sync::Clock;

/// `$head` is `refs/pull/N/head`, which the base repository has for every
/// pull request, a fork's too: so behind and ahead need no branch name, and
/// the screen opened from Branches asks the same thing as the one opened from
/// the list. 100 checks is GitHub's page; `totalCount` says when there are more.
const QUERY: &str = "query($owner:String!,$name:String!,$number:Int!,$head:String!){\
repository(owner:$owner,name:$name){\
mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed deleteBranchOnMerge \
autoMergeAllowed allowUpdateBranch viewerCanAdminister \
pullRequest(number:$number){number title body state isDraft mergeable mergeStateStatus \
reviewDecision createdAt additions deletions changedFiles author{login} \
headRefName headRefOid baseRefName \
viewerCanUpdateBranch viewerCanEnableAutoMerge viewerCanDisableAutoMerge viewerCanMergeAsAdmin \
autoMergeRequest{mergeMethod enabledBy{login}} \
latestOpinionatedReviews(first:30){nodes{state author{login}}} \
baseRef{compare(headRef:$head){aheadBy behindBy} \
branchProtectionRule{requiredApprovingReviewCount} \
rules(first:50){nodes{type parameters{... on PullRequestParameters{requiredApprovingReviewCount}}}}} \
commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){totalCount nodes{__typename \
... on CheckRun{databaseId startedAt name status conclusion isRequired(pullRequestNumber:$number) \
checkSuite{workflowRun{workflow{name}}}} \
... on StatusContext{context state isRequired(pullRequestNumber:$number)}}}}}}}}}}";

/// The one request. `-f` for the names, as `about_req` says; `-F` for the
/// number, which the query takes as an `Int`.
pub fn req(repo: &str, number: u64) -> Req {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    Req::Cmd {
        args: vec![
            "api".into(),
            "graphql".into(),
            "-f".into(),
            format!("owner={owner}"),
            "-f".into(),
            format!("name={name}"),
            "-F".into(),
            format!("number={number}"),
            "-f".into(),
            format!("head=refs/pull/{number}/head"),
            "-f".into(),
            format!("query={QUERY}"),
        ],
    }
}

/// The head commit's check runs, from REST: the half of the answer that changes
/// by the second. It takes an `ETag`, and GraphQL does not, so asked every
/// second it costs nothing while nothing changes. It has no commit statuses,
/// and does not say which checks are required.
pub fn runs_req(repo: &str, head: &str) -> Req {
    Req::Json {
        path: format!("repos/{repo}/commits/{head}/check-runs?per_page=100"),
    }
}

/// The repository's merge settings, as its Settings page has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub merge_commit: bool,
    pub squash: bool,
    pub rebase: bool,
    pub delete_branch_on_merge: bool,
    /// "Allow auto-merge".
    pub auto_merge: bool,
    /// "Always suggest updating pull request branches".
    pub suggests_update: bool,
    pub admin: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Open,
    Closed,
    Merged,
}

/// One check run or commit status on the head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// `workflow / job` for a check run, the context for a status.
    pub name: String,
    pub verdict: Verdict,
    /// Whether a rule on the base branch asks for it.
    pub required: bool,
    /// The check run's number, which REST has too. `None` for a commit status.
    pub id: Option<u64>,
    pub started: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub login: String,
    pub approved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auto {
    pub method: String,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: State,
    pub draft: bool,
    /// `MERGEABLE`, `CONFLICTING` or `UNKNOWN`. Unknown is GitHub's first
    /// answer for a pull request it has not looked at lately: it works the
    /// real one out in the background and says it the next time it is asked.
    pub mergeable: String,
    /// `CLEAN`, `BLOCKED`, `BEHIND`, `DIRTY`, `UNSTABLE`, `HAS_HOOKS`, `DRAFT`
    /// or `UNKNOWN`.
    pub merge_state: String,
    /// `APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED`, or nothing where no
    /// rule asks for a review.
    pub review: Option<String>,
    pub author: String,
    pub created_at: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    pub files: u64,
    pub head: String,
    pub head_oid: String,
    pub base: String,
    /// GitHub's word that the viewer may update the branch. True for one with
    /// conflicts too (measured 2026-12-22), where the update would fail, so
    /// `Answer::offers_update` is what a screen asks.
    pub can_update: bool,
    pub can_auto: bool,
    pub can_stop_auto: bool,
    /// GitHub's word that the viewer may merge past the rules, where it is
    /// true. False says nothing: see `Answer::offers_bypass`.
    pub can_bypass: bool,
    pub auto: Option<Auto>,
    /// Each reviewer's latest approval or request for changes.
    pub reviews: Vec<Review>,
    /// Approvals the base branch's rules ask for, where they can be read: a
    /// classic branch protection is hidden from anyone who is not an admin.
    pub needed: Option<u32>,
    /// Commits the base has that the head does not, and the other way round.
    /// `None` where the base branch is gone.
    pub behind: Option<u32>,
    pub ahead: Option<u32>,
    pub checks: Vec<Check>,
    /// Checks there are, which is more than `checks` past GitHub's page.
    pub checks_total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub policy: Policy,
    pub pull: Pull,
}

/// What GitHub would do with a plain merge, sent now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plain {
    /// Merge it, or GitHub says a word this does not know, and its answer to
    /// the merge will say more than a guess here.
    Merges,
    Refused,
    /// `UNKNOWN`, or there is nothing open to merge. Neither of the other two:
    /// a screen waits for the answer.
    NotSaid,
}

/// Whether it can merge, in one word, and what is in the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub word: &'static str,
    pub colour: u8,
    pub plain: Plain,
    /// One line each. Empty for `ready`.
    pub why: Vec<String>,
}

impl Pull {
    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    /// GitHub has not said yet whether it can merge.
    pub fn undecided(&self) -> bool {
        self.is_open() && (self.mergeable == "UNKNOWN" || self.merge_state == "UNKNOWN")
    }

    pub fn conflicts(&self) -> bool {
        self.mergeable == "CONFLICTING" || self.merge_state == "DIRTY"
    }

    /// Held back by a rule on the base branch: a review, a check, or a branch
    /// that has to be up to date. What `--admin` merges past, for somebody
    /// who may. `BEHIND` counts: GitHub says that and not `BLOCKED` for one
    /// that is behind and has no review either (measured 2026-12-22), and
    /// offered only on `BLOCKED` the bypass went missing exactly there. No
    /// rule makes a conflict, and `--admin` does not merge past one.
    pub fn held(&self) -> bool {
        self.is_open()
            && !self.draft
            && !self.conflicts()
            && matches!(self.merge_state.as_str(), "BLOCKED" | "BEHIND")
    }

    fn approvals(&self) -> usize {
        self.reviews.iter().filter(|r| r.approved).count()
    }

    /// Approvals still missing, where the rules' count can be read.
    fn missing(&self) -> Option<usize> {
        let needed = self.needed? as usize;
        Some(needed.saturating_sub(self.approvals()))
    }

    fn review_line(&self) -> Option<String> {
        match self.review.as_deref() {
            Some("CHANGES_REQUESTED") => Some("changes were requested".into()),
            Some("REVIEW_REQUIRED") => Some(match self.missing() {
                Some(1) => "1 approval still required".into(),
                Some(n) if n > 1 => format!("{n} approvals still required"),
                // Enough approvals and still required: the rule wants one
                // from somebody in particular, a code owner.
                _ => "a review is still required".into(),
            }),
            _ => None,
        }
    }

    pub fn standing(&self) -> Standing {
        use Plain::{Merges, NotSaid, Refused};
        let say = |word, colour, plain, why: Vec<String>| Standing {
            word,
            colour,
            plain,
            why,
        };
        match self.state {
            State::Merged => return say("\u{1f7e3} merged", idx::GRY, NotSaid, vec![]),
            State::Closed => return say("closed", idx::GRY, NotSaid, vec![]),
            State::Open => {}
        }
        if self.draft || self.merge_state == "DRAFT" {
            return say(
                "draft",
                idx::GRY,
                Refused,
                vec!["a draft does not merge: mark it ready first".into()],
            );
        }
        if self.conflicts() {
            return say(
                "conflicts",
                idx::RED,
                Refused,
                vec![format!(
                    "it conflicts with {}: resolve that on the branch",
                    self.base
                )],
            );
        }
        if self.undecided() {
            return say(
                "checking",
                idx::DIM,
                NotSaid,
                vec!["github is working out whether it can merge".into()],
            );
        }
        match self.merge_state.as_str() {
            "CLEAN" | "HAS_HOOKS" => say("ready", idx::GRN, Merges, vec![]),
            "BEHIND" => {
                let mut why = vec![format!(
                    "{} has moved, and a rule wants this branch up to date",
                    self.base
                )];
                why.extend(self.review_line());
                say("behind", idx::YEL, Refused, why)
            }
            "UNSTABLE" => say(
                "checks",
                idx::YEL,
                Merges,
                vec!["it can merge: a check no rule asks for has not passed".into()],
            ),
            "BLOCKED" => {
                let mut why: Vec<String> = self.review_line().into_iter().collect();
                let named = |want: fn(Verdict) -> bool| -> Vec<&str> {
                    let hit = |c: &&Check| c.required && want(c.verdict);
                    self.checks
                        .iter()
                        .filter(hit)
                        .map(|c| c.name.as_str())
                        .collect()
                };
                let failed = named(|v| matches!(v, Verdict::Failed | Verdict::Cancelled));
                if !failed.is_empty() {
                    why.push(format!("a required check failed: {}", failed.join(", ")));
                }
                let running = named(|v| !v.done());
                if !running.is_empty() {
                    why.push(format!(
                        "a required check has not finished: {}",
                        running.join(", ")
                    ));
                }
                // An unresolved conversation, a required deployment, a check
                // that never reported: none of them is in this answer.
                if why.is_empty() {
                    why.push(format!("a rule on {} is not met", self.base));
                }
                say("blocked", idx::YEL, Refused, why)
            }
            _ => say("open", idx::DIM, Merges, vec![]),
        }
    }
}

impl Answer {
    /// Whether github.com would show "Update branch" here: the branch is
    /// behind and can be brought up without a conflict, and either the
    /// repository suggests updating or a rule wants the branch up to date.
    ///
    /// `gh pr update-branch` works without the setting. The row is kept to
    /// where GitHub has the button because a branch need not be up to date to
    /// merge, and offered everywhere it read as a step to take first.
    pub fn offers_update(&self) -> bool {
        let p = &self.pull;
        p.is_open()
            && p.can_update
            && !p.conflicts()
            && p.behind.unwrap_or(0) > 0
            && (self.policy.suggests_update || p.merge_state == "BEHIND")
    }

    /// Whether to offer merging past the rules: something a rule holds, for an
    /// admin or for somebody GitHub says may.
    ///
    /// Either, because neither is the whole answer. A ruleset's bypass list can
    /// name a role, a team or an app, which `viewerCanAdminister` knows nothing
    /// of. And `viewerCanMergeAsAdmin` was false on every blocked pull request
    /// of a ruleset with the admin role on its bypass list, whose owner merges
    /// past it (measured 2026-12-23): asked alone, it took the bypass away
    /// from the people who have one. An admin the list leaves out is offered a
    /// merge GitHub refuses, and is told why.
    pub fn offers_bypass(&self) -> bool {
        self.pull.held() && (self.policy.admin || self.pull.can_bypass)
    }
}

// ─── The answer as GitHub sends it ───────────────────────────────────────

#[derive(Deserialize)]
struct Wire {
    data: Option<WireData>,
}

#[derive(Deserialize)]
struct WireData {
    repository: Option<WireRepo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRepo {
    #[serde(default)]
    merge_commit_allowed: bool,
    #[serde(default)]
    squash_merge_allowed: bool,
    #[serde(default)]
    rebase_merge_allowed: bool,
    #[serde(default)]
    delete_branch_on_merge: bool,
    #[serde(default)]
    auto_merge_allowed: bool,
    #[serde(default)]
    allow_update_branch: bool,
    #[serde(default)]
    viewer_can_administer: bool,
    pull_request: Option<WirePull>,
}

#[derive(Deserialize)]
struct Login {
    #[serde(default)]
    login: String,
}

#[derive(Deserialize)]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
    #[serde(default, rename = "totalCount")]
    total_count: usize,
}

impl<T> Default for Nodes<T> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            total_count: 0,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAuto {
    #[serde(default)]
    merge_method: String,
    enabled_by: Option<Login>,
}

#[derive(Deserialize)]
struct WireReview {
    #[serde(default)]
    state: String,
    author: Option<Login>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCompare {
    #[serde(default)]
    ahead_by: u32,
    #[serde(default)]
    behind_by: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCount {
    required_approving_review_count: Option<u32>,
}

#[derive(Deserialize)]
struct WireRule {
    parameters: Option<WireCount>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireBase {
    compare: Option<WireCompare>,
    branch_protection_rule: Option<WireCount>,
    #[serde(default)]
    rules: Option<Nodes<WireRule>>,
}

#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct WireWorkflowRun {
    workflow: Option<Named>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSuite {
    workflow_run: Option<WireWorkflowRun>,
}

/// A check run and a commit status, which share a list and no field.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCheck {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    database_id: Option<u64>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    is_required: bool,
    #[serde(default)]
    check_suite: Option<WireSuite>,
}

#[derive(Deserialize)]
struct WireRollup {
    #[serde(default)]
    contexts: Nodes<WireCheck>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCommit {
    status_check_rollup: Option<WireRollup>,
}

#[derive(Deserialize)]
struct WireCommitNode {
    commit: WireCommit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePull {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    mergeable: String,
    #[serde(default)]
    merge_state_status: String,
    review_decision: Option<String>,
    created_at: Option<String>,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    changed_files: u64,
    author: Option<Login>,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    head_ref_oid: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    viewer_can_update_branch: bool,
    #[serde(default)]
    viewer_can_enable_auto_merge: bool,
    #[serde(default)]
    viewer_can_disable_auto_merge: bool,
    #[serde(default)]
    viewer_can_merge_as_admin: bool,
    auto_merge_request: Option<WireAuto>,
    #[serde(default)]
    latest_opinionated_reviews: Option<Nodes<WireReview>>,
    base_ref: Option<WireBase>,
    #[serde(default)]
    commits: Option<Nodes<WireCommitNode>>,
}

impl WireCheck {
    /// A status has a `state` and no `status`; a check run the other way.
    fn read(self) -> Check {
        let lower = |s: &Option<String>| s.as_deref().map(str::to_ascii_lowercase);
        if let Some(context) = self.context {
            let verdict = match self.state.as_deref() {
                Some("SUCCESS") => Verdict::Passed,
                Some("FAILURE" | "ERROR") => Verdict::Failed,
                // `PENDING`, `EXPECTED`, and whatever is added: not passed.
                _ => Verdict::Running,
            };
            return Check {
                name: crate::logs::plain(&context),
                verdict,
                required: self.is_required,
                id: None,
                started: None,
            };
        }
        let job = self.name.unwrap_or_default();
        let workflow = self
            .check_suite
            .and_then(|s| s.workflow_run)
            .and_then(|r| r.workflow)
            .map(|w| w.name)
            .filter(|w| !w.is_empty());
        let name = match workflow {
            Some(w) => format!("{w} / {job}"),
            None => job,
        };
        Check {
            name: crate::logs::plain(&name),
            verdict: Verdict::of(
                lower(&self.status).as_deref(),
                lower(&self.conclusion).as_deref(),
            ),
            required: self.is_required,
            id: self.database_id,
            started: self.started_at,
        }
    }
}

/// The answer read, or why not. A number that is no pull request arrives as
/// an error from `gh` and never gets here; a repository that went away does.
pub fn parse(v: &serde_json::Value) -> Result<Answer, serde_json::Error> {
    use serde::de::Error;
    let wire = Wire::deserialize(v)?;
    let repo = wire
        .data
        .and_then(|d| d.repository)
        .ok_or_else(|| serde_json::Error::custom("github named no such repository"))?;
    let policy = Policy {
        merge_commit: repo.merge_commit_allowed,
        squash: repo.squash_merge_allowed,
        rebase: repo.rebase_merge_allowed,
        delete_branch_on_merge: repo.delete_branch_on_merge,
        auto_merge: repo.auto_merge_allowed,
        suggests_update: repo.allow_update_branch,
        admin: repo.viewer_can_administer,
    };
    let p = repo
        .pull_request
        .ok_or_else(|| serde_json::Error::custom("github named no such pull request"))?;
    let rollup = p
        .commits
        .and_then(|c| c.nodes.into_iter().flatten().next())
        .and_then(|n| n.commit.status_check_rollup)
        .map(|r| r.contexts)
        .unwrap_or_default();
    let checks_total = rollup.total_count.max(rollup.nodes.len());
    let checks = rollup
        .nodes
        .into_iter()
        .flatten()
        .map(WireCheck::read)
        .collect();
    let reviews = p
        .latest_opinionated_reviews
        .map(|r| r.nodes)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .filter(|r| matches!(r.state.as_str(), "APPROVED" | "CHANGES_REQUESTED"))
        .map(|r| Review {
            login: crate::logs::plain(&r.author.map(|a| a.login).unwrap_or_default()),
            approved: r.state == "APPROVED",
        })
        .collect();
    let (mut behind, mut ahead, mut needed) = (None, None, None);
    if let Some(base) = p.base_ref {
        if let Some(c) = base.compare {
            (behind, ahead) = (Some(c.behind_by), Some(c.ahead_by));
        }
        // A ruleset and a classic protection can both ask: the larger holds.
        let counts = base
            .rules
            .map(|r| r.nodes)
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .filter_map(|r| r.parameters)
            .chain(base.branch_protection_rule)
            .filter_map(|c| c.required_approving_review_count);
        needed = counts.max().filter(|n| *n > 0);
    }
    let pull = Pull {
        number: p.number,
        title: crate::logs::plain(&p.title),
        body: p.body,
        state: match p.state.as_str() {
            "MERGED" => State::Merged,
            "CLOSED" => State::Closed,
            _ => State::Open,
        },
        draft: p.is_draft,
        mergeable: p.mergeable,
        merge_state: p.merge_state_status,
        review: p.review_decision.filter(|r| !r.is_empty()),
        author: crate::logs::plain(&p.author.map(|a| a.login).unwrap_or_default()),
        created_at: p.created_at,
        additions: p.additions,
        deletions: p.deletions,
        files: p.changed_files,
        head: crate::logs::plain(&p.head_ref_name),
        head_oid: p.head_ref_oid,
        base: crate::logs::plain(&p.base_ref_name),
        can_update: p.viewer_can_update_branch,
        can_auto: p.viewer_can_enable_auto_merge,
        can_stop_auto: p.viewer_can_disable_auto_merge,
        can_bypass: p.viewer_can_merge_as_admin,
        auto: p.auto_merge_request.map(|a| Auto {
            method: a.merge_method.to_ascii_lowercase(),
            by: crate::logs::plain(&a.enabled_by.map(|b| b.login).unwrap_or_default()),
        }),
        reviews,
        needed,
        behind,
        ahead,
        checks,
        checks_total,
    };
    Ok(Answer { policy, pull })
}

// ─── The check runs, by the second ───────────────────────────────────────

/// One check run as REST has it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Run {
    id: u64,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
}

impl Run {
    fn verdict(&self) -> Verdict {
        Verdict::of(self.status.as_deref(), self.conclusion.as_deref())
    }
}

#[derive(Deserialize)]
struct Runs {
    #[serde(default)]
    check_runs: Vec<Run>,
}

/// `full` with what `runs` knows since.
///
/// A check that one of the two has as finished is finished: the other was asked
/// before. A finished check that is started over is a new one, with a number
/// `full` does not have.
fn overlaid(full: &Answer, runs: &HashMap<u64, Run>) -> Answer {
    let mut a = full.clone();
    let mut finished = false;
    for c in &mut a.pull.checks {
        let Some(run) = c.id.and_then(|id| runs.get(&id)) else {
            continue;
        };
        if c.verdict.done() {
            continue;
        }
        c.verdict = run.verdict();
        c.started = run.started_at.clone().or(c.started.take());
        finished |= c.verdict.done();
    }
    // Blocked was said with that check still running. Whether it still is comes
    // with the next full answer, and until then nobody has said.
    if finished && a.pull.merge_state == "BLOCKED" {
        a.pull.merge_state = "UNKNOWN".into();
    }
    a
}

// ─── Asking ──────────────────────────────────────────────────────────────

/// Between two asks while GitHub has not said whether it can merge. It takes
/// a second or two to work that out (measured 2026-12-22 on three
/// repositories), so sooner would only be told `UNKNOWN` again.
const UNDECIDED_EVERY: Duration = Duration::from_secs(2);

/// How often it is asked that soon. After that the pane says it is not known,
/// and it is asked as often as any other.
const UNDECIDED_TRIES: u8 = 5;

/// Between two asks for the check runs while one is running. A finished check
/// was on the screen 1.4 to 2.4 seconds after GitHub's own time for it, and 170
/// of 184 asks were free (measured 2026-12-26).
const RUNS_EVERY: Duration = Duration::from_secs(1);

/// Between two asks for everything else while a check is running: the review
/// decision, a push, and commit statuses, which `runs_req` does not have. One
/// point of the 5000 an hour each.
const RUNNING_EVERY: Duration = Duration::from_secs(5);

/// The same with nothing running.
const OPEN_EVERY: Duration = Duration::from_secs(10);

/// The same for one that is closed or merged, which seldom changes.
const CLOSED_EVERY: Duration = Duration::from_secs(60);

/// One pull request, read from GitHub and kept as it is there, until the screen
/// that has it is closed.
pub struct Reader {
    repo: String,
    number: u64,
    fetch: Arc<Fetcher>,
    opened: bool,
    /// The last full answer as it came.
    full: Option<Answer>,
    /// What is shown: `full`, with what the check runs say since.
    got: Maybe<Answer>,
    runs: HashMap<u64, Run>,
    whole: Clock,
    checks: Clock,
    tries: u8,
    /// The commands this screen and the ones over it send.
    writes: Writes,
    /// What is shown is a command's word for it, over what was read.
    ahead: bool,
    /// `time::now` when the running checks' times were last drawn.
    drawn: i64,
}

impl Reader {
    pub fn new(repo: &str, number: u64, fetch: Arc<Fetcher>, writes: Writes) -> Self {
        Self {
            repo: repo.to_string(),
            number,
            fetch,
            opened: false,
            full: None,
            got: Maybe::Waiting,
            runs: HashMap::new(),
            whole: Clock::default(),
            checks: Clock::default(),
            tries: 0,
            writes,
            ahead: false,
            drawn: 0,
        }
    }

    pub fn req(&self) -> Req {
        req(&self.repo, self.number)
    }

    /// The check runs of the commit on show, while one of them is running.
    ///
    /// Running in either answer: when REST has them all finished and the full
    /// one does not yet, REST is still who would say that one was started over.
    fn live(&self) -> Option<Req> {
        let full = &self.full.as_ref()?.pull;
        let shown = &self.got()?.pull;
        let running = |p: &Pull| p.checks.iter().any(|c| c.id.is_some() && !c.verdict.done());
        (full.is_open() && (running(full) || running(shown)))
            .then(|| runs_req(&self.repo, &full.head_oid))
    }

    /// Ask, the first time this is on screen. `refresh` and not `request`:
    /// what the fetcher remembers is from the last time it was opened, and a
    /// pull request whose checks had passed since was still blocked.
    pub fn open(&mut self) {
        if !self.opened {
            self.refresh();
        }
    }

    /// Ask again: `r`, and after anything that was run.
    pub fn refresh(&mut self) {
        self.opened = true;
        self.tries = 0;
        self.whole.restart();
        self.fetch.refresh(self.req());
    }

    /// Take the answers that have come. Until the first is in this stays
    /// `Waiting`, whatever is remembered: the rows it led to can be other
    /// rows. After that the last one stays on show while the next is out.
    pub fn sync(&mut self) {
        let req = self.req();
        if !self.opened {
            return;
        }
        if !self.fetch.flying(&req) {
            match Maybe::of(self.fetch.get(&req), parse) {
                Maybe::Waiting => {}
                Maybe::Got(a) => {
                    if self.full.as_ref().map(|f| &f.pull.head_oid) != Some(&a.pull.head_oid) {
                        self.runs.clear();
                    }
                    if !a.pull.undecided() {
                        self.tries = 0;
                    }
                    self.full = Some(a);
                }
                Maybe::Cannot(why) => {
                    self.full = None;
                    self.got = Maybe::Cannot(why);
                }
            }
        }
        let Some(full) = &self.full else {
            return;
        };
        let runs = self.fetch.get(&runs_req(&self.repo, &full.pull.head_oid));
        if let Maybe::Got(Runs { check_runs }) = Maybe::of(runs, |v| Runs::deserialize(v)) {
            let now: HashMap<u64, Run> = check_runs.into_iter().map(|r| (r.id, r)).collect();
            // Something the full answer is behind on: whether it can merge now,
            // or a check it does not name. Asked once for each such change, and
            // not for as long as the two differ, which can be for good.
            if now != self.runs {
                let known = |id: &u64| full.pull.checks.iter().find(|c| c.id == Some(*id));
                let news = now.iter().any(|(id, run)| match known(id) {
                    Some(c) => run.verdict().done() && !c.verdict.done(),
                    None => true,
                });
                if news {
                    self.whole.hurry();
                }
                self.runs = now;
            }
        }
        let mut shown = overlaid(full, &self.runs);
        let news = self.writes.news(self.number);
        self.ahead = news.is_some_and(|news| news.over(&mut shown.pull));
        self.got = Maybe::Got(shown);
    }

    /// How often the full answer is asked for as things are.
    fn every(&self) -> Duration {
        match self.got() {
            _ if self.ahead => UNDECIDED_EVERY,
            Some(a) if !a.pull.is_open() => CLOSED_EVERY,
            Some(a) if a.pull.undecided() && self.tries < UNDECIDED_TRIES => UNDECIDED_EVERY,
            Some(a) if a.pull.checks.iter().any(|c| !c.verdict.done()) => RUNNING_EVERY,
            _ => OPEN_EVERY,
        }
    }

    /// Ask for what is due, and say how long a screen with nothing else to wait
    /// for should sleep: a second at most, for the time of a check
    /// that is running and an age in the corner.
    pub fn clock(&mut self) -> Option<Duration> {
        if !self.opened {
            return None;
        }
        let (req, every) = (self.req(), self.every());
        let idle = !self.fetch.flying(&req);
        let mut wait = self.whole.turn(&self.fetch, &req, every);
        if idle && self.fetch.flying(&req) && every == UNDECIDED_EVERY {
            self.tries += 1;
        }
        if let Some(runs) = self.live() {
            wait = wait.min(self.checks.turn(&self.fetch, &runs, RUNS_EVERY));
        }
        if self.fetch.pending() {
            wait = wait.min(crate::gh::IN_FLIGHT);
        }
        Some(wait.min(Duration::from_secs(1)))
    }

    /// Has something to draw changed with no answer in: a running check's time,
    /// once a second at most, or what a command said, which is only held so long.
    pub fn ticked(&mut self) -> bool {
        if self.ahead && self.writes.news(self.number).is_none() {
            self.sync();
            return true;
        }
        let timed = |c: &Check| c.verdict == Verdict::Running && c.started.is_some();
        let now = crate::time::now();
        let running = self.got().is_some_and(|a| a.pull.checks.iter().any(timed));
        running && std::mem::replace(&mut self.drawn, now) != now
    }

    /// `Screen::status` for a screen that shows this: the age of the older of
    /// the two answers on it.
    pub fn status(&self, cols: u16) -> String {
        let (whole, runs) = (self.req(), self.live());
        let Some(mut at) = self.fetch.heard(&whole).filter(|_| self.full.is_some()) else {
            return String::new();
        };
        let mut why = None;
        if self.whole.failing() {
            why = self.fetch.trouble(&whole);
        }
        if let Some(runs) = runs {
            at = at.min(self.fetch.heard(&runs).unwrap_or(at));
            if self.checks.failing() {
                why = why.or_else(|| self.fetch.trouble(&runs));
            }
        }
        let age = crate::time::now() - at;
        crate::sync::corner(age, self.every(), why.as_deref(), cols)
    }

    pub fn answer(&self) -> &Maybe<Answer> {
        &self.got
    }

    pub fn got(&self) -> Option<&Answer> {
        match &self.got {
            Maybe::Got(a) => Some(a),
            _ => None,
        }
    }

    /// Asked again and again, and still not decided.
    pub fn gave_up(&self) -> bool {
        self.tries >= UNDECIDED_TRIES && self.got().is_some_and(|a| a.pull.undecided())
    }
}

// ─── Drawing ─────────────────────────────────────────────────────────────

/// Cells of a bar and of the text under it: the pane's, up to what `rule` is.
pub(crate) fn across(cols: u16) -> usize {
    (cols as usize).saturating_sub(2).clamp(8, 72)
}

fn ansi(colour: u8) -> String {
    format!("\x1b[38;5;{colour}m")
}

/// A bar `cells` wide, a stretch for each part in proportion to its count.
/// Every part that has any gets a cell, so one failure in forty is seen.
fn bar(parts: &[(usize, &str)], cells: usize) -> String {
    let total: usize = parts.iter().map(|p| p.0).sum();
    if total == 0 || cells == 0 {
        return String::new();
    }
    let mut widths: Vec<usize> = parts
        .iter()
        .map(|(n, _)| match n {
            0 => 0,
            n => (n * cells / total).max(1),
        })
        .collect();
    // Rounding leaves it short or long: the widest part takes the difference.
    let used: usize = widths.iter().sum();
    if let Some(widest) = (0..widths.len()).max_by_key(|&i| widths[i]) {
        widths[widest] = (widths[widest] + cells).saturating_sub(used).max(1);
    }
    let mut out = String::new();
    for ((_, colour), w) in parts.iter().zip(widths) {
        if w > 0 {
            out.push_str(&format!("{colour}{}", "\u{2501}".repeat(w)));
        }
    }
    out.push_str(OFF);
    out
}

fn heading(name: &str, said: &str) -> String {
    format!("{BOLD}{name}{OFF}  {GRY}{said}{OFF}")
}

fn counted(n: usize, word: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {word}"))
}

fn checks(p: &Pull, cells: usize, lines: &mut Vec<String>) {
    if p.checks.is_empty() {
        lines.push(heading("Checks", "none on this commit"));
        return;
    }
    let count = |want: fn(Verdict) -> bool| p.checks.iter().filter(|c| want(c.verdict)).count();
    let passed = count(|v| v == Verdict::Passed);
    let failed = count(|v| matches!(v, Verdict::Failed | Verdict::Cancelled));
    let running = count(|v| !v.done());
    let other = p.checks.len() - passed - failed - running;
    let mut said: Vec<String> = [
        counted(failed, "failed"),
        counted(running, "running"),
        counted(passed, "passed"),
        counted(other, "skipped"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if p.checks_total > p.checks.len() {
        said.push(format!(
            "the first {} of {}",
            p.checks.len(),
            p.checks_total
        ));
    }
    lines.push(heading("Checks", &said.join(" \u{b7} ")));
    lines.push(bar(
        &[(failed, RED), (running, YEL), (passed, GRN), (other, DIM)],
        cells,
    ));
    // The ones to do something about, by name. A passed check is in the count.
    for c in &p.checks {
        if matches!(
            c.verdict,
            Verdict::Passed | Verdict::Skipped | Verdict::Other
        ) {
            continue;
        }
        let required = if c.required { "  required" } else { "" };
        let took = match c.verdict {
            Verdict::Running => crate::time::span(c.started.as_deref(), None),
            _ => None,
        };
        let took = took.map_or(String::new(), |s| format!("  {}", crate::time::dur(s)));
        lines.push(format!(
            "  {} {}{GRY}{took}{required}{OFF}",
            c.verdict.glyph(),
            c.name
        ));
    }
}

fn approvals(p: &Pull, cells: usize, lines: &mut Vec<String>) {
    let approved = p.approvals();
    let asked: Vec<&str> = p
        .reviews
        .iter()
        .filter(|r| !r.approved)
        .map(|r| r.login.as_str())
        .collect();
    let by: Vec<&str> = p
        .reviews
        .iter()
        .filter(|r| r.approved)
        .map(|r| r.login.as_str())
        .collect();
    let (said, parts): (String, Vec<(usize, &str)>) = match p.review.as_deref() {
        Some("CHANGES_REQUESTED") => (
            format!("changes requested by {}", asked.join(", ")),
            vec![(1, RED)],
        ),
        Some("REVIEW_REQUIRED") => match p.missing() {
            Some(n) if n > 0 => (
                format!("{n} still required"),
                vec![(approved, GRN), (n, YEL)],
            ),
            _ => ("a review is still required".into(), vec![(1, YEL)]),
        },
        Some("APPROVED") => (format!("approved by {}", by.join(", ")), vec![(1, GRN)]),
        _ if approved > 0 => (
            format!("approved by {} \u{b7} none required", by.join(", ")),
            vec![(1, GRN)],
        ),
        _ => ("none required".into(), vec![]),
    };
    lines.push(heading("Approvals", &said));
    if !parts.is_empty() {
        lines.push(bar(&parts, cells));
    }
}

/// Cells of the stretch beside a count: enough to tell 1 from 30 at a
/// glance, and never the measure of anything.
fn stretch(n: u32) -> usize {
    match n {
        0 => 0,
        1..=2 => 2,
        3..=9 => 4,
        10..=49 => 7,
        _ => 10,
    }
}

fn branch(p: &Pull, lines: &mut Vec<String>) {
    let (Some(behind), Some(ahead)) = (p.behind, p.ahead) else {
        lines.push(heading("Branch", &format!("{} is gone", p.base)));
        return;
    };
    lines.push(heading(
        "Branch",
        &format!("{} \u{2192} {}", p.head, p.base),
    ));
    let left = match behind {
        0 => format!("{DIM}0 behind{OFF}"),
        n => format!("{YEL}{} {n} behind{OFF}", "\u{2501}".repeat(stretch(n))),
    };
    let right = match ahead {
        0 => format!("{DIM}0 ahead{OFF}"),
        n => format!("{GRN}{n} ahead {}{OFF}", "\u{2501}".repeat(stretch(n))),
    };
    lines.push(format!("{left} {DIM}\u{2502}{OFF} {right}"));
}

fn merge(a: &Answer, gave_up: bool, lines: &mut Vec<String>) {
    let p = &a.pull;
    let standing = p.standing();
    let colour = ansi(standing.colour);
    lines.push(format!("{BOLD}Merge{OFF}  {colour}{}{OFF}", standing.word));
    for why in &standing.why {
        lines.push(format!("  {GRY}{why}{OFF}"));
    }
    if gave_up {
        lines.push(format!("  {GRY}it has not said yet{OFF}"));
    }
    if let Some(auto) = &p.auto {
        let by = match auto.by.as_str() {
            "" => String::new(),
            by => format!(" \u{b7} turned on by {by}"),
        };
        lines.push(format!(
            "  {PUR}auto-merge is on{OFF}{GRY} \u{b7} {}{by}{OFF}",
            method_words(&auto.method)
        ));
        lines.push(format!(
            "  {GRY}github merges it once nothing above is in the way{OFF}"
        ));
    }
}

/// `MERGE`, `SQUASH` and `REBASE`, as the merge screen calls them.
fn method_words(method: &str) -> &str {
    match method {
        "merge" => "merge commit",
        other => other,
    }
}

/// Title and one line under it: who, how old, how big.
pub fn header(p: &Pull) -> Vec<String> {
    let mut under = vec![p.author.clone()];
    if let Some(at) = p.created_at.as_deref().and_then(crate::time::epoch) {
        under.push(crate::time::age(crate::time::now() - at));
    }
    under.push(format!(
        "{GRN}+{}{GRY} {RED}\u{2212}{}{GRY} in {} file{}",
        p.additions,
        p.deletions,
        p.files,
        if p.files == 1 { "" } else { "s" }
    ));
    under.retain(|s| !s.is_empty());
    vec![
        format!("{BOLD}#{} {}{OFF}", p.number, p.title),
        format!("{GRY}{}{OFF}", under.join(" \u{b7} ")),
    ]
}

/// Checks, approvals, the branch against its base, and whether it can merge:
/// what github.com's merge box says, in that order.
pub fn facts(a: &Answer, gave_up: bool, cols: u16) -> Vec<String> {
    let cells = across(cols);
    let mut lines = Vec::new();
    checks(&a.pull, cells, &mut lines);
    lines.push(String::new());
    approvals(&a.pull, cells, &mut lines);
    lines.push(String::new());
    if a.pull.is_open() {
        branch(&a.pull, &mut lines);
        lines.push(String::new());
    }
    merge(a, gave_up, &mut lines);
    lines
}

/// The description, as its author's Markdown. Somebody else's text: `markdown`
/// scrubs every line of it before anything is drawn.
pub fn description(p: &Pull, cols: u16) -> Vec<String> {
    if p.body.trim().is_empty() {
        return vec![format!("{DIM}no description{OFF}")];
    }
    crate::markdown::lines(&p.body, across(cols))
}

/// The whole pane for a reader with nothing else to say: what it is waiting
/// for, why it cannot, or the pull request.
pub fn pane(reader: &Reader, cols: u16) -> Vec<String> {
    match reader.answer() {
        Maybe::Waiting => vec![format!(
            "{DIM}asking github about #{}\u{2026}{OFF}",
            reader.number
        )],
        Maybe::Cannot(why) => vec![
            format!("{RED}could not read #{}{OFF}", reader.number),
            format!("{RED}{why}{OFF}"),
        ],
        Maybe::Got(a) => {
            let mut lines = header(&a.pull);
            lines.push(crate::paint::rule(cols));
            lines.extend(facts(a, reader.gave_up(), cols));
            lines
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gh::Got;
    use crate::paint::unstyled;
    use serde_json::{json, Value};
    use tui_core::width::width;

    /// An answer as GitHub sends one, for a pull request that is ready.
    /// `change` gets the `pullRequest` object to make it anything else.
    pub(crate) fn wire(change: impl FnOnce(&mut Value)) -> Value {
        let reviews = json!({"nodes": [{"state": "APPROVED", "author": {"login": "mika-ito"}}]});
        let rules = json!({"nodes": [
            {"type": "DELETION", "parameters": null},
            {"type": "PULL_REQUEST", "parameters": {"requiredApprovingReviewCount": 1}}]});
        let base = json!({
            "compare": {"aheadBy": 2, "behindBy": 0},
            "branchProtectionRule": null,
            "rules": rules});
        let run = json!({"__typename": "CheckRun", "name": "rust", "status": "COMPLETED",
            "conclusion": "SUCCESS", "isRequired": true,
            "checkSuite": {"workflowRun": {"workflow": {"name": "ci"}}}});
        let status = json!({"__typename": "StatusContext", "context": "deploy/preview",
            "state": "SUCCESS", "isRequired": false});
        let contexts = json!({"totalCount": 2, "nodes": [run, status]});
        let commits = json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": contexts}}}]});
        let mut pr = json!({
            "number": 214, "title": "Keep the beam level", "body": "Holds it **level**.",
            "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN", "reviewDecision": "APPROVED",
            "createdAt": "2026-03-01T00:00:00Z", "additions": 4, "deletions": 1,
            "changedFiles": 1, "author": {"login": "sam-dev"},
            "headRefName": "fix/beam-drift", "headRefOid": "deadbeef12345678",
            "baseRefName": "main", "viewerCanUpdateBranch": false,
            "viewerCanEnableAutoMerge": false, "viewerCanDisableAutoMerge": false,
            "viewerCanMergeAsAdmin": false,
            "autoMergeRequest": null, "latestOpinionatedReviews": reviews,
            "baseRef": base, "commits": commits
        });
        change(&mut pr);
        json!({"data": {"repository": {
            "mergeCommitAllowed": true, "squashMergeAllowed": true, "rebaseMergeAllowed": true,
            "deleteBranchOnMerge": true, "autoMergeAllowed": true, "allowUpdateBranch": true,
            "viewerCanAdminister": true, "pullRequest": pr}}})
    }

    /// The same with the repository's settings changed too.
    pub(crate) fn wire_repo(repo: Value, change: impl FnOnce(&mut Value)) -> Value {
        let mut v = wire(change);
        let into = v["data"]["repository"].as_object_mut().unwrap();
        for (k, val) in repo.as_object().unwrap() {
            into.insert(k.clone(), val.clone());
        }
        v
    }

    pub(crate) fn seed(fetch: &Fetcher, number: u64, v: Value) {
        fetch.seed(req(fetch.repo(), number), Got::Json(Arc::new(v)));
    }

    fn read(change: impl FnOnce(&mut Value)) -> Answer {
        parse(&wire(change)).unwrap()
    }

    fn shown(a: &Answer) -> String {
        unstyled(&facts(a, false, 80).join("\n"))
    }

    #[test]
    fn the_answer_reads_as_github_sends_it() {
        let a = read(|_| {});
        let p = &a.pull;
        assert_eq!((p.behind, p.ahead, p.needed), (Some(0), Some(2), Some(1)));
        assert_eq!(p.checks.len(), 2);
        assert_eq!(p.checks[0].name, "ci / rust");
        assert!(p.checks[0].required && !p.checks[1].required);
        assert_eq!(p.checks[1].verdict, Verdict::Passed);
        assert_eq!(p.standing().word, "ready");
        assert!(a.policy.suggests_update && a.policy.admin);
    }

    #[test]
    fn the_request_names_the_repository_and_needs_no_branch() {
        let Req::Cmd { args } = req("sam-dev/lighthouse", 214) else {
            panic!("not a gh command");
        };
        for want in [
            "owner=sam-dev",
            "name=lighthouse",
            "number=214",
            "head=refs/pull/214/head",
        ] {
            assert!(args.iter().any(|a| a == want), "{want} not in {args:?}");
        }
    }

    #[test]
    fn green_is_only_for_a_check_that_passed() {
        let a = read(|pr| {
            let nodes = &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
            nodes["nodes"] = json!([
                {"name": "a", "status": "COMPLETED", "conclusion": "SUCCESS"},
                {"name": "b", "status": "COMPLETED", "conclusion": "FAILURE", "isRequired": true},
                {"name": "c", "status": "IN_PROGRESS", "conclusion": null},
                {"name": "d", "status": "COMPLETED", "conclusion": "SKIPPED"},
                {"name": "e", "status": "COMPLETED", "conclusion": "CANCELLED"},
                {"context": "f", "state": "PENDING"},
                {"context": "g", "state": "ERROR"},
                {"name": "h", "status": "COMPLETED", "conclusion": "A_NEW_ONE"}]);
            nodes["totalCount"] = json!(8);
        });
        let said = shown(&a);
        assert!(
            said.contains("3 failed \u{b7} 2 running \u{b7} 1 passed \u{b7} 2 skipped"),
            "{said}"
        );
        // Named: what failed and what is still going. Not what passed.
        for name in ["b  required", " c", " e", " f", " g"] {
            assert!(said.contains(name), "{name:?} not in:\n{said}");
        }
        assert!(!said.contains(" a\n") && !said.contains(" d\n"), "{said}");
    }

    #[test]
    fn a_bar_is_as_wide_as_asked_and_shows_every_part() {
        let cells = |s: &str| unstyled(s).chars().count();
        assert_eq!(cells(&bar(&[(1, RED), (40, GRN)], 30)), 30);
        assert!(bar(&[(1, RED), (40, GRN)], 30).starts_with(&format!("{RED}\u{2501}{GRN}")));
        assert_eq!(cells(&bar(&[(1, RED), (1, YEL), (1, GRN)], 8)), 8);
        assert_eq!(cells(&bar(&[(0, RED), (3, GRN)], 12)), 12);
        assert_eq!(bar(&[(0, RED)], 12), "");
    }

    #[test]
    fn approvals_say_how_many_are_missing_where_that_can_be_known() {
        let needs = |count: Value, reviews: Value| {
            let a = read(|pr| {
                pr["reviewDecision"] = json!("REVIEW_REQUIRED");
                pr["mergeStateStatus"] = json!("BLOCKED");
                pr["latestOpinionatedReviews"]["nodes"] = reviews;
                pr["baseRef"]["rules"]["nodes"][1]["parameters"]["requiredApprovingReviewCount"] =
                    count;
            });
            (shown(&a), a.pull.standing().why)
        };
        let (said, why) = needs(json!(1), json!([]));
        assert!(said.contains("Approvals  1 still required"), "{said}");
        assert_eq!(why, ["1 approval still required"]);
        let approved = json!([{"state": "APPROVED", "author": {"login": "mika-ito"}}]);
        let (said, _) = needs(json!(2), approved.clone());
        assert!(said.contains("Approvals  1 still required"), "{said}");
        // One approval where one is asked for, and still required: a code
        // owner's is wanted. No count is claimed.
        let (said, why) = needs(json!(1), approved.clone());
        assert!(said.contains("a review is still required"), "{said}");
        assert_eq!(why, ["a review is still required"]);
        // The rules cannot be read: the same.
        let (said, _) = needs(Value::Null, json!([]));
        assert!(said.contains("a review is still required"), "{said}");
    }

    #[test]
    fn what_blocks_it_is_said() {
        let a = read(|pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0]
                ["conclusion"] = json!("FAILURE");
        });
        assert_eq!(
            a.pull.standing().why,
            ["a required check failed: ci / rust"]
        );
        // Nothing in the answer explains it: said so, not left blank.
        let a = read(|pr| pr["mergeStateStatus"] = json!("BLOCKED"));
        assert_eq!(a.pull.standing().why, ["a rule on main is not met"]);
        let a = read(|pr| pr["mergeable"] = json!("CONFLICTING"));
        assert_eq!(a.pull.standing().word, "conflicts");
    }

    #[test]
    fn what_github_would_do_with_a_merge_is_said_for_every_state() {
        let plain = |change: fn(&mut Value)| read(change).pull.standing().plain;
        for (state, want) in [
            ("CLEAN", Plain::Merges),
            ("HAS_HOOKS", Plain::Merges),
            ("UNSTABLE", Plain::Merges),
            ("A_NEW_ONE", Plain::Merges),
            ("BLOCKED", Plain::Refused),
            ("BEHIND", Plain::Refused),
            ("DIRTY", Plain::Refused),
            ("UNKNOWN", Plain::NotSaid),
        ] {
            let a = read(|pr| pr["mergeStateStatus"] = json!(state));
            assert_eq!(a.pull.standing().plain, want, "{state}");
        }
        assert_eq!(plain(|pr| pr["isDraft"] = json!(true)), Plain::Refused);
        assert_eq!(
            plain(|pr| pr["mergeable"] = json!("CONFLICTING")),
            Plain::Refused
        );
        // Blocked, and whether it conflicts as well is not known.
        let half = |pr: &mut Value| {
            pr["mergeable"] = json!("UNKNOWN");
            pr["mergeStateStatus"] = json!("BLOCKED");
        };
        assert_eq!(plain(half), Plain::NotSaid);
        assert_eq!(plain(|pr| pr["state"] = json!("MERGED")), Plain::NotSaid);
    }

    #[test]
    fn update_is_offered_where_github_has_the_button() {
        let behind = |repo: Value, change: fn(&mut Value)| {
            let v = wire_repo(repo, |pr| {
                pr["baseRef"]["compare"]["behindBy"] = json!(3);
                pr["viewerCanUpdateBranch"] = json!(true);
                change(pr);
            });
            parse(&v).unwrap().offers_update()
        };
        let (on, off) = (
            json!({"allowUpdateBranch": true}),
            json!({"allowUpdateBranch": false}),
        );
        assert!(behind(on.clone(), |_| {}));
        // The setting is off and no rule wants it up to date: no button.
        assert!(!behind(off.clone(), |_| {}));
        // A rule does.
        assert!(behind(off, |pr| pr["mergeStateStatus"] = json!("BEHIND")));
        // GitHub says the viewer may, and it would fail.
        assert!(!behind(on.clone(), |pr| pr["mergeable"] = json!("CONFLICTING")));
        assert!(!behind(on.clone(), |pr| pr["viewerCanUpdateBranch"] = json!(false)));
        // Up to date.
        assert!(!behind(on, |pr| pr["baseRef"]["compare"]["behindBy"] = json!(0)));
    }

    #[test]
    fn auto_merge_is_said_with_who_turned_it_on() {
        let a = read(|pr| {
            pr["mergeStateStatus"] = json!("BEHIND");
            pr["autoMergeRequest"] =
                json!({"mergeMethod": "MERGE", "enabledBy": {"login": "github-actions"}});
        });
        let said = shown(&a);
        assert!(
            said.contains(
                "auto-merge is on \u{b7} merge commit \u{b7} turned on by github-actions"
            ),
            "{said}"
        );
    }

    #[test]
    fn behind_and_ahead_are_both_said() {
        let a = read(|pr| pr["baseRef"]["compare"] = json!({"aheadBy": 5, "behindBy": 2}));
        let said = shown(&a);
        assert!(said.contains("2 behind \u{2502} 5 ahead"), "{said}");
        assert!(said.contains("fix/beam-drift \u{2192} main"), "{said}");
        let gone = read(|pr| pr["baseRef"] = Value::Null);
        assert!(shown(&gone).contains("main is gone"));
    }

    fn reader(fetch: &Arc<Fetcher>) -> Reader {
        let mut r = Reader::new(
            "sam-dev/lighthouse",
            214,
            Arc::clone(fetch),
            Writes::default(),
        );
        r.open();
        r
    }

    fn arrive(r: &mut Reader, answer: Value) {
        r.fetch.arrive(&r.req(), Got::Json(Arc::new(answer)));
        r.sync();
    }

    const HEAD: &str = "deadbeef12345678";

    /// The pull request with its one check run still going, held by a rule.
    fn running() -> Value {
        wire(|pr| {
            pr["mergeStateStatus"] = json!("BLOCKED");
            let nodes = &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
            let run = &mut nodes["contexts"]["nodes"][0];
            run["databaseId"] = json!(7);
            run["status"] = json!("IN_PROGRESS");
            run["conclusion"] = Value::Null;
            run["startedAt"] = json!("2026-03-01T00:00:00Z");
        })
    }

    fn runs(list: &[(u64, Option<&str>)]) -> Got {
        let one = |(id, end): &(u64, Option<&str>)| {
            let status = if end.is_some() {
                "completed"
            } else {
                "in_progress"
            };
            json!({"id": id, "status": status, "conclusion": end,
                "started_at": "2026-03-01T00:00:00Z"})
        };
        let list: Vec<Value> = list.iter().map(one).collect();
        Got::Json(Arc::new(
            json!({"total_count": list.len(), "check_runs": list}),
        ))
    }

    #[test]
    fn an_undecided_answer_is_asked_soon_and_then_less() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let undecided = || {
            wire(|pr| {
                pr["mergeable"] = json!("UNKNOWN");
                pr["mergeStateStatus"] = json!("UNKNOWN");
            })
        };
        let mut r = Reader::new(
            "sam-dev/lighthouse",
            214,
            Arc::clone(&fetch),
            Writes::default(),
        );
        // Remembered from before, and not shown until it is asked again.
        seed(&fetch, 214, undecided());
        r.sync();
        assert_eq!(r.answer(), &Maybe::Waiting);
        r.open();
        r.sync();
        assert_eq!(r.answer(), &Maybe::Waiting, "shown while still out");
        arrive(&mut r, undecided());
        assert_eq!(r.got().unwrap().pull.standing().word, "checking");
        for n in 1..=UNDECIDED_TRIES {
            assert_eq!(r.every(), UNDECIDED_EVERY, "before ask {n}");
            assert!(!r.gave_up());
            r.whole.hurry();
            r.clock();
            assert!(fetch.flying(&r.req()), "ask {n} did not go");
            arrive(&mut r, undecided());
        }
        assert_eq!(r.every(), OPEN_EVERY);
        assert!(r.gave_up());
        // A decided answer ends it.
        arrive(&mut r, wire(|_| {}));
        assert!(!r.gave_up());
        assert_eq!(r.got().unwrap().pull.standing().word, "ready");
    }

    #[test]
    fn a_check_that_finished_shows_before_the_full_answer_has_it() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut r = reader(&fetch);
        arrive(&mut r, running());
        let live = runs_req("sam-dev/lighthouse", HEAD);
        r.clock();
        assert!(fetch.flying(&live), "the check runs were not asked for");
        fetch.arrive(&live, runs(&[(7, None)]));
        r.sync();
        assert!(!fetch.flying(&r.req()));

        fetch.poll(live.clone());
        fetch.arrive(&live, runs(&[(7, Some("success"))]));
        r.sync();
        let p = &r.got().unwrap().pull;
        assert_eq!(p.checks[0].verdict, Verdict::Passed);
        // Not "a rule is not met", which nobody said.
        assert_eq!(p.standing().word, "checking");
        r.clock();
        assert!(fetch.flying(&r.req()), "whether it can merge was not asked");
        // An answer from before the check finished does not take it back.
        arrive(&mut r, running());
        assert_eq!(r.got().unwrap().pull.checks[0].verdict, Verdict::Passed);
        arrive(&mut r, wire(|_| {}));
        assert_eq!(r.got().unwrap().pull.standing().word, "ready");
        assert!(r.live().is_none(), "still asking about finished checks");
    }

    /// One the full answer never lists would otherwise ask for it for good.
    #[test]
    fn a_check_nobody_named_asks_for_the_full_answer_once() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut r = reader(&fetch);
        arrive(&mut r, running());
        r.clock();
        let live = runs_req("sam-dev/lighthouse", HEAD);
        fetch.arrive(&live, runs(&[(7, None), (8, None)]));
        r.sync();
        r.clock();
        assert!(fetch.flying(&r.req()));
        arrive(&mut r, running());
        r.clock();
        assert!(!fetch.flying(&r.req()), "asked again with nothing new");
    }

    #[test]
    fn a_poll_that_fails_leaves_the_pull_request_and_says_so() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut r = reader(&fetch);
        assert_eq!(r.status(120), "", "a word before there is anything");
        arrive(&mut r, wire(|_| {}));
        let fine = crate::sync::corner(0, OPEN_EVERY, None, 120);
        assert_eq!(width(&r.status(120)), width(&fine));
        for _ in 0..2 {
            r.whole.hurry();
            r.clock();
            let why = "error connecting to api.github.com";
            fetch.arrive(&r.req(), Got::Failed(why.into()));
            r.sync();
            r.clock();
        }
        assert_eq!(r.got().unwrap().pull.standing().word, "ready");
        assert_eq!(unstyled(&r.status(80)), "offline");
    }

    #[test]
    fn a_running_check_says_for_how_long() {
        let a = read(|pr| *pr = running()["data"]["repository"]["pullRequest"].take());
        assert!(shown(&a).contains("ci / rust  "), "{}", shown(&a));
        let line = shown(&a);
        let line = line.lines().find(|l| l.contains("ci / rust")).unwrap();
        assert!(line.contains('h'), "no time on {line:?}");
    }

    #[test]
    fn failed_is_not_waiting() {
        let fetch = Arc::new(Fetcher::new("sam-dev/lighthouse"));
        let mut r = Reader::new(
            "sam-dev/lighthouse",
            9,
            Arc::clone(&fetch),
            Writes::default(),
        );
        r.open();
        let waiting = pane(&r, 80);
        fetch.seed(r.req(), Got::Failed("GraphQL: Could not resolve".into()));
        fetch.settle();
        r.sync();
        let failed = pane(&r, 80);
        assert_ne!(waiting, failed);
        assert!(failed.join("\n").contains("Could not resolve"));
    }

    #[test]
    fn a_description_cannot_drive_the_terminal() {
        let a = read(|pr| pr["body"] = json!("fine \u{1b}]52;c;aGk=\u{7} text"));
        let drawn = description(&a.pull, 80).join("\n");
        assert!(!drawn.contains("\u{1b}]52"), "{drawn:?}");
        assert!(drawn.contains("fine"));
    }
}
