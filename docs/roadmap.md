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
- "Things not to undo" in `CLAUDE.md` still holds, and what the item decided is added there.
- The pull request shows before and after pictures from the scenes, which are of the
  invented account and nothing else.

Ideas come from the tools starred for this (gh-dash, gh-enhance, ghr, octorus, gh-news,
gh-review, gh-desk, octo.nvim, lazygit, gitui). Ideas only: no code is copied from any of
them without checking its license and saying so in the pull request.

Out of scope: staging, committing and rebasing. That is lazygit's job.

## 1. A repository opens on its tab strip

**What.** Opening a repository puts the keys on the tab strip, with About selected, where
today they start on About's first row, the description. From the strip `l` goes along
Branches, Pull Requests, Actions and Settings, and `j` goes down into About. Starting on a
row meant `k` first, every time, to reach any other tab.

If tui-core has no way for a screen to say it starts on the strip, that is a change there,
which this scope allows.

**Requests.** None added. **Writes.** None.
**Scene.** Every scene that opens a repository presses `ggk` to reach the strip. They lose
those keys, and the goldens show the strip lit on the first frame.

## 2. The merge screen sends nothing GitHub will refuse

**What.** Four things on the merge screen (`src/merge.rs`), which today arms `gh pr merge`
on `enter` whatever state the pull request is in:

- `Merge PR #N` on a pull request that cannot merge (a draft, conflicts, or
  `mergeStateStatus` of `BLOCKED` or `BEHIND` without the bypass ticked) is not armed. The
  row says why in the words the pane uses, and the cursor starts on the row that will work:
  `Update branch`, `Merge when ready`, or the bypass.
- A refusal is shown whole and wrapped. `gh::first_line` keeps one line, and gh's second
  line is the one that says what to do instead.
- On conflicts, `Checkout to resolve` is a row, running the `gh pr checkout` the pull
  request's menu has. Whether GitHub names the conflicted files is not checked: the item
  checks, and promises the names only if an API has them.
- The bypass is offered where GitHub says the viewer may: `viewerCanMergeAsAdmin`, which is
  on `PullRequest` in the pinned schema, in place of `viewerCanAdminister`. A ruleset's
  bypass list can name a role, a team or an app.

**Requests.** None added: one field more in `pull.rs`'s query.
**Writes.** None new. Checkout is confirmed from the menu already.
**Scene.** `merge.scene`: the cursor's starting row on the blocked pull request, and a new
conflicted pull request in the stand-in with `Checkout to resolve`.

## 3. The merge screen and the pane read again while checks run

**What.** `pull::Reader` asks again every 15 seconds while a check on the pull request is
unfinished, and stops when none is: the clock Actions has for its list, armed from what
arrived. It asks again only for GitHub's `UNKNOWN` today, so a screen opened while checks
run says "running" until `r`. A missing review is not waited on this way: nothing says
when it will come, and a clock that cannot stop is a request for as long as the screen is
open. `r` asks.

This is what "Watch checks" (`gh pr checks --watch`) was for. That item is dropped: it
hands the terminal to gh to show what the pane shows.

**Requests.** The one the screen makes, again, at most once in 15 seconds for a screen.
**Writes.** None.
**Scene.** None new: the clock is tested with `Fetcher::seed`, as Actions' is.

## 4. The merge screen's writes, run once against GitHub

**Why.** `gh pr merge --auto`, `--disable-auto`, `gh pr update-branch`, and `--admin` on a
pull request that is behind have only ever run against the stand-in, which refuses nothing.

**What.** A repository made to be thrown away, holding invented files and nothing else,
with a ruleset that wants one approval, a passing status and an up-to-date branch, and
auto-merge allowed. It is public where the account's plan keeps rulesets and auto-merge to
public repositories, as GitHub Free does. In it, a pull request in each state the merge
screen draws, and each write sent from the app: the four above, a plain merge that GitHub
refuses, and the checkout from item 2. What GitHub answered goes into the stand-in where it
differs, and into `CLAUDE.md` with the date.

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

Left: the same from the app's own screens, a pull request with conflicts, `Merge when
ready` going through once its review arrives (that takes a second account), and item 2's
checkout.

**Requests and writes.** None added to the app.
**Done when** each of those writes has an answer from GitHub written down, and the
repository is gone.

## 5. GraphQL held to GitHub's schema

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

Written without the fragment if item 5's checker refuses fragments. Each row needs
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
goes is a question of looks, so the pull request proposes one layout with pictures. If it
needs a third region, that is a change in tui-core, which this scope allows.

**Requests.** One GraphQL request for each pull request the cursor rests on, none for one
it does not, and none again for one already read unless `updatedAt` has moved.

**Rule 8 applies.** While it has not arrived the pane says so; refused or failed, it says
which and why. A review's text is somebody else's: it goes through the same scrub a log
does before it is drawn.

**Scene.** A shot with the pane on a pull request that has a failed check and a requested
change.

## Not specified yet

Each needs its requests, writes and scenes written here, as above, before it is built. A
build that reaches one of these stops and says so.

10. **Merge settings.** In a repository's Settings tab: the allowed methods, auto-merge,
    delete branch on merge, and "always suggest updating pull request branches", which
    decides whether `Update branch` is offered. `gh repo edit` has a flag for each.
11. **Ask when shown, and a limit on every `gh` call.** Opening a repository asks for
    `actions/runs?per_page=100` and `actions/runs?per_page=40`, and for every tab's data
    before any tab but the first is shown. And a call waits for as long as gh does: on a
    hung network the merge screen's spinner turns for good.
12. **The message of a squash or a merge commit.** Show the message GitHub will write, and
    let the subject and the body be edited: `--subject` and `--body`.
13. **Issues.** A repository tab shaped like Pull Requests: filters, list, pane, menu
    (close, reopen, comment, label, assign). Then issues in item 8's tab.
14. **Notifications.** At the user level: unread, by reason, with done, mute and open. See
    gh-news.
15. **Security and quality.** Dependabot, code scanning and secret scanning alerts, and code
    quality findings (`code-quality/findings`). Read-only first.
16. **Review in the app.** The diff, with comments on lines, pending reviews and suggestions.
    See octorus and gh-review. Until then the menu's `gh pr diff` and `o` are the review.
17. **A live check before a release.** `shots/live`: item 4 as a script. The reads against
    real GitHub, the writes against a repository made to be thrown away. Run by a person,
    never by CI.
18. **A config file.** Saved searches for item 8, keys, the palette.
19. **Releases.** Binaries on GitHub Releases. crates.io needs tui-core published first: it
    cannot take a git dependency.

After those, in no order yet: Insights (traffic first; About has the contributors' charts),
a repository's releases and tags, commit history, opening a repository that is not cloned,
starting a workflow, rerunning one job, and Actions variables.

## Done

- **More on the merge screen** (#16, #30): `Update branch`, `Merge when ready`,
  `Stop auto-merge` and merging past the rules, each where GitHub says the viewer may.
