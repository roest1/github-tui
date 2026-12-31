# Roadmap

What gets built next, in order. The goal is the one GitHub terminal UI a person needs: fast,
complete, and with nothing it does to a repository left unasked.

`suggest build` (roest1/roest, `suggest/scopes/build.md`) builds the first item below that is
not done, one pull request at a time. An item is done when its pull request is merged and
its heading here says so, which that pull request does.

## What every item has to pass

These are checks, not advice. A pull request that fails one is not ready.

- `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`.
  The tests include the crawl (`src/crawl.rs`): every key on every row of every screen, with
  GitHub answering, silent, failing and refusing.
- **A new screen** has a scene in `shots/`, a line in `SHOWN` (`src/lib.rs`) and stored text
  in `shots/golden`. `shots/check` passes.
- **A new way to change something** is a new line in `CONFIRMED` (`src/crawl.rs`), comes out
  of `y` only, and names its repository. `ONE_KEY` does not grow without its reason.
- **A new request** is a new line in `shots/golden/*.calls` or `shots/crawl.calls`, the
  stand-in (`shots/bin/gh`) answers it for the invented account, and `shots/schema` passes.
  The item says how many requests it may make. More than that is a failure of the item.
- **Nothing is asked before it is shown.** A tab or pane asks when it is first on screen, not
  when the app starts. The stored requests for a screen the item did not touch do not change.
- **Nothing blocks the first frame.** No request and no process on the UI thread.
- "Things not to undo" in `AGENTS.md` still holds, and what the item decided is added there.
- The pull request shows before and after pictures from the scenes, which are of the
  invented account and nothing else.

Ideas come from the tools starred for this (gh-dash, gh-enhance, ghr, octorus, gh-news,
gh-review, gh-desk, octo.nvim, lazygit, gitui). Ideas only: no code is copied from any of
them without checking its license and saying so in the pull request.

Out of scope: staging, committing and rebasing. That is lazygit's job.

## 1. A repository opens on its tab strip (done)

**What.** Opening a repository puts the keys on the tab strip, with About selected. From
there `l` goes along Branches, Pull Requests, Actions and Settings, and `j` goes down into
About. Starting on a row of About meant `k` first, every time, to reach any other tab.

A screen says it starts there with `Screen::opens_on_tabs`, which tui-core got for this.

**Requests.** None added. **Writes.** None.
**Scene.** The first tab after a repository is opened takes no `ggk`, and the three shots of
About show no row with the keys.

## 2. The merge screen sends nothing GitHub will refuse (done)

**What.** Four things on the merge screen (`src/merge.rs`), which armed `gh pr merge` on
`enter` whatever state the pull request was in:

- `Merge PR #N` on a pull request that cannot merge (a draft, conflicts, or
  `mergeStateStatus` of `BLOCKED` or `BEHIND` without the bypass ticked) is not armed. The
  row says why in the words the pane uses, and the cursor starts on the row that will work:
  `Update branch`, `Merge when ready`, or the bypass.
- A refusal is shown whole and wrapped. `gh::first_line` keeps one line, and gh's second
  line is the one that says what to do instead.
- On conflicts, `Checkout to resolve` is a row, running the `gh pr checkout` the pull
  request's menu has. It names no conflicted files, because no GitHub API does (`AGENTS.md`,
  "The merge screen sends no merge GitHub has said it will refuse").
- The bypass is offered where `viewerCanMergeAsAdmin` says the viewer may, as well as to an
  admin: a ruleset's bypass list can name a role, a team or an app. It was to replace
  `viewerCanAdminister`, and does not, because GitHub answers false to an admin who may
  (`AGENTS.md`, "The bypass is offered to an admin").

**Requests.** None added: one field more in `pull.rs`'s query.
**Writes.** None new. Checkout is confirmed from the menu already.
**Scene.** `merge.scene`: the cursor's starting row on the blocked pull request, and a new
conflicted pull request in the stand-in with `Checkout to resolve`. It is in
`sam-dev/tide-clock`, so that no list of lighthouse's changed for it.

## 3. The merge screen and the pane read again while checks run (done)

