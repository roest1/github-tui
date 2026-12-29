//! The `github` binary — a thin entry point.

use github::{index, Root};
use tui_core::app;

fn main() -> std::io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("-h") | Some("--help") => {
            // Rust ignores SIGPIPE and turns the write error into a panic, so
            // `github --help | head` would print a backtrace where every other
            // command on the machine dies quietly.
            //
            // Here and not for the screens. They write to a Neovim and to `gh`,
            // and one that was already gone took this program with it: no
            // message, and the terminal left as it was.
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            }
            println!("github         your repos, and everything about one");
            println!();
            println!("No flags. Run it anywhere for all your clones under ~/github,");
            println!("grouped by where you filed them; run it inside a repo and the");
            println!("list opens with that one selected, so enter is where you are");
            println!("standing and q walks back up to the list and your account.");
            println!();
            println!("The repo list reads the disk, not the API: it opens instantly");
            println!("and works offline. Set GITHUB_DIR if your clones live");
            println!("elsewhere.");
            println!();
            println!("Enter on a repo opens it as five tabs: about, branches, pull");
            println!("requests, workflow runs and settings (secrets and environments).");
            println!("It opens on about, with the keys on the tabs. The runs");
            println!("open with the failing step's log already in the pane; a run");
            println!("still going refreshes itself until it stops, and completed");
            println!("runs are cached, so last week's failure opens instantly in a");
            println!("shell that has never seen it.");
            println!();
            println!("hjkl everywhere, including between the tab strip, a sidebar");
            println!("and the list. There is no key that jumps to the tabs: k off");
            println!("the top row reaches them.");
            println!();
            println!("  j/k move · h/l close/open, or across · gg/G ends");
            println!("  ctrl-d/u page · enter open · / filter · - back · ctrl-c quit");
            println!();
            println!("  / takes words, and on repos, branches, pull requests and runs");
            println!("  GitHub's names: author:@me label:bug,docs -is:draft. tab fills");
            println!("  one in.");
            println!();
            println!("  o browser · r refresh, on every screen that fetches");
            println!("  on the runs list: b the other scope · e rerun · x cancel · L log");
        }
        _ => {
            github::prefs::load();
            let dir = index::root_dir();
            let root = Root::rooted(dir.clone());
            // Standing in a repo seeds the SELECTION, not the root. There is
            // one root -- the user level -- and being in a repo opens its
            // Repos tab on that repo, so `q` walks up from a workflow run to
            // the repo list to the account rather than quitting out of
            // context. Two roots could not connect, which is the whole reason
            // this is built this way.
            let here = std::env::current_dir()
                .ok()
                .and_then(|cwd| index::current(&cwd, &dir));
            let root = match &here {
                Some(repo) => root.focused_on(repo),
                None => root,
            };
            // The tab mark goes up before the first frame and comes down in
            // its `Drop`, which is the bash version's RETURN trap: a mark
            // left set leaves the pane wearing the GitHub glyph for the life
            // of the shell.
            let _mark = github::TabMark::set();
            let fetch = std::sync::Arc::new(github::gh::Fetcher::new(""));
            // Who is signed in, as far as this disk knows -- nothing here may
            // wait on the network, because nothing has been drawn yet. When
            // it cannot be read, "me" stays unset: the pull request filters
            // pin it as a person, so a placeholder word would be offered
            // there as somebody to filter by.
            let me = github::user::login();
            let root = match &me {
                Some(me) => root.as_me(me),
                None => root,
            };
            // Outside a repo: open on the user's profile tab (`👤 <login>`).
            // Inside a repo: seed the user level underneath on `📂 Repos` with
            // that repo focused, and land directly on the repo's About tab
            // so `-` walks cleanly back to Repos and the rest of the account.
            let initial_repo = here.as_ref().and_then(|repo| root.open_for(repo));
            let mut user = github::user::screen(fetch, root, me.as_deref());
            if here.is_some() {
                user = user.opening_on(1);
            }
            let mut stack: Vec<Box<dyn tui_core::Screen>> =
                vec![Box::new(github::lost::Told::new(user))];
            if let Some(repo_screen) = initial_repo {
                stack.push(repo_screen);
            }
            // Branches and Actions say enough to fill the footer's last line,
            // and cut there they did not name `- back`.
            let settings = app::Settings {
                footer_keys: app::FooterKeys::Wrap,
            };
            app::run_with(stack, settings)?
        }
    }
    Ok(())
}
