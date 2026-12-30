# CLAUDE.md — github-tui

`github`: your repos, then everything about one, as a terminal UI. Built on
[roest1/tui-core](https://github.com/roest1/tui-core), and installed by
[roest1/dotfiles](https://github.com/roest1/dotfiles) as a plugin (`deps.conf`, `app/deps.sh`). Split out
of dotfiles on 2026-11-23 with its history. The entries below moved from dotfiles'
`tui/CLAUDE.md` as they were; trim them here. The port's history and the parity table are in
[`docs/decisions/`](docs/decisions/).

## Layout

- `src/` — the port. `about` (the README beside github.com's About column:
  description and topics, editable; license; the counts once; languages as
  linguist's bar; contributors, with the avatar in the pane), `markdown` (a README
  as pane lines), `nvim` (a README as Neovim draws it, with `nvim.lua`, the settings of
  the one that is ours, and `row.lua`, which row the keys are on), `branches` (the full-width branch table), `prs` (pull
  requests: filters in a sidebar, the list beside it), `filters` (what a filtered list has
  whatever it lists: the sidebar's dropdowns, the ticks, the row that counts them, and the
  loop a bulk action runs; the screen says which controls there are and which one asks
  GitHub again), `secrets`, `envs`
  (environments, and the reviewer picker), `rules` (the rulesets that apply to a
  branch, read-only), `menu` (a row's actions — the design's three-dots), `merge` (merging
  one pull request), `start` (starting a workflow by hand: the list of them, and a form
  made from the file's inputs), `pull` (one pull request as GitHub has it: the read both that
  screen and the pull request's menu draw), `pr_form` (writing or editing one), `drafts` (what was typed and not sent yet),
  `lost` (a command that failed after its screen was closed), `viewer` (a diff or a log,
  full width), `delta` (a diff in two columns), `charts` (About's donut and sparklines),
  `user` (the user level — the root, its Account tab, and the keys screen its Settings opens),
  `settings` (the Settings tab of the user level, an org and a repository), `readme` (a
  README in a pane, About's and the profile's, or another document, and the row the keys are on),
  `doc` (a document as a screen, beside its headings, and where each link in one goes), `orgs`
  (the org list and one org's tabs), `index` (every clone under
  `~/github`, read from disk), `root` (the repo tree — the user level's Repos
  tab), `news` (what a command made true, before GitHub is read again), `runs` (the Actions screen), `steps` (one run as a tree), `gh` (the
  threaded `gh api` caller and the cross-session cache), `scopes` (what the
  token may do, asked of the token), `model` (the API's types and the one place
  that says what a status MEANS), `render` (the pane bodies), `logs` (step
  slicing, log colouring, and scrubbing what a log may send a terminal), `keys` (which
  words in a footer are keys), `sync` (how often a screen asks
  again, and what it says when that fails), `prefs` (this program's own settings, kept in
  `~/.config/github-tui/settings.json`), `time`
  (ISO 8601 without a date crate), `paint` (the palette), `crawl` (test only: every key on every
  row of every screen, see the eight rules below), plus the lib/bin pair.
- `shots/` — what tui-core's `shots/run` takes pictures of. `*.scene` are the screens,
  `setup` makes the clones, and `bin/gh` is a stand-in that answers from an invented account:
  pictures go in public pull requests, so none may come from a real one. It answers nothing
  that writes. It is about one repository, `sam-dev/lighthouse`; every other one exists and
  is empty, which is how the crawl gets the empty shape of each screen, but for the one
  pull request with conflicts, in `sam-dev/tide-clock`. A screen that asks for something new needs its answer added there; `shots/run`
  lists what was asked for and not answered, and fails.
- `shots/delta/` — what a real `delta` drew, played back by `shots/bin/delta` and by the
  tests. That file says when and how to record them again.
- `shots/schema` — holds the stand-in, and the app's requests, to GitHub's published
  description of its REST API (github/rest-api-description) and its GraphQL schema
  (github/docs), each pinned by commit in the script. REST: every path is one GitHub
  documents, every query parameter is one the endpoint takes, and every field the stand-in
  answers with is in GitHub's answer with its type. GraphQL: every field and argument in a
  query is GitHub's, and the stand-in answers with nothing the query did not select. A query
  is written without named fragments and directives, which it refuses. So a field
  invented or misspelled in `bin/gh` fails CI rather than passing every other check on a
  screen the real API would break. It reads the requests from `shots/golden/*.calls` and
  `shots/crawl.calls`. What `gh pr list --json` and `gh secret list --json` answer is in
  neither, so there the stand-in has to have exactly the fields the request names.
- `shots/crawl.calls` — every request `src/crawl.rs` can make the app send, down every path a
  key opens. After a change that is meant: `CRAWL_UPDATE=1 cargo test crawl`, read the diff,
  commit it.
- `shots/golden/` — what every screen says (`<shot>.txt`) and what each scene asked `gh` for
  on the way to each shot (`<scene>.calls`). `shots/check` plays the scenes and compares; CI
  runs it, so a screen cannot change its words or its requests without the diff being in the
  pull request. After a change that is meant: `shots/check --update`, read `git diff
  shots/golden`, commit it. A new screen needs a scene and a line in `SHOWN` (`src/lib.rs`),
  which `every_screen_is_in_a_scene` reads off the source. The text is the same on any
  machine because the clock is `SHOTS_NOW` (`time::now`) and a path under home is drawn as
  `~` (`index::shown`); a screen that prints anything else that varies breaks that.

- `deps.conf`, `app/deps.sh` — what makes this a dotfiles plugin. A merge to `main` reaches
  every machine at its next `make install`, with no pin and no other repo's CI in between:
  this repo's CI is the only gate. It builds `origin`'s default branch, never the checkout.
- `docs/roadmap.md` — what gets built next, in order, each item with its requests, its
  writes and its scenes, and the checks every item has to pass. `suggest build` works from it.

## Things not to undo

- **Eight rules every screen follows, because each was broken in most of them.**
  A review found the same handful of mistakes screen after screen:

  1. *A placeholder or error row is a row.* When one row stands in for the
     items, the row walk resolves it to nothing. With the list failed and the
     old runs still held, `e` then `y` on "could not list runs" reran a run that
     was not on screen. Each screen has a rows/`at` agreement test covering its
     error and empty shapes.
  2. *A menu item that writes asks first.* `menu::check` holds the one audit —
     what counts as a read, which verbs `gh` prompts for itself — and each
     screen's structural test runs every item it can build through it. Setting a
     secret asks too, since its value is piped and `gh` no longer stops for it.
  3. *`l` only opens or moves on.* It never runs, pushes or closes.
  4. *No command depends on the working directory.* `--repo` on every `gh`,
     `-C` on every `git`, and `Item::in_dir` for the commands that have no flag
     for it.
  5. *After a write, re-read.* A menu built with `.marks(&writes)` hands each
     command to `menu::Writes`, which counts it when it lands, worked or not, and
     the screen underneath re-asks when the count has moved. The count belongs to
     `Writes` and not to the menu because `-` closes a menu while its command
     runs: a wait timer was set, the menu left, and the next change sent the old
     one back. Marking at OPEN refetched everything for a menu that was only
     looked at.
     A screen closed with its command out also leaves it with `lost`, in its
     `Drop`: the one that would have said it failed is gone, and an approval
     GitHub refused looked like one it took. `Told`, around every tabbed screen,
     says it until `r`.
  6. *The cursor follows the item.* When the screen's own action moves rows —
     a group closes, a dropdown is answered — it returns `Flow::Retarget` and
     says where. With no key to answer, `Tick::Retarget`: "Go to PR #208" closes
     its menu first, and landed on #214.
  7. *One tick.* `Fetcher::landed(&mut seen)` then `Fetcher::waiting()`. The
     order is load-bearing and lived in thirteen hand-written copies.
  8. *Failed is not loading and not empty.* `gh::Maybe` carries the third state
     to the pane; a refused list said "no workflow runs here yet".

  **`src/crawl.rs` holds every screen to 2, 3, 4 and 8 without being told
  which screens exist.** It builds what `main` builds over the invented clones
  and presses every key on every row, following every `Flow::Push`, four
  times: GitHub answering (the stand-in, `shots/bin/gh`), not answering yet,
  failing, and refusing. A write has to come out of `y` pressed straight after
  the key that asked; another key or a cursor move has to withdraw it; `l`
  runs and closes nothing; every command names its repository; and a refused
  screen has to look different from a waiting one and say why. Seven lists in
  that file are decisions, each with its reason beside it: `ONE_KEY` (what may
  run unasked), `OPENS_ELSEWHERE` (what `o` may open off github.com),
  `CONFIRMED` (every kind of write the crawl saw confirmed, so the rule cannot
  pass by reaching none), `ASKS_NOTHING`, `FOLDS_ITS_OWN`, `NOT_REACHED` and
  `LINKED` (a document only a link opens, which the crawl opens itself). A
  new screen needs nothing added; a new write shows up as a diff to
  `CONFIRMED`. Rules 1, 5, 6 and 7 are still each screen's own tests.

- **Avatars are cut to circles here and drawn as kitty placements.** The
  row's goes through `Row::pictured` (tui-core's `image::sync`), the pane's
  through `Pane::image`, and both only where `tui_core::image::supported()`.
  The row's PNG is drawn at `tui_core::image::row_pixels()`, because the
  terminal stretches it to its two cells. An avatar that will not decode
  shows no picture rather than the bytes as sent: kitty is sent PNG, and
  GitHub may answer JPEG. Avatars come through `gh api`, which sends the token to the API
  host only, and `about` asks `avatars.githubusercontent.com` and nothing
  else, because the URL arrives in a response.

- **A workflow's form is read from its file, at the branch it would run on** (`start`).
  GitHub has no request for the inputs. That file is the version that runs, and it is read
  only when the workflow is opened, so the list cannot say which can be started: that would
  be a request for each row. What has to stay true:

  *Every value on show is in the command, defaults too*, so the `y` is for exactly what runs,
  though a default changes in the file meanwhile. An emptied input shows its default again,
  because GitHub uses the default for one sent empty.

  *Inputs go as `-f`, never `-F`*, which takes a value beginning with `@` as a file to read
  and sends what it holds.

  *A number is checked here*, because GitHub starts a run with any text in one. The rest it
  refuses itself, and its words are shown.

  *The menu's row is `Act::open_later`.* `Act::open` builds the screen ahead, and every
  branch menu would ask for the workflows.

- **A repository opens with the keys on its tab strip.** Somebody opens one for any of its
  tabs, and from a row of About each of the others was a `k` away first. `Host` answers
  `opens_on_tabs`, and a screen around another hands it on (`RepoHost`, `Told`), or the keys
  are in the list again with nothing failing but the scenes. The cost is that the footer names
  the strip's keys on the first frame and not About's, which work there all the same. The
  user level still opens in its list: that is where the clones are.

- **About is the README beside the facts, and the pane never repeats a row.**
  Riley's pick on the design board (2026-12-11), over a list whose pane said
  the selected row again and was otherwise empty. So everything the list has is in
  view without moving: the description whole, the topics on a line, the bar
  always drawn. Only the languages and a contributor put something else in the
  pane, because they have something more to say. What makes it work: the rows
  are laid out to `list_cells`, the width the column has now and `LIST` at most, and a test
  holds them to it. The screen keeps that width, so `rows` and `at` wrap alike, and a
  window resized is `Tick::Retarget` with the cursor on the same item; a line a row
  runs on to is an `At::More`, drawn and never landed on; and linguist's colours
  are lightened (`on_dark`), since Lua's navy was not there on a dark terminal.

- **Neovim draws the README, in the pane, and `markdown` stands in for it.**
  Riley wants a README as close to github.com's as it gets (2026-12-11), which means type
  in several sizes and pictures, and scaled_markdown.nvim draws those. So `nvim` runs
  `nvim --embed`, attaches as a graphical Neovim would, and puts what it draws in
  tui-core's `Canvas`. The text shows until that is ready, about a second, and stays where
  there is no Neovim 0.12. What has to stay true:

  *The user's own Neovim first.* With the plugin in their settings, it is theirs that
  draws, so nothing is installed twice. Otherwise `NVIM_APPNAME=github-tui` and
  `src/nvim.lua`, which fetches the plugin at one commit into its own folder. Never their
  settings changed, never a plugin added to them.

  *No key reaches it.* What the pane's keys do is a fixed list of scripts that take numbers:
  six ways to move the row (`nvim::MOVE`), "put it here" (`nvim::TO_LINE`), "shade it"
  (`nvim::SHADE`), "mark this" (`nvim::MARK`), and `nvim::Act`, which is `p` play or pause,
  `f` a picture on the whole pane and back, `zh` and `zl` sideways. A README is a stranger's:
  `-R`, modelines off, and nothing typed at the pane can get to a command line. Forwarding the plugin's own keys
  would open one. `Nvim::lua` is the one place a script is run, and
  `no_key_is_ever_forwarded` holds it to that.

  *`Act` goes to what is in view*, not to the shaded row: the plugin's own keys go by the
  cursor's line, and `p` and `f` are pressed from the list as well, where no row is shaded.
  `zh` and `zl` move every wide block in view, not the first: at the end of a document the
  second could never be scrolled to be the first. From a picture on the whole pane they go to
  the other pictures. `nvim::ACT` calls the plugin's inner modules, which it may move: then
  nothing is on offer and the document is still drawn. So try the keys in a terminal before
  the commit in `src/nvim.lua` moves.

  *The keys are named on the pane's first line, and only those with something in view.* Not in
  the footer, which is tui-core's own while the pane has the focus. Neovim is asked again
  after it draws, and never after a batch that drew nothing: the answer to one of those is
  another, without end.

  *The terminal is not handed over.* A plugin writes to a terminal it thinks is all its
  own. `Screen::sent` takes the pictures out, answers its questions from tui-core's
  `probe`, and drops the rest. A question passed on would be answered as keystrokes.

  *It is a moment behind a resize.* The pane is drawn at its new width before Neovim has
  answered, so `Screen::room` cuts the old frame to it. Past Neovim's new edge nothing is
  ever drawn over, and a column of `…` stayed there.

  *Pictures are remembered here.* The plugin sends one once. After a clear the pane has to
  draw it again itself, so `Screen` keeps each until text goes over it.

  The clone's own file is opened when it says exactly what GitHub's does. Otherwise it is a
  copy of GitHub's text, given a name in the clone's folder (`beside`): pictures are found
  from there, and with the copy's own folder one edited line took them all away. A picture on the web is not drawn.

- **A link is followed where it is read, and each document is a screen.** Where Neovim
  draws a document, the row the keys are on is shaded and its first link is marked. `j` and
  `k` go a row down and up, `l` and `h` along the links of the row, and `enter` goes where
  the marked one does. That is so in About, in Account and in `doc`, since the three share
  `readme::ReadmePane`. A link to a markdown file of the repository opens that file as a
  screen (`doc`), so `-` goes back through them. Without Neovim a document is text, and a
  link in it is not followed. Rejected: a list of the links beside the document, which was
  no way to follow one; and a cursor on a character, with `]` and `[` to the next link and
  the one before, which Riley tried and turned down (2026-12-28), because a block cursor
  says the text can be edited. Not the mouse: tui-core leaves it to the terminal (its
  `term.rs` says what taking it cost). Not the plugin's own `<CR>`, which follows a link
  too: that is a key sent to Neovim. What has to stay true:

  *`j` never steps through links.* A row of six badges would take six presses to leave.

  *`h` leaves the pane from the first link, and from a row without one.* `l` on the last
  link does nothing. `enter` on a row without a link is tui-core's, and widens the pane.

  *`j` is a row of the screen, not a line of the file* (`gj`). A paragraph is often one
  line, and a link in its third row could not be reached. `cursorlineopt=screenline` is the
  same for the shade, or all of the paragraph lights up.

  *The row is ours, not the cursor's* (`row.lua`). A table row too wide for the window is a
  hidden line, and what shows is drawn over the next line that is not hidden. `gj` stopped on
  each hidden line with nothing moving, then jumped past the whole table (measured on a
  README with nine such rows: about 20 dead presses, then 27 rows at once). So on a drawn row
  the script keeps count and `Screen` does the shading. It also scrolls by itself, a row at a
  time: Neovim scrolls to a cursor past drawn rows by too much. scaled_markdown.nvim#41 fixed
  `CTRL-E` and the wheel there, and no key of the cursor's.

  *A key waits for the row it is about* (`Reader::arrived`). Neovim answers a move a moment
  later, and `jl` typed fast went along the links of the row before. If the answer is late,
  the key does nothing rather than open a link nobody saw marked.

  *Neovim shades and marks, and `Screen` does both again where the plugin draws over the
  text*: a table and wide code hid them. Where a link in a table is written says nothing
  about where it shows, so it is found on the row by its words, and by how often the row
  says them before it (`nvim::Words`). On a drawn row the cells are read along from the first
  row drawn there (`Map::drawn`), and one that says something else has no links: a guess could
  open the wrong one. A scaled_markdown.nvim of the user's from before 2026-12-22 draws a
  table's links as their source, so there a wide table has none.
  The color of the shade is asked of the window, since a theme can give one its own.

  *The mark takes no cell.* Brackets round a link can wrap the paragraph another way, under
  somebody who is only going along its links.

  *Text is held to 90 columns* (`readme::READING`), as the plugin holds tables and code, by
  an empty window on the right. Not by a narrower Neovim: a picture on the whole pane needs
  all of it.

  *`doc` is the document beside its headings.* A screen with a pane has a list (tui-core's
  `Split`), and a document's own is its outline: a row is a heading, moving to one brings
  it into view, and `o` opens it on github.com. `v` opens the README that way, which is
  also how a scene and the crawl get to `doc` with no Neovim. A document only a link opens
  the crawl opens itself (`LINKED` in `crawl.rs`), or the document GitHub will not hand
  over would be drawn by no test and its request held to no schema.

  *`yy` copies the code block the row is in*, as GitHub's button does, and with no line break
  at the end, which would run it where it is pasted. It is two `y`s to this pane and no
  prefix in tui-core, where one `y` answers a confirm.

  *The copy icon is on the box's border, and only on the block the row is in.* The code's own
  rows are full, and an icon on every box would say that `yy` goes to any of them. `Screen` finds
  the corner in what is drawn, `╮` with border before it, so a plugin that draws its box another
  way shows no icon and copies all the same. So does a block whose top has scrolled away.

  *Only numbers go to Neovim.* A move is a number and a count. Its answer is the line the row
  is on and the bytes of it that show, or what the drawn rows say, which is only held against
  the text. Which links are there is read from the text
  this program has (`doc::Map::on`), so Neovim is never asked what a link says or where it
  leads.

  *What `enter` will do is on the pane's first line before it is pressed*, the address
  whole. A link is a stranger's, and one that leaves github.com opens a browser.

  *The row is shaded from the first key the pane takes, until the pane is left.* tui-core
  does not tell a screen when the pane gets the keys. `l` from the list arrives as
  `Action::Open` on its way there, which is when `ReadmePane::act` shades it.

  *A link is a stranger's.* `doc::goes` is the one place that says where it leads. A path
  out of the repository is no link, and neither is any scheme but http and https.

  *The other documents are read from GitHub, like the README*, `contents/<path>` on the
  default branch, and the clone's own file is opened only when it says the same. So a clone
  that is behind shows what github.com does. Rejected: showing the clone's unpushed edits,
  since the app shows what is on GitHub.

  *A heading can be gone to only where Neovim draws.* tui-core scrolls a pane of text and
  takes no line from a screen, so there the footer says so.

- **`delta` draws a diff in two columns, and the viewer keeps the keys.** Like `gdiff` in
  dotfiles, but not handed the terminal: `j`, `/`, `n` and `r` are the viewer's. What has
  to stay true:

  *It is told where to put marks.* A file's name and a wrapped line look like any other row
  in what it draws, so `n` and `/` go by private characters the options in `delta::args`
  ask for. The user's own `[delta]` settings are read too, and cannot move one.

  *No long line reaches it.* It compares two lines in memory that grows with the square of
  them: one of 500 KB asked for 3 TB, and `--max-line-length` is not looked at when lines
  are wrapped. `delta::given` cuts them, and says so on the line.

  *One column is always there*: without `delta`, when it fails, in a narrow window, and on
  `s`, which stays on the line the cursor was on. Failing is said, not being installed is
  said only to `s`.

- **No test and no scene starts a Neovim.** `Reader::open` answers `None` under test, and
  `shots/bin/nvim` exits at once, so the goldens are the text. What it draws is checked by
  eye, in a real terminal: its picture depends on fonts and versions, and the plugin would
  come off the network.

- **Account is your profile page turned the way About is**, Riley's pick on the
  design board (2026-12-11): name, bio, links and achievements are the list, the
  profile README (`login/login`) is the pane. The token's rows are in Settings.

  *Achievements are in no API*, REST or GraphQL, at any scope (checked). They are
  read off the public profile page (`Req::Page`), so a change to GitHub's markup
  empties the list: the pane then says the page showed none and that it may have
  changed, never that there are none. `gh api` sends the token to github.com too,
  so the page is asked with `-H "Authorization: none"`, which replaces it
  (checked with `--verbose`). A badge's picture is fetched only from
  `github.githubassets.com`. The page and the links are asked for when the tab is
  first drawn, not at startup.

  *`o` on a link opens it off github.com*, the one screen allowed to
  (`OPENS_ELSEWHERE` in `crawl.rs`): the user typed those links into their own
  profile. Only http and https (`Link::new`).

- **No README is a 404, and the stand-in says so on purpose.** `ABSENT` in
  `shots/bin/gh` is an answer; `None` is a request nobody wrote an answer for,
  and still fails the run. The app reads the 404 as "no README" only while the
  repository itself can be read.

- **A log cannot drive the terminal.** A job's log is whatever a workflow
  printed, and a fork's pull request runs its own. It is fetched with
  `--allow-escape-sequences` for the colours, so `logs::scrub` keeps exactly
  those — `ESC [ … m` — and drops every other escape, every control character
  and every carriage return; `ESC ] 52` set the clipboard from the pane.
  tui-core does the same to everything it draws, but the pager and the cache
  file never pass through it, and names (`logs::plain`) lose their colours too.

- **`cargo test` runs no `gh`.** The fetcher has no workers under `cfg(test)`,
  does not prune and does not read the cache; a request stays in flight and a
  test puts the answer in with `Fetcher::seed`. Under test `gh::gh()` is the
  stand-in or a panic, never the real one: `gh::probe` is how `crawl.rs` lands
  answers on fetchers it did not build, and the only program it can start is
  `shots/bin/gh`. Screens ask as they are built,
  so with a pool behind them one test run was about 118 real calls on whoever's
  token was to hand.

- **`gh run rerun` and `cancel` go through the fetcher** (`Req::Do`). Run on
  the UI thread they froze the screen for a network round trip, with no
  timeout.

- **An environment's menu rebuilds itself after anything it runs.** Every PUT
  carries the whole environment, composed from what the menu was opened with —
  so a second change in the same menu sent the first one's old values back.
  `EnvMenu` refuses every key until the environment has been read again, and
  refuses for good if it is gone.

- **`Menu` items that open a screen are built with `Act::open(|| …)`.** The
  first is built ahead so its requests are already in flight; each later
  `enter` builds another. Holding the one screen made the row good for a
  single use, after which it closed the menu.

- **A placeholder row is a ROW, and `at()` has to count it.** The Environments
  screen draws "no environments yet" when the list is empty, so the rows below
  it sit where a single environment would have put them — and reading the
  position off `envs.len()` alone put `+ new environment` one row too high, on
  exactly the repo where creating one is the only thing the screen can do.
  `enter` on it did nothing.

  Same class as the `dots` console's conditional rows, and the same answer: the
  `At` walk and `rows()` are two readings of one list, so every screen with
  either gets a test asserting they agree — including in the empty shape, which
  is the one the first version of both got wrong.

- **A menu item that changes something asks first, and "the tool reports" is
  not the same as "the tool asks".** That conflation was a real hole, wider
  than it looked: `git push --delete` prints what it did and fails loudly on a
  protected branch, and `gh api -X POST .../rename` does neither — so deleting
  a remote branch was ONE `enter` from a menu row, behind a note claiming the
  tool confirmed it.

  `Item::confirm()` asks; `danger()` implies it and adds "cannot be undone".
  Where the tool genuinely does stop and ask — `gh pr create` for a title, `gh
  auth refresh` printing a code and waiting — neither flag is set, so there is
  still only ever one prompt.

  **The confirm comes AFTER the field**, so what you approve is the command
  with the name you just typed in it rather than a template. Only `y` acts; any
  other key withdraws, and so does moving the cursor. `focus` clears it
  unconditionally rather than only on a change — `app` calls `focus` only when
  the cursor moved, so the guarded version was equivalent with a subtlety to
  reason about, and that subtlety is the sort of thing that leaves a delete
  armed.

  Because this lives in `Menu`, every screen's menu has it. That is the shared
  confirm the decision doc kept listing as open.

  The first version returned early with `continue` after handling a field,
  which silently dropped a `Flow::Push` or `Flow::Pop` from `answered` — a
  screen asking for a name and then opening something with it did nothing. It
  is an `if/else` so control still reaches the bottom of the loop.

- **A fixed-width column is measured in CELLS, and the branch marker is where
  that bit.** The design asks for a lock glyph on protected branches. `U+1F512`
  is East Asian Wide — two cells — in the one column whose entire job is being
  fixed-width, and for a while the answer was to keep emoji out of it. The
  answer now is `tui_core::width`: the marker cell carries the lock and
  `branches::tests::the_marker_column_is_fixed_width` asserts the column in
  cells. It used to count the prefix in characters, and before that in bytes:
  `str::find` returns a byte offset and `★` is three bytes, so the byte version
  failed on a perfectly aligned row and would have passed on a broken one whose
  counts cancelled.

- **Every control is a dropdown, and bulk actions are a menu.** The PR mock
  draws state toggles, a sort order and a search in a header strip and five
  filters down the side. They are all the same thing — a named thing you open,
  pick from and close — so they are all sidebar rows, one control per row, and
  `enter` means exactly one thing. A header row holding four controls side by
  side would need column focus inside a row, which is the axis this does not
  have.

  `space` ticks a pull request, the key that toggles a section in `dots`. The
  first row of the list always says how many are ticked, and with any ticked
  `enter` on it opens a `Menu` whose items act on the set — so bulk actions
  cost no new region and no new keys, and inherit the confirm. The row is
  ALWAYS there, a line of text while nothing is ticked: when it appeared with
  the first tick it pushed every pull request down a row under a cursor that
  stayed where it was, and the next `space` ticked a different one.

  **A bulk action is `gh` once per pull request.** `gh pr close`, `reopen` and
  `edit` take exactly one number, so one command naming three is a usage error
  and nothing closes. The item is a `sh -c` loop (`EACH` in `filters.rs`) with the
  numbers as its first argument and the `gh` call as the rest — arguments, never
  script text. It is the one place a command goes through a shell.

  **Ticks are kept by NUMBER and dropdown picks by NAME**, never by position. A
  refresh reorders the list and grows the option lists, and a `Vec<bool>`
  indexed by position would silently move a tick onto a different pull request
  or a filter onto a different person.

  Only `state` refetches, because it is the only control that changes which
  pull requests EXIST. Author, assignee, involvement, labels, sort and the `/`
  search are all applied to the fifty that came back.

- **`/` takes the names github.com's search takes** (`author:`, `is:`, `label:`…), and
  tui-core's `filter` is what reads them. A list joins in by giving its rows `Row::field`s:
  Repos, Branches, Pull Requests and Actions do. The diff viewer has none on purpose, so
  that `-1` and `x: u32` are looked for as typed. What has to stay true:

  *What `/` hides, nothing acts on.* `a` ticked all fifty pull requests over a list
  narrowed to one, and "close" would have closed them. `Prs::narrowed` is told what is
  left, and `picked`, `a` and the count all go by `on_show`. Any other screen that acts on
  more than the row under the cursor needs the same.

  *It looks in closed groups.* Repos opens with every folder closed, so `/` there did
  nothing at all. `Screen::folds` hands over the open flags, in the order the groups are
  drawn, and the crawl holds every screen to it (`FOLDS_ITS_OWN` for the two that are no
  list of groups).

  *It looks only in what was fetched*: the newest 50 pull requests, the newest 40 runs. The
  pull request count says so when there may be more.

- **`enter` on a row opens that row's MENU, and that is the design's
  three-dots.** It needs nothing from `tui-core` — a menu is a list of rows and
  `Flow::Push` opens it. What it avoids is the only expensive part of drawing
  buttons on a row: putting the cursor ON one needs column-wise focus, a second
  navigation axis, and it collides with `h`/`l` meaning close/open everywhere
  else. The bash implementation already worked this way (thirteen actions on a
  PR row, seven on a branch), so this is the shape being ported.

  **A command runs off the main thread with the menu still up, where it can ask
  nothing.** So it is asked here, in a field or the text box, and `gh::exec` gives
  it a session with no terminal: with only stdin closed, `git` asked for a password
  on `/dev/tty`, over the screen. A command that fails says so in the pane, every
  line of it, and the footer has the line that names the error. The one item that
  still takes the real terminal is `gh auth refresh`. Where a tool only REPORTS
  afterwards, the menu asks first, and a destructive item always does.

  *What was typed is kept until GitHub has it*, by the screen underneath, in `drafts`. A
  comment survives a wrong key at the `y`, a send that failed, and the menu being closed:
  `esc` and `-` are the app's and close a screen without asking it, so the `esc` that
  the prompt says will cancel also took an hour of writing with it. The form opened again
  while its command is still out goes on from there, and does not send it twice. `u` in
  the form, after a `y`, is how to be rid of what was typed; in a menu, saving it empty.

- **A pull request edit sends only the fields that were changed.** The body
  arrives after the form opens, or does not. Sending everything the form held
  replaced a description with nothing when it was saved first. The form also asks
  again each time it opens, since what the fetcher remembers is from before the
  last save. A diff does too: approving from the one that was remembered approved
  a push nobody had read. So does the merge screen, on opening and after every
  command: the remembered pull request was still blocked once its checks had passed.

- **A new pull request names a base only once somebody picked one.** The clone's
  `origin/HEAD` can be missing, and stays where it was when the default branch moves, so
  a `--base` made from it aimed at the old one. Without the flag gh asks GitHub.

- **A jump to a pull request that is not listed asks again before it gives up.**
  Branches reads its own list, so it can name one this tab was read too early for. Until
  the answer is in, nothing is listed: the cursor would be on somebody else's, and `enter`
  opens what it is on.

- **A command is in the corner, whole, and nowhere else.** tui-core's box
  (`Screen::command`) has what the row under the cursor would run, in the words a
  person would type, and the pane is left for what the command is about. Showing
  the command IS the confirmation here, so what has to stay true:

  *A command waiting on `y` says so* (`CommandLine::asks`). Otherwise `y` is the
  box's own key, which copies, and no confirm in this program would hear it.
  Asking also lifts the box's five lines: an environment PUT is three hundred
  characters, and a confirm you cannot read all of is not one.

  *A screen that wraps a `Menu` hands its `command` on*, as `EnvMenu` and `PrMenu`
  do. Without that the menu still asked and nothing showed what for.

  *It is copied as it stands*, so `menu::typed_words` quotes what a shell would
  split or expand (`'reviewers[][id]=7'`), and a command that runs in a clone
  starts with the `cd` to it. Text somebody wrote, a comment or a description, is
  cut in the box and whole in the pane under the `y` (`menu::long_text`).

- **A footer is a list of keys, and its string is made from the list.** Every screen answers
  `footer_items`, so tui-core draws each key bright and what it does quiet, and `footer` is
  `keys::said`: written twice, the two would differ. A screen that wraps another hands the
  items on, or the whole footer goes back to one grey; the crawl fails one that does not.
  What has to stay true:

  *Only what is pressed is a key.* A notice, an error and `any other key cancels` are
  `keys::note`, so that beside a waited-on `y` the `y` alone stands out.

  *tui-core's own keys wrap* (`app::FooterKeys::Wrap`, in `main`). It cuts them unasked where
  they do not fit on the last line, which took `- back` off the wider screens.

  *Few words*, because a second line is a row the list loses. `Told` says `hjkl navigate` for
  `Host`'s sentence about `k` and the tabs, for the same reason.

- **A pull request is one read, and the merge screen and the menu both draw it.**
  `pull::Reader` asks GraphQL once for what github.com's merge box shows, with the
  repository's merge settings, and `pull::facts` draws it: checks, approvals,
  behind and ahead, and what is in the way. REST has no review decision. What has
  to stay true:

  *`Update branch` is a row only where GitHub has the button*
  (`Answer::offers_update`): behind, no conflict, and either the repository
  suggests updating or a rule wants the branch up to date. `gh pr update-branch`
  works anywhere; offered everywhere it read as a step to take before every merge.
  `viewerCanUpdateBranch` alone is true for a branch with conflicts (measured
  2026-12-22).

  *`UNKNOWN` is not an answer.* GitHub says it first and works the real one out
  behind the request. The reader asks again every two seconds, five times, and
  then says it is not known and asks as often as for any other; drawn as `open` it
  was a merge screen with nothing wrong on it.

  *Green is earned*, as on the list: a check counts as passed only when it says
  so, and the ones that did not are named under the bar.

  *How many approvals are missing is said only where the rules can be read.* A
  classic branch protection is hidden from anyone who is not an admin, and a code
  owner's review is not a count: both read "a review is still required".

  *The bypass is offered on `BEHIND` too.* GitHub says that, not `BLOCKED`, for a
  pull request that is behind and has no review either.

  *The bypass is offered to an admin, or where `viewerCanMergeAsAdmin` says so*
  (`Answer::offers_bypass`), never on that field alone: it was false for the owner of this
  repository, on pull requests only a missing review held, with the admin role on the
  ruleset's bypass list (measured 2026-12-23). REST's `current_user_can_bypass`, on each
  ruleset, had it right, and is a request for each.

  *The menu is made again when the pull request changed under it* (`PrMenu::sync`):
  `Mark ready` stayed on offer for one just marked ready.

- **An open pull request is kept as it is on GitHub, and the corner says when that fails.**
  Nobody should press `r` there, so the footer does not name it; the key still works.
  `pull::Reader` has two clocks (`sync::Clock`), and their constants say why each is as it
  is. What has to stay true:

  *Running checks are asked for over REST, every second.* It takes an `ETag`, and a 304 is
  not counted against the limit. GraphQL takes none, so it is asked for the rest, slower,
  and at once when a check finishes: whether it can merge is only there.

  *Neither answer takes back a check the other has finished* (`overlaid`). They are read at
  different times. A merge that was blocked is `UNKNOWN` from that moment to the next full
  answer: with the last check green and the old word kept, it said a rule was not met.

  *A clock asks with `Fetcher::poll`, a person or a write with `refresh`.* A poll that says
  the same draws nothing, and one that fails leaves what is on the screen. A `refresh` while
  a poll is out goes round once more: that answer can be from before the write.

  *Not `gh event listen`* (checked 2026-12-26, a preview): it says when a suite is done and
  not a check, nothing came for the last suite of the run measured, and it is one
  subscription for each pull request.

  *The corner is words* (`sync::corner`): `offline`, `limited` or `failing`, in red, and
  nothing while asking works. An old page that looks like a new one is what it is there for.
  `page age` in the user's Settings tab (`prefs::ages`) puts the age beside it on every
  screen that has a `status` (`3s`, `40s` in yellow when late). It is off until turned on,
  Riley's pick (2026-12-29): what matters is that the page is up to date, not that it counts.
  So a new screen still hands its `status` over.

- **The pull request list keeps itself up to date too**, with `gh pr list` and one
  `sync::Clock`. What has to stay true, since nobody pressed a key:

  *The cursor goes with its pull request* (`Prs::follow`), and an open dropdown keeps the
  options it has (`Sidebar::learn`): a pull request or an author that came in above it put
  `enter` on another one.

  *One query, not a light one beside it.* It costs 2 points for one pull request or fifty,
  and a query for the check states alone took as long (measured 2026-12-26).

  *A screen around another hands `status` on*, or it never says that asking fails:
  `RepoHost`, `Told`, `PrMenu`, `EnvMenu`.

- **What a command did shows when `gh` says it worked, not when GitHub is read again.**
  A merged pull request was still open for a moment after the merge, which looks like a key
  that did nothing. `news` reads off the command what it makes true, `menu::Writes` keeps it,
  and `pull::Reader` and `Prs` lay it over what they read. What has to stay true:

  *Never before `gh` answers.* Until then the row says `merging…` and takes no key, and a
  failure leaves everything as it was.

  *For ten seconds at most* (`news::HOLD`). An answer from before the command does not take
  it back, but one that still differs after that is right: `gh pr merge` succeeds for a
  merge that only went into a queue.

- **The merge screen sends no merge GitHub has said it will refuse.** `enter` armed
  `gh pr merge` on a draft and on a conflict, and the `y` bought a refusal. `Standing::plain`
  is what GitHub would do, beside the words for why, so the row and the pane cannot
  disagree. What has to stay true:

  *`UNKNOWN` arms nothing and refuses nothing.* The row says GitHub is working it out. It
  takes no row or tick away for good either: the cursor and a ticked bypass are there again
  when the answer is.

  *A state this does not know is sent.* GitHub's answer to the merge says more than a guess.

  *The cursor starts on the row that brings the merge closer* (`Merge::start`), and goes with
  each new answer until somebody moves it. From then on it stays on that row by name, wherever
  the row goes (`Merge::place`), and `start` is asked again only once GitHub has taken the
  row away. On `BLOCKED` that is never `Update branch`: the branch would be blocked after it.

  *A `y` is for the command that was shown.* A new answer withdraws the question unless the
  same row would ask the very same command, commit and all. That is why this `focus` does
  nothing for the row the cursor is on, where `Menu`'s clears: the app says a moved row's new
  number back through it.

  *A refusal is all of what gh said, wrapped.* gh's first line is why, and the next two name
  the flags that would work. `Req::Do` keeps every line; a place with room for one takes
  `gh::headline`.

  *`Checkout to resolve` names no files*, because no GitHub API does (checked 2026-12-23 in
  the two descriptions `shots/schema` pins). GraphQL has `mergeable: CONFLICTING` and
  `mergeStateStatus: DIRTY`; a changed file, there and in REST, says how it changed against
  the base and not whether it conflicts; and `POST /repos/{owner}/{repo}/merges` answers 409
  with a message, and would merge if it could. git names them, in the clone.

- **Every environment change sends the WHOLE environment.** `PUT
  /repos/{owner}/{repo}/environments/{name}` is "create or update", and the
  documentation does not say what happens to a parameter you leave out
  (checked, not assumed). The bash version sent `{wait_timer: n}` alone, so IF
  omission clears, setting a wait timer silently dropped the required reviewers
  — and nobody would find out until a deploy that should have waited for an
  approval did not.

  Sending everything makes the question moot: whatever the semantics, the
  environment afterwards is what the pane showed plus the one change. It costs
  nothing, because `gh api`'s field syntax carries all of it with no shell and
  no temp file: `-F 'reviewers[][type]=User' -F 'reviewers[][id]=123'` builds
  an array of objects, one per pair, in order; `-F 'reviewers[]'` sends an
  empty array; `-F key[sub]=value` nests; `-F x=null` sends a real null. All
  four were verified against `gh api --verbose` against a path that could not
  create anything, before any of the screen was written.

- **Required reviewers get a PICKER because the API takes an id.** No amount of
  typing produces a numeric user id, and the collaborators endpoint hands back
  logins with theirs — so a list to tick is both nicer than a field and the
  only shape that can work. It also matches the semantics: the field is a SET
  the PUT replaces wholesale, so it opens pre-ticked with whoever is required
  now, and whoever is required is a candidate whether or not they are a
  collaborator. A team never will be, and an outside reviewer would otherwise
  vanish from the list that replaces them.

  When the collaborators call fails — it needs push, which you do not have on
  someone else's repo — the error is said out loud EVEN THOUGH there are rows,
  because the rows are then only the already-required ones. A short list that
  looks like the whole list is the one way this screen could mislead.

- **A secret's value goes from the masked box to gh's stdin, and nowhere
  else.** It is a `gh::Secret`, which prints as `<redacted>`, and is in no argv, cache
  key or pane. The `y` before it is sent says how many characters it is, so a
  paste cut short is noticed while there is still time. It is pasted as it is, less the
  line break a copied line ends in: a key with its line breaks turned into spaces
  was saved, and bullets did not show it. The NAME is asked for, because gh
  takes that as an argument.

  It is passed **as typed**, not upper-cased the way the bash version did:
  GitHub treats secret names case-insensitively, so that was a convention
  rather than a requirement, and silently rewriting what someone typed is not a
  thing to do on their behalf. What IS checked here is the part GitHub will
  refuse — the character set and the reserved `GITHUB_` prefix — because
  learning that from a round trip means typing a name, typing a value, and
  only then being told.

- **The scope of a new secret comes from the GROUP the cursor is in.** The
  Secrets screen is the repository's secrets and each environment's as groups,
  so `+ new secret in staging` lives inside the staging group and there is no
  dialog asking where it should live — where the fzf version opened a "Where
  does it live?" menu first. Navigate, do not ask. The groups also mean `/`
  narrows across every scope at once, which answers the question you actually
  arrive with: is `DEPLOY_TOKEN` set anywhere.

- **A command must not depend on the process's working directory.** `github`
  is launched from anywhere — that is what `index` is for — so every `gh` a
  menu offers names the repo (as `--repo`, or inside a `gh api` path) and every
  `git` carries `-C`. One item got this wrong: `New pull request` ran `gh pr
  create --head <branch>` with no `--repo`, which worked when launched from
  inside the clone and failed with `not a git repository` everywhere else.
  `branches::tests::no_menu_item_depends_on_the_working_directory` asserts the
  rule over every item of every branch's menu rather than over the one that
  broke.

- **`rules.rs` is read-only, and that is why it exists while `rulesets` is
  dropped.** The two look like the same feature and are not. The dropped row
  is a ruleset browser and EDITOR whose writes nobody has exercised; this is
  two GETs — `rules/branches/{branch}`, then `rulesets/{id}` per ruleset — so
  there is no write to get wrong and no shape for an unvalidated feature to
  set. The first version of this file argued for dropping both, and the
  distinction is what reversed it.

  **The bypass is the point, not the rule list.** `protected: true` on a
  branch, which the table already shows, answers a weaker question than it
  looks like it does: a ruleset with a bypass actor turns every rule under it
  into guidance somebody can push straight past. So the bypass is in the
  group's DETAIL, readable without selecting, and the actors are in the pane.
  An unreadable ruleset says **bypass unknown**, never "no bypass" — same
  rule as the reviewer picker naming its failed collaborators call, and for
  the same reason: the rules above still apply, so a missing line must not
  read as an absence.

  **An empty answer is said out loud.** No ruleset targeting a branch is the
  normal state for a feature branch, so the screen says "no rules apply" and
  why. A blank screen would read as a finding.

  **The parameters render generically**, with a hand-written summary for only
  the two worth reading at a glance. Not future-proofing for its own sake:
  `copilot_code_review` postdates the bash version and arrived rendering
  correctly with no code. The summary lists what is ON; the pane shows the OFF
  settings too and expands the required-checks array by name.

  **A slash in a branch name needs no encoding, measured.**
  `rules/branches/main/x` answers `[]` rather than 404 on a repo whose `main`
  has four rules, so the route takes the branch as the rest of the path. `#` is
  still escaped — it is legal in a branch name and would start a fragment.

- **The Branches table is local git first.** One `for-each-ref` gives every
  remote branch's age, author, subject AND ahead/behind against the default —
  offline, instantly, in one spawn. The API is asked only for what git cannot
  know: `protected`, open PRs, and checks. So the table draws before any
  request is made. `%(ahead-behind:)` needs git >= 2.41 and an unsupported atom
  fails the WHOLE command, so the fallback re-runs without it rather than
  trying to salvage a partial answer.

  **A narrow window loses columns, never names.** `SPARE` is the order: author, behind and
  ahead, age, checks. It names badges by position, so a badge added to
  `decorate_branch_row` moves it.

  **Checks are one call of their own.** A run carries its `head_branch`, so the
  newest run per branch is that branch's status — but only a run from THIS
  repository, which is why Branches asks for the list itself (100, with
  `head_repository`) rather than reading the 40 Actions asked for: a fork's
  `main` would otherwise decorate this repo's.

  **The marker cell has THREE states, in one cell.** `●` you are on it, `○`
  you have it, blank it is only on the remote — which is the question in front
  of "should I check it out", and the one a list of REMOTE branches could not
  answer. It costs one more `for-each-ref` over `refs/heads` and no new
  column; blank is the common case on a long list, which is the right way
  round. `U+25CB` is BMP and single-width, so the fixed-width assertion still
  holds. The menu's Checkout says which act it is about to perform, since
  creating a branch and moving to one are different things.

  **Once GitHub's list is whole, it says which branches exist.** A
  remote-tracking ref it does not name is dropped from the table, which is what
  removes the old name after a rename, and it takes every other ref git has yet
  to prune with it. That is the intended cost: the table is of branches you can
  act on, and a menu on a branch GitHub no longer has only produces errors.
  Until the list answers, or when it was cut at a page (`gh::PAGE`), git's refs
  stand for the rest, so the table still draws before the first response.

  **"Your branches" matches on EMAIL.** Measured here: the same person authored
  commits as both `Riley Oest` and `roest1` — a local `user.name` and GitHub's
  web UI disagreeing — while the email was identical on every one. Matching the
  name filed your own branches under someone else.

- **There is ONE root, and it is the user level — including inside a repo.**
  This is the whole answer to "I want my settings even when I opened this in a
  repo", and it is a rejection of the obvious design. Opening at the repo level
  when you are in a repo and the user level when you are not gives you TWO
  roots, and two roots cannot connect: with the repo as the root there is
  nothing above it to walk up to.

  So standing in a repo seeds the STACK, not the root. `github` in a repo opens
  that repository over the user level, whose Repos tab has it selected; `-` walks
  up from a workflow run to the repository to the list, and only `ctrl-c` quits.
  A clone that is not on github.com has no screen, so there the list opens. Do not
  add a "jump to settings" key — the stack already expresses it, and a jump
  would be a second spelling of one thing.

- **Scopes are read off the response, never tabulated.** Every GitHub reply
  carries `X-Oauth-Scopes` (what the token has) and `X-Accepted-Oauth-Scopes`
  (what the endpoint would accept, any one of them) — on FAILED replies too.
  So a denial names its own fix and there is no endpoint-to-scope table to
  drift. `gh api -i` on every call is what makes that free; the token's own
  scopes are learned from whatever request happened to run, so there is no
  startup probe and must not become one.

  **A 404 has to be translated.** `GET /user/keys` without the scope answers
  **404, not 403** — rendered literally that is "you have no SSH keys" on an
  account with two. `Got::Denied` is kept apart from `Got::Failed` for exactly
  this: one is "your token cannot see this, here is the line that changes
  that", the other is "something went wrong".

  **It suggests the NARROWEST accepted scope.** Offered
  `admin:public_key, read:public_key, write:public_key`, it says
  `read:public_key`. `gh`'s own message suggests `admin:` because it cannot
  know what the caller intends; this screen only reads. Writing keys asks for
  `write:` when it exists.

  Enter on the denied row RUNS the fix via `Flow::Detach` — `gh auth refresh`
  is interactive and needs the real tty, and it is self-confirming because gh
  says what it is about to do and waits. The screen then re-asks on the next
  tick, via a flag rather than before the detach: the detach is what changes
  the token, so a request fired beforehand races it and comes back denied,
  which looks exactly like the authorisation having failed.

- **Who "me" is comes from `gh config get user`, and may be nobody.**
  `user::login` reads the stored login locally, in milliseconds, where it used
  to be an API call before the first frame. With `GH_TOKEN` or `GITHUB_TOKEN`
  set it answers `None`: `gh` prefers the environment's token, so the stored
  login is not necessarily who the calls run as. Every caller takes the
  `Option`; the pull request filters then pin no "me" row, since a blank one
  would be an option that filters to nothing.

- **Tokens and 2FA are said out loud, not shown as empty lists.** Neither has
  an API at any scope. A blank list reads as "none" and would be wrong, so the
  Settings tab names them as unreachable instead. Absent information and absent
  data are different claims.

- **There is no Enterprise level, and that was measured rather than assumed.**
  Every org on this account is free or team plan and the token has no
  `read:enterprise`, so GraphQL refuses `viewer.enterprises` outright. A screen
  for something that cannot exist is maintenance for nothing. If one ever
  appears it is a level above `orgs` and the seeded stack already takes it.

- **`github` is installed, and the swap is done** (2026-10-24).
  `bash/bash_github_tui` and the `github()` function in it are deleted,
  `deps.conf`'s `[tui]` declares `tool manual github`, and `tui/deps.sh` has it
  in `crates=()`. For most of the port it deliberately did NOT install: a bash
  function beats PATH, so a binary installed alongside `github()` could not
  have won anyway, and wiring up a half-ported dispatcher would have thrown
  away the one thing that made this a deletion rather than a rewrite -- the CI
  rule that only `bash_github_tui` could invoke fzf.

  Three things the swap needed that the parity table did not cover, all found
  by grepping for every mention of the file rather than by the gate:
  `bashrc` sourced `~/.bash_github_tui`; `deps.conf` linked it; and
  `_gh_tab_var` wrote the `gh_tui` user var that wezterm reads to mark the tab
  (see `TabMark` below). A table derived from a dispatcher covers exactly what
  it derives from.

  **The precondition for the swap is a table, not a judgement.**
  [`docs/decisions/github-parity.md`](docs/decisions/github-parity.md) has a
  row per `_ghw_main` verb, DERIVED from the dispatcher so a verb cannot be
  silently absent, and CI blocks `github` entering `tui/deps.sh`'s `crates=()`
  while any row is `todo` or `partial`. Both directions are asserted. The
  statuses are a measurement except `dropped`, which is a decision and needs an
  argument in the row.

  **The `No bash function shadows a tui binary` CI row was RED for the
  duration of the port, deliberately, and it is green now.** It derives the
  binary names from `tui/Cargo.toml`'s `members`, so adding `tui/github/` to
  the workspace — which building and testing it required — started it covering
  `github` while `github()` still existed. Its own comment predicted this:
  *"fails until the bash function is gone, which is exactly the handover it
  should force."* It was never narrowed to the installed set to buy a green
  tick, and it should not be: the next binary added here gets the same
  deadline.

- **`TabMark` is the one piece of this that talks to wezterm.** `github` sets
  the `gh_tui` user var (OSC 1337) on startup and clears it on the way out, and
  `wezterm/wezterm.lua`'s `format-tab-title` reads it to put GitHub's Octicons
  mark on the tab. It is a `Drop` guard rather than two calls for the reason
  the bash version hung the clear on a `RETURN` trap: the variable is state
  inside somebody else's process, and one left set leaves the pane wearing the
  mark for the life of the shell. `Drop` runs on the way out of `main` and on
  an unwinding panic alike — `tui-core`'s panic hook restores the terminal and
  then calls the previous hook, so unwinding continues and the guard fires.

  It writes to `/dev/tty`, not stdout: the escape is addressed to the terminal
  and must not land in a pipe. The var name and the base64 values are the wire
  format `wezterm/wezterm.lua` reads, so a change here goes dark rather than
  failing — `lib.rs`'s test pins the exact bytes.

- **`index` groups by PATH and identifies by REMOTE, because on the real tree
  neither can do both.** Measured before the reader was written:
  `~/github/orgs/acme` holds the org `acme-co`; depth is not fixed
  (`orgs/acme/clients/initech/portal`); `private/repos/jarvis-project` holds
  other people's clones; one repo has no remote. Grouping by owner would file
  someone else's clone under its own heading and have nowhere to put the
  remoteless one. So the lane comes from where you filed it and the slug comes
  from `origin`.

  Both are read as FILES — `.git/config` and `.git/HEAD` parsed directly, not
  `git config` and `git branch`. Twenty-seven process spawns is the difference
  between a screen that opens instantly and one you watch open, and instant is
  this screen's entire claim. `current()` walks up for `.git` rather than
  asking `gh repo view`, for the same reason plus working offline.

- **A row says the unusual thing and stays quiet otherwise.** The first version
  put `owner/name` on every row, which on the real tree is thirteen rows of
  `roest1/<the-directory-name>` under a heading that already said `roest1` —
  and the column truncates, so the noise pushed the genuinely different ones
  (`bilawalsidhu/gods-eye-view`, `local only`) off the end. Now the slug shows
  only when the directory was renamed or the owner is not the lane's, and the
  branch badge only when it is not `main`/`master`. Same rule as `dots`' `off`
  badge.

- **Actions, a live run and Branches keep themselves up to date, one screen at a time.**
  Only the top screen's active tab ticks (tui-core), so nothing is asked for a screen that is
  not on show. Each constant says why it is what it is. What has to stay true:

  *Every one of these requests is sent with its `ETag`* (`Req::is_polled`). Nearly all answers
  are then a 304, which is free: with CI running, 33 asks in 45s cost nothing, where 9 had
  cost 9 requests and 1.9 MB (rust-lang/rust, 2026-12-26). Not a finished run's jobs, which
  go to disk from an answer that has a body.

  *Only the run under the cursor has its jobs asked for*, and only while it is going. Visiting
  five runs during a build must not leave five timers behind. That all of its jobs are done
  does not end it: a `needs:` chain makes the later ones only then, so the list is asked.

  *The cursor goes with its run and its branch* (`Actions::sync`, `Branches::catch_up`). A run
  that begins comes in at the top, and `x` was then about another one.

  *A running time is drawn by the second* (`sync::ticked`). A 304 draws nothing, and the time
  stood still.

- **A screen that does not keep itself up to date can say how old it is** (`sync::age`), and
  wakes only when that reads differently (`sync::aging`). Both do nothing while
  `prefs::ages` is off, so these screens name `r refresh` in the footer. They are settings,
  rules, orgs, the account, keys, About, a diff. Environments and secrets ask once a minute. What cannot change has no age: a
  finished run, a finished job's log. Nor has what is read from disk, the repository list.

- **A toggle that cannot come back is not a toggle.** The Actions screen is
  reachable two ways — the repo's 🚀 tab, and the pull request menu's "Workflow
  runs for this commit", which is bash's `ctrl-a` as a row — and `b` offers a
  DIFFERENT pair in each. Opened on a repo it is every branch or the one checked
  out here. Opened on a commit it is that commit or the branch carrying it,
  because widening a commit scope to every branch is a door that does not come
  back: nothing on screen afterwards names the commit again, so the only route
  to it is `-` out and open the menu a second time.

  So `Actions` remembers the commit it was OPENED for, separately from the
  scope `b` has got to since. `scope` is where you are; `commit` is what the
  screen is about, and the second is what makes the first reversible.

  `for_commit` takes a slug and a sha rather than an `index::Repo`, which is
  the whole reason a second constructor had to exist: a pull request's head
  commit need not be anywhere on this disk — a fork, or a branch this clone has
  never fetched — so there is no `git rev-parse` to do and nothing local to
  read. It is handed the pull request screen's own fetcher, which is the same
  repo, so a completed run's jobs and logs come from what the Actions tab
  already has.

  **The HEAD marker switches off inside a commit scope**, because there every
  run IS that commit and a dot on every row says nothing. Widen to the branch
  and it comes back, now answering the question you actually have: which of
  this branch's runs belong to the commit I came from.

  **Inside a commit the row is the WORKFLOW and its run number, not the run
  title.** Every run of one commit carries the same `display_title` — the pull
  request's — so a list of titles is a column of identical rows; the first
  real repo this was pointed at drew five. The workflow is what identifies a
  row there, with the number because a workflow can run several times on one
  commit (three `pull_request_target` runs of the same workflow, measured), and
  it goes in the LABEL rather than the detail because the detail is the first
  thing a 52-column list truncates away. Spelt as the pane's header spells it.

- **A scope toggle has to RE-READ what the fetcher already has.** `Actions::tick`
  syncs when the fetcher's epoch moves, which is the right rule for an arrival
  and the wrong one for a toggle: switching back to a scope answered a moment
  ago makes nothing arrive, so the screen sat on an empty list saying "no
  workflow runs here yet" about a scope with six runs in it. `toggle_scope`
  calls `sync()` itself now.

  `Fetcher::seed` exists for this, `#[cfg(test)]` only: `request` reaches the
  network and `get` is the only way back out, so how a screen behaves on an
  answer it ALREADY HAS was otherwise untestable. It deliberately does not bump
  the epoch — that is the condition being tested, not a quirk of the seam.

- **Only what cannot change is cached across sessions.** A completed run's jobs
  and a completed job's log are immutable, so they live in
  `~/.cache/dotfiles-github/<owner>/<name>` and last week's failure opens
  instantly in a shell that has never seen it. A run LIST is a question about
  now and a live run's jobs are the thing being watched change, so neither
  touches the disk.

  **The cache key carries the ATTEMPT**, not just the run id. A rerun is the
  same id with entirely new jobs, so a key on id alone serves the previous
  attempt forever — which is why the bash implementation had to delete cache
  files on rerun. Putting the attempt in the key retired the deletion.

  **Whether an answer may be cached is the caller's claim, from the list it is
  already showing** (`Req::Jobs { persist }`), which saves the second `gh api`
  call the bash version made to ask a run its own status. That staleness is
  safe in only one direction and it is the one that matters: a 15-second-old
  list can say "running" about a run that just finished, and we merely decline
  to cache. It can never say "completed" about a run still going, because
  completed is terminal.

- **The step-log slicing is ported line for line, and its tests came first.**
  GitHub serves no per-step logs — the archive is one file per job, which is
  why `gh run view --log` prints `UNKNOWN STEP` — so a step's output is
  reconstructed: a timestamp window, then the step's own `##[group]Run` line as
  an anchor, then a cut at the last `##[error]`. The anchor PREFERS a group
  whose text is the step's name, which is what makes unnamed `uses:` steps work
  and what stops a window that opened a second early from returning the
  previous step's output.

  Tests before implementation here alone, and the reason is the failure mode
  rather than the difficulty: a slice off by one boundary returns plausible log
  output for the wrong step, and nothing about the result looks wrong. It
  compares timestamps as STRINGS, as the awk original does — fixed-width ISO
  8601 sorts lexicographically, so parsing them into instants would be slower
  and no more correct.

- **A `Row::badge` is a glyph AND a word** — `✅ ok`, `❌ fail`. It used to be the
  word alone, because an emoji is two cells and a column of them drifted; that
  was arithmetic, and `tui_core::width` does it now. The glyph is what you find
  without reading, the word is what survives a terminal that draws it oddly.

- **One `Verdict`, derived in one place.** `status` and `conclusion` together
  have more states than anyone needs to reason about, and reasoning about them
  per call site is what let the bash renderers drift on which field decided a
  job's colour. Both unknown-state directions fail safe deliberately: a
  conclusion GitHub adds later reads as `Other` rather than as a failure, and a
  STATUS it adds later reads as running rather than as finished — because a run
  wrongly called finished stops being polled, which is the error that does not
  correct itself.

- **`github`'s confirm is screen-local and safe by construction, not by
  bookkeeping.** `e` and `x` cost runner minutes or kill a build, so they ask;
  the only key that acts is `y`, and any other key the screen sees — plus any
  cursor movement, via `focus` — withdraws. That is deliberately weaker than a
  real dialog.