**What.** `pull::Reader` keeps an open pull request as it is on GitHub, checks running or
not. How often, and why, is in `AGENTS.md` ("An open pull request is kept as it is on
GitHub") and beside the constants in `src/pull.rs`.

This was to be one clock of 15 seconds that stopped with the last check. It is two, and
neither stops: running checks are asked for over REST, where an answer that has not changed
is free, and a review that arrives now shows without `r`.

"Watch checks" (`gh pr checks --watch`) is dropped: it hands the terminal to gh to show what
the pane shows.

## 22. Starting a workflow (done)

**Why.** A workflow with `workflow_dispatch` is started by hand, often to deploy a branch,
and that takes the browser or a command whose file name and inputs have to be remembered.

**What.** `Start a workflow…` is a row in a branch's menu, where the viewer may push. It
opens the repository's workflows, and one of them opens a form:

- The branch, which is the one the menu was opened on.
- One row for each input the workflow file declares, with its description, its default and
  whether it is required. A `choice` is picked from its options, a `boolean` is a tick, an
  `environment` is picked from the repository's, and the rest are typed.
- `Start`, which is not armed while a required input is empty, and says which.

A disabled workflow is listed, says why, and opens nothing. One whose file on that branch has
no `workflow_dispatch` opens a form that says so and has no `Start`: its file is not read
until it is opened. A file that cannot be read as YAML says that, never "no inputs".

*The inputs are read from the file at that branch*, since that is the version that runs.
`on` has to be found whether the YAML reader gives it as a word or, as YAML 1.1 does, as
`true`.

*Inputs go as `-f`, never `-F`*: `-F` takes a value that begins with `@` as a file to read.

**Requests.** `actions/workflows?per_page=100` when the list opens, and
`contents/<path>?ref=<branch>` when a workflow is opened. The environments only when an
input is one. None when a repository or a menu opens.
**Writes.** One new line in `CONFIRMED`:
`gh workflow run FILE --repo R --ref BRANCH -f name=value …`. The `y` is under the whole
command, values and all.
**The stand-in** gets a workflow with an input of each type, one without
`workflow_dispatch`, and one that is disabled.
**Scene.** In `deep.scene`, the list and the form.
**Tests.** Each input type, both readings of `on`, a value beginning with `@`, and a
required input left empty.
**Measured on 2026-12-29** in a private repository made for this, with gh 2.106.1 and no
terminal:

- A start that works prints the address of its run on stdout, alone, and exits 0.
- One that GitHub refuses exits 1, with one line on stderr that names the input or the reason
  (`Required input 'version' not provided`). It refuses a required input that is missing or
  empty, a `choice` or `boolean` outside its values, an `environment` the repository does not
  have, an input the file does not declare, and a branch that is not there.
- **It takes any text for a `number`** (`many` was started with), so the form is what checks.
- `-f version=@at.txt` arrives as typed. `-F` sent what the file held.
- A disabled workflow, and a branch whose file is missing or has no `workflow_dispatch`, are
  refused too. The last two get the same words, so the form reads the file to tell them apart.
- An input left out gets the file's default, and so does one sent empty: a default cannot be
  cleared.
- A YAML 1.1 reader (Python's) does give `on` as `true`.

## 23. A branch says which pull request it was merged by

**Why.** Branches shows a pull request only while it is open. github.com shows the merged
one too, and that is what says a branch is finished with and can be deleted.

**What.** A branch without an open pull request has the number of the one that was merged
or closed, in the same column, and the badge says which. Its menu and `p` go to that pull
request.

*An open pull request wins*, then the newest of the others.

*Only where the pull request's head commit is the branch's tip.* A branch that went on after
its merge, or a new one given an old name, has commits that were never merged, and
"merged" beside it would say it is safe to delete.

*A fork's branch of the same name is not this one* (`same_repo`), as for the open ones.

**Requests.** One, `pulls?state=closed&sort=updated&direction=desc&per_page=100`, when
Branches first asks, sent with its `ETag` like the rest of `KEPT`. Not `state=all` in place of
the open request: past a page, that would drop an open pull request nobody has touched. A
full page is said, as it is for the open ones.
**Writes.** None.
**The stand-in** gets a branch that was merged, one closed unmerged, and one with a commit
after its merge.
**Scene.** `02-branches` shows the first two.

## 4. The merge screen's writes, run once against GitHub

**Why.** `gh pr merge --auto`, `--disable-auto`, `gh pr update-branch`, and `--admin` on a
pull request that is behind have only ever run against the stand-in, which refuses nothing.

**What.** A repository made to be thrown away, holding invented files and nothing else,
with a ruleset that wants one approval, a passing status and an up-to-date branch, and
auto-merge allowed. It is public where the account's plan keeps rulesets and auto-merge to
public repositories, as GitHub Free does. In it, a pull request in each state the merge
screen draws, and each write sent from the app: the four above, a plain merge that GitHub
refuses, and the checkout from item 2. What GitHub answered goes into the stand-in where it
differs, and into `AGENTS.md` with the date.

Run by a person, or by an agent with the owner's yes for that run. Never by CI, and never
against a repository that holds anything.

**Run on 2026-12-22**, by hand, with the commands the merge screen builds. The ruleset had
the admin role on its bypass list, and the repository was archived after.

- `gh pr update-branch N --repo R` on `BEHIND`: updated. The next read says `UNKNOWN`, then
  `BLOCKED`, and the new head has no checks until one reports.
- `gh pr merge N --merge --auto --repo R` on `BEHIND` with a review missing: taken.
  `autoMergeRequest` is set and `viewerCanDisableAutoMerge` turns true.
- `gh pr merge N --disable-auto --repo R`: taken, and both go back.
- `--admin --match-head-commit SHA`, on `BEHIND` and on `BLOCKED`: merged.
- The same with a commit that is not the head: `GraphQL: Head branch was modified. Review
  and try the merge again. (mergePullRequest)`.
- A plain merge on `BEHIND` and on `BLOCKED`: gh refuses by itself, in three lines. The
  second and third name `--auto` and `--admin`.
- With no terminal gh prints nothing when `--auto`, `--disable-auto` or an `--admin` merge
  works. Only the exit status says so.
- A pull request that is behind and lacks a review reads `BEHIND`, never `BLOCKED`.

**Run from the app on 2026-12-24**, at 44af12e, in another repository of invented pull
requests, with the admin role on its ruleset's bypass list. GitHub took each write:

- `Update branch` on `BEHIND`, which was then `BLOCKED`.
- `Merge when ready` on `BLOCKED`. It merged by itself once its check passed.
- The bypass on `BLOCKED` with a review missing, and on `BEHIND` with a failed check too.

Left: `Stop auto-merge` from the app, a pull request with conflicts and item 2's checkout,
and `Merge when ready` going through once its review arrives (that takes a second account).

**Requests and writes.** None added to the app.
**Done when** each of those writes has an answer from GitHub written down, and the
repository is gone.

## 5. GraphQL held to GitHub's schema (done)

**Why before item 8.** Two screens ask GraphQL already (`about.rs`, `pull.rs`), items 8
and 9 are GraphQL too, and `shots/schema` checks REST only. Every field `pull.rs` reads has a
default, so one misspelled in the query, the parser or the stand-in reads as false, zero or
empty and passes every other check.

**What.** `shots/schema` also checks every `api graphql` request in the stored calls against
GitHub's public GraphQL schema (`schema.docs.graphql`, published with GitHub's docs). It is
pinned already, as `GRAPHQL_PIN` in `shots/schema`, and every run of that script outside a
sandbox keeps it at `${XDG_CACHE_HOME:-~/.cache}/github-tui/graphql-<pin>.graphql`, so the
build reads it from there:

- every field the query selects exists on its type, and every argument on its field;
- the stand-in's answer has only fields the query selected.

Python, standard library only, as the REST half is. A query parser is needed; the queries
this app sends use no fragments and no directives, and the checker may refuse those.

Also here: `gh pr list --json` and `gh secret list --json` name their fields in the request,
so check the stand-in's answer has exactly those fields.

**Requests.** None added.
**Done when** a misspelled field in `pull.rs`'s query, and one in the stand-in's answer to
it, each fail `shots/schema`, shown in the pull request.

## 6. After a merge, the clone catches up

**What.** One confirmed row on the merge screen once a merge has landed, where the
repository is cloned: switch to the default branch, pull, and delete the local branch that
was merged. gh skips every local step when `--repo` is passed, which this app always does,
so the clone is left on a branch that no longer exists on GitHub.

Offered only when the clone is on the merged branch or has it, and never when the working
tree has changes: the row then says so and runs nothing.

**Requests.** None. **Writes.** One new line in `CONFIRMED`: three `git -C` commands, run
one after another, stopping at the first that fails.
**Scene.** None: the stand-in answers nothing that writes, so no scene gets past a merge.
When the row is offered, and that it runs nothing over a changed working tree, are tests.

## 7. Approve all, and merge all when ready

**What.** Two items in the bulk menu, for a batch of Dependabot pull requests: `Approve all`
and `Merge all when ready`. Each is `gh` once for each ticked pull request, through `EACH`
as the other bulk items are: `gh pr review N --approve` and `gh pr merge N --auto`.

`Merge all when ready` is offered only where the repository allows auto-merge, which the
Pull Requests tab does not know today.

**Requests.** One, for the repository's `allow_auto_merge`, when the bulk menu first opens.
**Writes.** Two new lines in `CONFIRMED`.
**Scene.** `deep.scene`, the bulk menu with both rows.

## 8. Pull requests across repositories

**What.** A tab at the user level, after Repos: every open pull request that is waiting on
me or that I am waiting on, whatever repository it is in. Three groups: review requested,
mine, assigned. A row is the repository, number, title, review decision, checks, age.

**Requests.** One, when the tab is first shown, and one for `r`:

```graphql
query {
  review:   search(query: "is:open is:pr archived:false review-requested:@me", type: ISSUE, first: 50) { ...rows }
  mine:     search(query: "is:open is:pr archived:false author:@me",           type: ISSUE, first: 50) { ...rows }
  assigned: search(query: "is:open is:pr archived:false assignee:@me",         type: ISSUE, first: 50) { ...rows }
}
```

Written without the named fragment, which `shots/schema` refuses: each search spells out
`nodes{... on PullRequest{…}}`. Each row needs
`number title isDraft reviewDecision updatedAt url author{login} repository{nameWithOwner}`
and `commits(last:1){nodes{commit{statusCheckRollup{state}}}}`. `@me` is resolved by the
token, so it works when `user::login` is `None`.

A pull request in two groups is shown in the first only. A group cut at 50 says so.

**Keys.** `enter` opens that pull request's menu, the one `prs` already has. Items that need
a clone (checkout) are offered only when `index` has that repository on disk. `o` opens it
on github.com. `/` narrows across all three groups.

**Writes.** None new: the menu's are already in `CONFIRMED`.
**Scene.** `account.scene`, a shot of the tab and one of a menu opened from it.
**Prior art.** gh-dash's sections, which are saved searches. This is the same idea with the
three searches fixed. Configurable searches wait for the config file (item 18).

## 9. The pull request pane beside the list

**Built.** A pull request's menu and the merge screen draw it (`src/pull.rs`): the
description, each check that did not pass, the review decision and how many approvals are
missing, behind and ahead, and why it cannot merge.

**What.** The same beside the list, on a repository's Pull Requests tab and on item 8's
tab, for the pull request the cursor rests on, with each review's text and the changed
files with their `+`/`-`.

The Pull Requests tab is `Split::Sidebar`: filters, then the list, no pane. Where the pane
goes is a question of looks, so the pull request proposes one layout with pictures.
tui-core has one with a third column, `Split::SidebarListPane`, which item 13b takes.

**Requests.** One GraphQL request for each pull request the cursor rests on, none for one
it does not, and none again for one already read unless `updatedAt` has moved.

**Rule 8 applies.** While it has not arrived the pane says so; refused or failed, it says
which and why. A review's text is somebody else's: it goes through the same scrub a log
does before it is drawn.

**Scene.** A shot with the pane on a pull request that has a failed check and a requested
change.

## 13. Issues

A repository tab: filters, the list, the issue under the cursor beside it, and a menu. It
is roest1/github-tui#2, built in four pull requests and one run against GitHub, in the
order below. Each is done when it is merged and says so here.

**After item 5.** The list and the issue are GraphQL. Until `shots/schema` checks GraphQL,
a field misspelled in a query, in the parser or in the stand-in reads as empty and passes
every other check.

**Where this departs from what the port had planned:**

- *It is built before a week of using github.com's issues.* That rule kept an unused
  feature from setting a screen's shape. The shape here comes from Pull Requests, which is
  in use, and the goal since is every part of GitHub (the top of this file).
- *The list is one GraphQL request, not `gh issue list --json`.* gh's command has no total,
  so a list cut at 50 could not say of how many, and its `comments` field fetches every
  comment to count them. The query also brings whether issues are on and what the viewer
  may do, which would be a second request.

### The three requests

Each was sent to GitHub on 2026-12-23 and every field is in the schema `shots/schema` pins
(`GRAPHQL_PIN`). All three go through `Req::Cmd` as `gh api graphql`, with `-f` for the
names and `-F` for a number, as `pull::req` does.

**The list.** `$states` is `-f 'states[]=OPEN'`, `CLOSED`, or left out for both:

```graphql
query($owner:String!,$name:String!,$states:[IssueState!]){
  repository(owner:$owner,name:$name){
    hasIssuesEnabled isArchived viewerPermission
    issues(first:50,states:$states,orderBy:{field:CREATED_AT,direction:DESC}){
      totalCount
      nodes{number title body state stateReason createdAt updatedAt isPinned locked
        author{login} assignees(first:10){nodes{login}} labels(first:20){nodes{name color}}
        milestone{title} issueType{name} comments{totalCount}
        subIssuesSummary{total completed} issueDependenciesSummary{blockedBy blocking}
        closedByPullRequestsReferences(first:5){nodes{number}}}}}}
```

Measured on cli/cli, 50 of 1105 open issues, best of three: 1.2 s and 209 KB. The bodies
are 0.2 s of that, and having them is why the pane needs no request of its own. The five
`viewerCan…` fields added 0.6 s to a list without them, so they are asked for one issue at a
time.

**One issue**, when its menu opens and after each command the menu runs:

```graphql
query($owner:String!,$name:String!,$number:Int!){
  repository(owner:$owner,name:$name){issue(number:$number){
    number title body state stateReason locked activeLockReason isPinned updatedAt
    viewerDidAuthor viewerCanClose viewerCanReopen viewerCanLabel viewerCanAssign
    viewerCanUpdate viewerCanDelete viewerCanSetMilestone viewerCanType
    duplicateOf{number title} parent{number title state}
    subIssues(first:50){totalCount nodes{number title state}}
    blockedBy(first:20){totalCount nodes{number title state}}
    blocking(first:20){totalCount nodes{number title state}}
    closedByPullRequestsReferences(first:10,includeClosedPrs:true){nodes{number title state isDraft}}
    linkedBranches(first:10){nodes{ref{name}}}
    comments{totalCount} participants{totalCount}}}}
```

**What a picker offers**, the first time a picker or the new issue form opens:

```graphql
query($owner:String!,$name:String!){
  repository(owner:$owner,name:$name){
    labels(first:100,orderBy:{field:NAME,direction:ASC}){totalCount nodes{name color description}}
    assignableUsers(first:100){totalCount nodes{login name}}
    milestones(first:50,states:[OPEN]){totalCount nodes{title}}
    issueTypes(first:25){totalCount nodes{name description}}}}
```

A repository under a user's account has issue types too: roest1/github-tui answered Task,
Bug and Feature.

**How many.** None when the app starts, and none as the cursor moves. The list: one when
the tab is first shown, one for each state first chosen, one for `r`, and one after a
command lands (rule 5). One issue: one each time its menu opens, one after each command it
runs. The picker's: one, and one for `r` on a picker.

### 13a. The filters and the ticks, shared (done)

**What.** `prs.rs`'s sidebar and ticks are in `src/filters.rs`, for both tabs: `Control` and
its rows, the walk from a sidebar row to a control and an option, the ticked set kept by
number with what `/` has left of it, the count row that is always there, and `EACH`.
Issues would otherwise be a copy of a thousand lines that then drift apart.

Not here: the user dropdown that opens with me ticked, which the sketch
(`github-tui-design.md`) asks of both tabs. It changes how Pull Requests behaves, and this
step changes nothing.

**Requests.** None. **Writes.** None.
**Done when** `shots/check` passes with no file under `shots/golden` changed, and
`shots/crawl.calls` is the same.

### 13b. The tab, read

**What.** `Issues` between Branches and Pull Requests, where the sketch has it, drawn as
`Split::SidebarListPane`: the filters, the list, and the issue under the cursor in the
pane. `<` folds the columns away one at a time, as tui-core has it. Pull Requests is found
by name after this, not as tab 2 (`TAB_PRS`).

*It asks when it is first shown.* tui-core's `Host` ticks only the tab on show, so the
first tick asks. `Prs::open` asks as it is built, which is item 11's to change and not to
copy. A scene that crosses the tab on its way to Pull Requests gains the list request in
its stored calls, and nothing else in them moves.

*The filters.* `state` (open, closed, all), `sort` (newest, oldest, recently updated, most
commented), `created by`, `assigned to`, `labels`, `milestone`, and `new issue`, which
13c makes work. `state` asks GitHub. So does `sort` when the list was cut, with the order
in the request (`CREATED_AT`, `UPDATED_AT` or `COMMENTS`, either direction): the oldest of
the newest 50 is not the oldest. A list that is whole is put in order here. The rest
narrow what came back, and their options are read off it, as on Pull Requests.

*The count row says a cut list is cut*: `50 of 1105`, from `totalCount`. The filters and
`/` look only in those 50, and the row says that while one is set. Asking GitHub for the
rest belongs with paging, for every list at once.

*A row* is the tick, the number, the title, then author, age, labels, how many comments,
`2/5` for sub-issues and `blocked` where something is in the way, and a badge. The badge is
a glyph and a word: `open`, `done`, `not planned`, `duplicate`. Open is U+F41B in green and
done is U+F41D in purple, both from the board's shortlist. The other two are the closed
glyph, dim, until the board has a pick for each. A pinned issue is first, whatever the
sort, and says so. A label takes GitHub's colour through `on_dark`.

*`/` takes* `author:`, `assignee:`, `label:`, `milestone:`, `type:`, `is:` (open, closed,
pinned, locked, blocked) and `reason:` (completed, not-planned, duplicate), with `@me`
where a login goes.

*The pane* is the issue under the cursor, from the list's own answer: the title, who
opened it and when, the state and its reason, labels, assignees, milestone, type,
sub-issues as a bar, how many are blocking it, the pull requests that close it, how many
comments, and the body. The body is somebody else's text: it goes through `markdown` and
the scrub a log gets. The conversation is not drawn. A thread view is to come from
tui-core, where other apps share it, and until then the pane has the count and `o`.

*Four things the list can be that are not a list*, each its own words (rule 8) and each a
row the walk counts (rule 1): asking; failed or refused, with the reason; issues turned off
(`hasIssuesEnabled`), which GitHub answers as an empty list (torvalds/linux, 2026-12-23)
and which has to read as off;
and none. With no open issues and no filter set the row says so and the pane draws a beach
with an umbrella, U+1F3D6, as a picture (`Pane::image`) where
`tui_core::image::supported()`, and as the emoji where not: "No open issues. Take a
vacation." Filters that hide everything are a fifth, and say how many they hid.

The picture is a PNG in the binary. Take Noto Emoji's (googlefonts/noto-emoji,
`png/128/emoji_u1f3d6.png`), whose images that repository puts under Apache-2.0. The pull
request confirms that from its `LICENSE` at the commit taken and names both.

