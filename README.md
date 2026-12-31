# github-tui

`github`: GitHub for the machine you are on, as a terminal UI. Run it anywhere for every clone under `~/github`, grouped by where you filed them. Run it inside a repo and it opens on that one.

![github-tui walkthrough: account, repo list, about, branches, pull requests and a failing workflow run](docs/media/demo.gif)

- **The repo list reads the disk, not the API**, so it opens instantly and works offline. Set `GITHUB_DIR` if your clones live elsewhere.
- **Enter on a repo opens its tabs:** about, branches, pull requests, workflow runs, and settings with its secrets and environments. A failing run opens with the failing step's log in the pane. Pull requests, branches and runs keep themselves up to date: the top right corner has a word when that fails. To see how old a page is there too, turn on `page age` in your Settings tab.
- **About has the README beside the facts**, drawn close to how github.com shows it: headings in their sizes, and pictures from the clone. That takes Neovim 0.12 or later and a terminal with sixel or kitty graphics, such as WezTerm. Your own Neovim is used if it has [scaled_markdown.nvim](https://github.com/ETieppo/scaled_markdown.nvim). If not, the plugin is downloaded once, to a folder of its own, and your settings are left alone. Without Neovim the README is plain text. `p` plays or pauses a video or GIF, `f` gives a picture the whole pane, and `zh` `zl` scroll wide code, formulas and diagrams sideways; the line over the README names the ones there is something in view for. A scaled_markdown.nvim from before 2026-12-24 wraps wide code instead. `l` puts the keys in the README and shades the row they are on: `j` `k` go a row down and up, `l` `h` along the links on it, and `enter` opens the marked one, which is another document of the repository, a heading, or the browser. `yy` copies the code block the row is in, whose box shows a copy icon. `-` comes back. The line over the README says where a link goes before you open it. `v` opens the README beside its headings, as a linked document opens. Without Neovim a link is not followed.
- **A pull request's diff opens in two columns**, old beside new with syntax colors, if you have [delta](https://github.com/dandavison/delta) and a wide enough window. Your own delta settings are used. `s` switches to one column, which is what you get without delta.
- **Account is your GitHub profile:** name, bio, links and achievements beside your profile README. What your token may do, and your SSH and GPG keys, are in the Settings tab.
- **`hjkl` everywhere**, `/` to filter any list, and `enter` on a row for its actions. The repositories, branches, pull requests and workflow runs take GitHub's own search words there: `author:@me label:bug,docs -is:draft`, with `tab` to fill them in. `<` puts the left column away and `>` brings it back; `enter` in the pane beside it gives that the whole window.

| About | Actions |
| --- | --- |
| ![About: repo facts, language bar and contributors beside the README drawn by Neovim](docs/media/about.png) | ![Actions: a failing workflow run with the failing step's log in the pane](docs/media/actions.png) |

| Pull requests | Account |
| --- | --- |
| ![Pull requests: sidebar filters and bulk actions](docs/media/pull-requests.png) | ![Account: profile, links and achievements beside the profile README](docs/media/account.png) |

Built on [roest1/tui-core](https://github.com/roest1/tui-core).

## Install

Needs a Rust toolchain, `git`, and the [GitHub CLI](https://cli.github.com/) signed in (`gh auth login`). Everything past the repo list goes through `gh api`.

```bash
cargo install --locked --git https://github.com/roest1/github-tui
```

It is also a plugin to [roest1/dotfiles](https://github.com/roest1/dotfiles). On each machine that has those, add this line to `~/.config/dotfiles/plugins`:

```
github-tui  https://github.com/roest1/github-tui.git
```

Then `make install` there, now and for every update. It builds the default branch as GitHub has it, whatever is checked out in the clone. To work on it, add the path of your clone at the end of the line.

## Develop

`cargo test` runs the tests, and `AGENTS.md` has what not to undo. To work on tui-core at the same time, build against your checkout of it:

```bash
cargo build --config "patch.'https://github.com/roest1/tui-core'.tui-core.path='$HOME/github/tui-core'"
```

That rewrites `Cargo.lock` to the unpinned path, so run `git checkout Cargo.lock` before committing. CI's `--locked` build fails on a lock left that way.

`shots/check` plays every screen against a stand-in `gh` and compares what each one says and asks for with `shots/golden`; CI runs it. It needs a checkout of tui-core beside this one, or its path as an argument. When a change to a screen is meant, `shots/check --update` rewrites the stored text for you to read and commit.

`cargo test` also presses every key on every row of every screen (`src/crawl.rs`), with GitHub answering, not answering, failing and refusing, and fails if a command that changes something runs without being asked about. It reaches nothing: the only program it starts is the same stand-in `gh`. Linux only, and about ten seconds. Every request it causes is kept in `shots/crawl.calls` (`CRAWL_UPDATE=1 cargo test crawl` after a change that is meant), and `shots/schema` checks those requests, and the stand-in's answers to them, against GitHub's published description of its REST API and its GraphQL schema.

`docs/decisions/github-tui.md` is the port's history (from a 2,500-line fzf script), and `docs/decisions/github-parity.md` is the table that proved nothing was lost.

## License

MIT. See [LICENSE](LICENSE).
