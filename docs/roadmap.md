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

## 1. GraphQL held to GitHub's schema

**Why first.** Items 2 to 4 are GraphQL, and `shots/schema` checks REST only. Without this,
the stand-in's answers to them are unchecked inventions.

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
**Done when** a misspelled field in `about.rs`'s query, and one in the stand-in's answer to
it, each fail `shots/schema`, shown in the pull request.

## 2. Pull requests across repositories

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

Written without the fragment if item 1's checker refuses fragments. Each row needs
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
three searches fixed. Configurable searches wait for the config file (item 10).

## 3. A pane for the selected pull request

**Built so far.** A pull request's menu and the merge screen draw it (`src/pull.rs`): the
description, each check that did not pass, the review decision and how many approvals are
missing, behind and ahead, and why it cannot merge. Left: the same beside the list, for the
pull request the cursor rests on, and each review's text and the changed files.

**What.** On a repository's Pull Requests tab, and on item 2's tab, the selected pull
request is readable without leaving: its description, each check with its result, each
review with its verdict, the changed files with their `+`/`-`, and whether it can merge and
why not (`mergeStateStatus`).

The Pull Requests tab is `Split::Sidebar` today: filters, then the list, no pane. Where the
pane goes is a question of looks, so the pull request proposes one layout with pictures. If
it needs a third region, that is a change in tui-core, which this scope allows.

**Requests.** One GraphQL request for each pull request the cursor rests on, none for one
it does not, and none again for one already read unless `updatedAt` has moved. It also asks
for `viewerCanUpdateBranch viewerCanEnableAutoMerge viewerCanDisableAutoMerge
viewerCanMergeAsAdmin autoMergeRequest{enabledAt} headRefOid`, which item 4 reads. All of
these exist on `PullRequest` (checked against the live schema on 2026-12-08).

**Rule 8 applies.** While it has not arrived the pane says so; refused or failed, it says
which and why. The description is somebody else's text: it goes through the same scrub a log
does before it is drawn.

**Scene.** A shot with the pane on a pull request that has a failed check and a requested
change.

## 4. More in the pull request menu

**Built so far**, on the merge screen and not in the menu: Update branch, Merge when checks
pass ("Merge when ready"), Stop auto-merge and Merge past the rules. Left: Watch checks.

Each is offered only when item 3's answer says the viewer can. While that is not known the
item is absent, never greyed with a guess.

| Item | Command | Asks |
| --- | --- | --- |
| Update branch | `gh pr update-branch N --repo R` | confirm |
| Merge when checks pass | `gh pr merge N --auto --repo R` | confirm |
| Stop auto-merge | `gh pr merge N --disable-auto --repo R` | confirm |
| Watch checks | `gh pr checks N --watch --repo R` | reads; add to `menu::check::kind` |
| Merge past the rules | `gh pr merge N --admin --match-head-commit SHA --repo R` | `danger()` |

All of these flags exist in gh 2.97 (checked 2026-12-08). "Merge past the rules" is shown
only when `viewerCanMergeAsAdmin` is true and `mergeStateStatus` is `BLOCKED`: with nothing
blocking, the ordinary merge is the right item. Its note says in words what is being passed
over, and `--match-head-commit` is the `headRefOid` the pane showed, so what merges is what
was looked at.

**Writes.** Four new lines in `CONFIRMED`.
**Scene.** `deep.scene`, the menu on a blocked pull request the invented account may bypass.

## Not specified yet

Each needs its requests, writes and scenes written here, as above, before it is built. A
build that reaches one of these stops and says so.

5. **Issues.** A repository tab shaped like Pull Requests: filters, list, pane, menu
   (close, reopen, comment, label, assign). Then issues in item 2's tab.
6. **Notifications.** At the user level: unread, by reason, with done, mute and open. See
   gh-news.
7. **Security.** Dependabot, code scanning and secret scanning alerts. Read-only first.
8. **Review in the app.** The diff, with comments on lines, pending reviews and suggestions.
   See octorus and gh-review. Until then the menu's `gh pr diff` and `o` are the review.
9. **A live check before a release.** `shots/live`: the reads against real GitHub, the writes
   against a repository made to be thrown away. Run by a person, never by CI.
10. **A config file.** Saved searches for item 2, keys, the palette.
11. **Releases.** Binaries on GitHub Releases. crates.io needs tui-core published first: it
    cannot take a git dependency.

## Known and not yet fixed

- Opening a repository asks for `actions/runs?per_page=100` and `actions/runs?per_page=40`,
  and for every tab's data before any tab but the first is shown. Fix with item 2's rule
  (ask when shown), as its own pull request.