**Keys.** `space` ticks and `a` ticks what is on show, though nothing acts on a tick until
13d. `o` opens the issue on github.com. `enter` opens the issue's menu, which in this step
has the pane and `Open in browser`. `l` moves between the columns and runs nothing.

**Requests.** The list, as counted above. **Writes.** None.
**The stand-in.** `sam-dev/lighthouse` gets issues that between them draw every shape: open,
pinned, blocked, with sub-issues, with a type, with a milestone, closed by a pull request,
not planned, a duplicate, locked, and a title too long for its row. Every other repository
has none, which is the beach.
**Scenes.** A new `issues.scene`: the tab on an open issue, the closed list with its three
reasons, `/` narrowing, the menu, and the beach on a repository with none. One shot of the
tab in each of `narrow.scene`, `split.scene` and `half.scene`. The tab and the menu in
`SHOWN`.
**Tests.** `rows` and `at` agree in all five shapes. Issues turned off is seeded
(`Fetcher::seed`), since none of the crawl's four answers is that one.

### 13c. One issue's menu, and a new issue

**What.** The menu reads the issue (the second query) each time it opens, and is made
again when the issue changed under it, as `PrMenu::sync` does. A row that writes is there
only once the read has landed and only where GitHub says the viewer may (`viewerCan…`), so
somebody else's repository offers what a reader has: `Comment`, and closing an issue the
viewer opened. An archived repository offers none and says why once. While the read is out
or refused the menu says which (rule 8) and has `Open in browser`.

The pane under the menu adds what the list did not ask for: the parent, each sub-issue,
what blocks it and what it blocks, each by number, title and state; the pull requests and
branches linked to it; what it duplicates.

Every command names its repository with `--repo`, asks before it runs, and runs off the
main thread through `gh::exec`. Where the last column names a permission and not a
`viewerCan…` field, GitHub has no field for it: 13e finds what it refuses, and the row
follows.

| Row | Command | Offered when |
| --- | --- | --- |
| Comment | `gh issue comment N --body …` | not locked, or the viewer can triage |
| Close as completed | `gh issue close N --reason completed` | open, `viewerCanClose` |
| Close as not planned | `gh issue close N --reason "not planned"` | open, `viewerCanClose` |
| Close as a duplicate of… | `gh issue close N --duplicate-of M` | open, `viewerCanClose` |
| Reopen | `gh issue reopen N` | closed, `viewerCanReopen` |
| Edit title / body | `gh issue edit N --title … --body …` | `viewerCanUpdate` |
| Labels… | `gh issue edit N --add-label … --remove-label …` | `viewerCanLabel` |
| Assignees… | `gh issue edit N --add-assignee … --remove-assignee …` | `viewerCanAssign` |
| Milestone… | `gh issue edit N --milestone …` or `--remove-milestone` | `viewerCanSetMilestone`, and the repository has one |
| Type… | `gh issue edit N --type …` or `--remove-type` | `viewerCanType`, and the repository has types |
| Pin, Unpin | `gh issue pin N`, `gh issue unpin N` | the viewer may push |
| Lock, Unlock | `gh issue lock N`, `gh issue unlock N` | the same |
| Start a branch | `gh issue develop N --name …` | the viewer may push |
| Go to PR #M | switches to Pull Requests on it (`PrJump`) | a pull request closes it |
| Delete | `gh issue delete N --yes` | `viewerCanDelete`; `danger()` |
| Open in browser | | always |

*A comment and a body are typed in the text box and kept in `drafts`* until GitHub has
them, as a pull request's are. *An edit sends only what changed.* *The form reads the
issue again each time it opens.* Each of these was a bug on Pull Requests first, and
"Things not to undo" says how.

*Labels, assignees, milestone and type are picked from a list, never typed.* The picker
opens with what the issue has ticked, and what it sends is the difference: a name that was
ticked and no longer is goes to `--remove-…`. Whoever is assigned and whatever label is on
the issue is a row even when the picker's request failed or was cut at its page, and a
short list that may not be the whole one says so, as the reviewer picker does. The picker
is written so Pull Requests' `Add a label` and `Add a reviewer`, which are typed, can take
it. Moving them is not this step.

*`new issue`* in the sidebar opens a form: title, body, labels, assignees. It sends
`gh issue create --title … --body …` with both flags always, so that gh has nothing left
to ask where there is no terminal, and `--label` and `--assignee` when any were picked.
Issue templates and forms are not read: the form says when the repository has some, and
that `o` opens github.com's chooser.

*No gh version is required.* A row whose flag an older gh does not have is drawn as
unavailable and says which version has it. `--duplicate-of`, `--type` and `--remove-type`
are the newer ones here. The step finds the version each arrived in from cli/cli's
releases; v2.88.0 and v2.94.0 are the two whose notes name them.

**Requests.** One issue and the picker's, as counted above.
**Writes.** New lines in `CONFIRMED`, one for each kind of command in the table and
`gh issue create --title --body`.
**The stand-in** answers the second and third queries for `sam-dev/lighthouse`.
**Scenes.** In `issues.scene`: the menu on an open issue, the menu on a closed one, the
label picker, the edit form, the new issue form, and a close waiting on `y` with its
command in the corner. Each new screen in `SHOWN`.
**Tests.** The ones each Pull Requests screen has: every item that writes asks first, no
command depends on the working directory, the menu offers only what applies, a menu that
ran something makes the list ask again and one that was only looked at does not, and the
cursor stays on the issue when a close takes it out of the list (rule 6).

### 13d. Several issues at once

**What.** With any ticked, `enter` on the count row opens a menu that acts on what is
ticked and on show, as on Pull Requests. Each item is `gh` once for each issue, through
`EACH`:

- `Close as completed` and `Close as not planned`: `gh issue close N --reason …`
- `Reopen`: `gh issue reopen N`
- `Add labels…` and `Assign…`: the picker with nothing ticked, then
  `gh issue edit N --add-label …` or `--add-assignee …`

The menu is offered where the viewer can triage (`viewerPermission` of `TRIAGE` or more).
Below that the count row says why not.

**Requests.** None new. **Writes.** Five lines in `CONFIRMED`, each `each: gh issue …`.
**Scene.** In `issues.scene`, the bulk menu with three ticked.
**Tests.** A bulk action touches only what is ticked and on show, and what `/` hides is
not acted on.

### 13e. The writes, run once against GitHub

**Why.** The stand-in refuses nothing, and none of these commands has run from this app.

**What.** In a repository made to be thrown away, as item 4's was: each command in 13c's
table and 13d's list, once, with what gh printed and how it exited with no terminal. And
the refusals the app should word well: closing a closed issue, pinning a fourth, a label
that is not there, a duplicate of a number that is not an issue. What GitHub answered goes
into the stand-in where it differs, into this section, and into `AGENTS.md` with the date.

Run by a person, or by an agent with the owner's yes for that run. Never by CI.

**Done when** each command has an answer from GitHub written here and the repository is
gone.

### Left out, on purpose

Transferring an issue; changing a parent, sub-issues or what blocks what, which are shown
and not edited; projects; reactions; templates and forms; and the conversation. Issues in
item 8's tab follow item 8.

## 20. A branch with a merge queue

**Why.** A merge queue has GitHub merge approved pull requests one after another, each tested
on top of the ones before it. On a branch that has one, `gh pr merge` takes a pull request
whatever `mergeStateStatus` says, and adds it to the queue or has it added when it is ready
(`canMerge` and `merge` in cli/cli's `pkg/cmd/pr/merge/merge.go`, read at 8fcd6a6 on
2026-12-23). The merge screen does not ask whether there is a queue, so there:

- `Merge PR #N` is not armed on `BLOCKED` or `BEHIND`, though gh would take it;
- gh refuses `--delete-branch`, with `--auto` and `--admin` too, and `Delete head branch`
  starts ticked in a repository that deletes branches on merge;
- the merge method is offered, and the queue sets its own;
- the bypass does not say that `--admin` merges at once, ahead of the queue.

**What.** Where the branch has a queue:

- `Add to merge queue` is a row in place of `Merge PR #N` and `Merge when ready`, armed on
  `BLOCKED` and `BEHIND` as well.
- The method and `Delete head branch` are not rows, and no command carries either flag.
- A pull request already in the queue says its place and state, and arms nothing: gh answers
  that it is already queued.
- The bypass, still `--admin`, says that it goes ahead of the queue.

Taking a pull request out of the queue is left out: `gh pr merge` has no flag for it.

**Requests.** None added: `isMergeQueueEnabled`, `isInMergeQueue` and
`mergeQueueEntry{position state}` in `pull.rs`'s query, all in the schema `shots/schema` pins.
**Writes.** One new line in `CONFIRMED`: `gh pr merge N --match-head-commit SHA`, with no
method.
**Scene.** `merge.scene`, with two pull requests in a repository of the invented account that
has a queue: one blocked, one in the queue.

**Measure first**, because all of the above is read from gh's source and none of it was run:
what `mergeStateStatus` and `viewerCanEnableAutoMerge` say on such a branch, and what GitHub
answers for a draft and for a conflict. Only an organization's repository can have a queue,
and a private one only on Enterprise Cloud
([GitHub's docs](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue),
2026-12-23), so it takes a public repository made to be thrown away, in an organization.

## Not specified yet

Each needs its requests, writes and scenes written here, as above, before it is built. A
build that reaches one of these stops and says so. Items 13, 20, 22 and 23 are specified, above.

10. **Merge settings.** In a repository's Settings tab: the allowed methods, auto-merge,
    delete branch on merge, and "always suggest updating pull request branches", which
    decides whether `Update branch` is offered. `gh repo edit` has a flag for each.
11. **Ask when shown, and a limit on every `gh` call.** Opening a repository asks for
    `actions/runs?per_page=100` and `actions/runs?per_page=40`, and for every tab's data
    before any tab but the first is shown. And a call waits for as long as gh does: on a
    hung network the merge screen's spinner turns for good. What has a limit is a command
    sent as `Req::Exec`, as a menu's are (`EXEC_LIMIT` in `src/gh.rs`). What has none is
    every read, and `Req::Do`: the merge screen's commands, and a rerun or a cancel.
12. **The message of a squash or a merge commit.** Show the message GitHub will write, and
    let the subject and the body be edited: `--subject` and `--body`.
14. **Notifications.** At the user level: unread, by reason, with done, mute and open. See
    gh-news.
15. **Security and quality.** Dependabot, code scanning and secret scanning alerts, and code
    quality findings (`code-quality/findings`). Read-only first (roest1/github-tui#3).
    The alerts are `dependabot/alerts`, `code-scanning/alerts` and `secret-scanning/alerts`
    under the repository, and its advisories are `security-advisories`. Each needs a scope a
    default `gh` token may lack, so a group that is refused says `gh auth refresh -s …` on
    its row, as `scopes` has it. A list that is turned off for the repository must not look
    like one that is empty. Dismissing an alert is a write with a required reason.
16. **Review in the app.** The diff, with comments on lines, pending reviews and suggestions.
    See octorus and gh-review. Until then the menu's `gh pr diff` and `o` are the review.
17. **A live check before a release.** `shots/live`: item 4 as a script. The reads against
    real GitHub, the writes against a repository made to be thrown away. Run by a person,
    never by CI.
18. **A config file.** Saved searches for item 8, keys, the palette. `src/prefs.rs` keeps
    one setting so far, the page age, in `~/.config/github-tui/settings.json`.
19. **Releases.** Binaries on GitHub Releases. crates.io needs tui-core published first: it
    cannot take a git dependency.
21. **A document's keys, where tui-core has to change.** Three things a document Neovim
    draws cannot do with the tui-core `Cargo.lock` pins. The footer says `enter widen` while
    a link is marked, and the line over the document says where `enter` goes: a
    canvas has to be able to name its keys. A document is a screen with a list beside it
    (its headings), because no screen opens with its pane on the whole window. And text,
    where there is no Neovim, has no row to be on, so no link in it is followed: tui-core's
    pane stops (roest1/tui-core#47) are that row, once `markdown` says which line a link is on.
24. **Click a link in the README pane** (roest1/github-tui#25). The keys follow one; the
    mouse does not. It needs tui-core's mouse (roest1/tui-core#24), where whether it is
    always on is still to be decided.
25. **Who starred and forked** (roest1/github-tui#32). Both lists, their requests and what
    to watch for are in the issue. To decide: where the lists on About open, and whether the
    list across repositories is a tab or part of Account.

After those, in no order yet. Each line is what is missing.

- **Pull requests.** A closed one is reopened from the bulk menu only. A label or a reviewer
  is typed, and cannot be removed; there is no assignee or milestone. `Approve` takes no
  comment, `Request changes` one line, and there is no review that only comments.
  `Update branch` cannot rebase (`gh pr update-branch --rebase`).
  A required check that has not reported yet is not named: after `Update branch` GitHub says
  `BLOCKED` with no checks (item 4), where github.com lists it as expected. The rule's required
  contexts say which are missing.
- **Actions.** `/` finds a workflow, a status, an event or who started a run only in the
  newest 40 runs. GitHub is asked for a branch or a commit and for none of those, so an
  older run is not found. One job cannot be rerun, nor a run rerun with debug logging. A run waiting
  for a required reviewer, or a fork's waiting to start, cannot be approved or rejected. A
  workflow cannot be enabled or disabled. Artifacts cannot be listed or downloaded, and
  caches cannot be listed or deleted. A running job has no log: whether any documented
  endpoint serves one is not known.
- **Secrets and settings.** Actions variables have no screen. The organization's shared
  secrets and Dependabot's are not listed. Which branches may deploy to an environment
  cannot be changed. SSH and GPG keys cannot be added or deleted. Past item 10's merge
  settings: visibility, archiving, collaborators, webhooks, deploy keys, the homepage, and
  starring or watching.
- **Parts of GitHub with no screen.** Insights (traffic first; About has the contributors'
  charts), releases and tags, commit history, and opening a repository that is not cloned.
  Discussions, wiki and projects, once it is decided that they are wanted.
- **Organizations.** A team does not open to its members or repositories, and nobody can be
  invited or removed.
- **Every screen.** A list stops at its first page, with no way to load the next. How much
  of the rate limit is left is never shown. Only github.com, and one account at a time.
- **Copying.** A URL or a commit sha cannot be copied. Lower still, a branch's name, which
  github.com has a button for beside each branch.

## Left over

Small fixes and things not yet tried. It is not numbered, so it does not change what gets built
next.

- **The README's pictures.** `docs/media` is from 2026-12-21, and screens have changed since.
- **Two tests that depend on the clock.** `a_request_in_flight_is_not_an_idle_screen` and
  `a_confirmed_rerun_is_sent_and_not_waited_for` (`src/runs.rs`) expect to be woken after
  `IN_FLIGHT`. In the last tenth of a second `sync::second()` is shorter and wins: started
  there, each failed 10 times in 10 (2026-12-29).
- **How often a screen reads GitHub.** The intervals are starting values, to be tuned by
  measuring.
- **Actions does not say that its list was cut** at its newest 40 runs.
- **An admin whom a ruleset leaves out is still offered the bypass** (#37), and GitHub
  refuses it.
- **Never run against GitHub:** the warning about an unpushed branch (#20), and in a
  workflow's form, picking an environment from a list and a `choice` with no default (#50).
- **Narrow windows.** Titles on Actions are cut to about 26 characters at 100 columns (#23),
  and a README scrolled at 60 has no room for the footer's hint (#24).
- **A badge linked from the web is not drawn** in a README (#13): the plugin draws local
  files.
- **The `created by` dropdown does not open with the viewer ticked** (#35).

## Done

- **More on the merge screen** (#16, #30): `Update branch`, `Merge when ready`,
  `Stop auto-merge` and merging past the rules, each where GitHub says the viewer may.
