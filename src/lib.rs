//! `github` — GitHub for the machine you are on.
//!
//! The Rust port of `bash/bash_github_tui`, built root-first and then by the
//! screen that stresses the most machinery. What exists today:
//!
//!   * the USER level — your account, repos, orgs and settings. Always the bottom
//!     of the stack, so standing in a repo opens it over this rather than
//!     making a second root that could not connect to the first;
//!   * the ROOT screen — every clone under `~/github`, grouped by where you
//!     filed it, read from disk with no API call in front of the first frame;
//!   * one repo as five tabs — ABOUT (the README, beside the description,
//!     topics, license, counts, languages and contributors, with the
//!     description and topics editable), BRANCHES (a full-width table, local git
//!     first), PULL REQUESTS (filters in a sidebar), ACTIONS (workflow runs
//!     with the failing step's log already in the pane, refreshing itself
//!     while a run is live), and SETTINGS (pinned far-right, holding SECRETS
//!     and ENVIRONMENTS);
//!   * the JOBS & STEPS screen — one run as a tree, with any log at full width.
//!
//! The bash implementation is gone: the swap happened on 2026-10-24, and this
//! is the only `github` there is. `docs/decisions/github-parity.md` was the
//! gate for that and is now the record of it -- a row per verb the bash
//! version had, and for the four that were dropped, the argument for dropping
//! them.
//!
//! See `docs/decisions/github-tui.md` for the port's shape and what is
//! deliberately not being carried over.

pub mod about;
pub mod branches;
pub mod charts;
pub mod delta;
pub mod doc;
pub(crate) mod drafts;
pub mod envs;
pub(crate) mod filters;
pub mod gh;
pub mod index;
mod keys;
pub mod logs;
pub mod lost;
pub mod markdown;
pub mod menu;
pub mod merge;
pub mod model;
pub mod news;
pub mod nvim;
pub mod orgs;
pub mod paint;
pub mod pr_form;
pub mod prefs;
pub mod prs;
pub mod pull;
pub mod readme;
pub mod render;
pub mod root;
pub mod rules;
pub mod runs;
pub mod scopes;
pub mod secrets;
pub mod settings;
pub mod start;
pub mod steps;
pub mod sync;
pub mod time;
pub mod user;
pub mod viewer;

#[cfg(all(test, target_os = "linux"))]
mod crawl;

/// Hand a URL to the desktop's browser, and say what happened.
///
/// `xdg-open` on Linux, `open` on macOS -- the same pair `_open_url` in
/// `bash_github` picked between. Not waited for on this thread: that would
/// block the loop for as long as the browser takes to start, which on a cold
/// Firefox is seconds.
///
/// One copy, because there were four and the fifth would have been in a screen
/// that had no other reason to know what an operating system is. The return
/// value is a status line rather than a `Result` because every caller does the
/// same thing with it -- shows it. "opened" means the opener was started, which
/// is all that can be known without waiting for it.
pub fn browse(url: &str) -> String {
    // A test that presses `o` on every row must not open a browser for each.
    #[cfg(test)]
    {
        OPENED.with_borrow_mut(|o| o.push(url.to_string()));
        format!("opened {url}")
    }
    #[cfg(not(test))]
    browse_for_real(url)
}

#[cfg(test)]
thread_local! {
    /// What `browse` was asked to open on this thread, under test.
    pub(crate) static OPENED: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg_attr(test, allow(dead_code))]
fn browse_for_real(url: &str) -> String {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    match spawn_apart(std::process::Command::new(opener).arg(url)) {
        Ok(_) => format!("opened {url}"),
        Err(e) => format!("could not run {opener}: {e}"),
    }
}

/// Start a command that shares nothing with this terminal, and reap it.
///
/// All three streams go to `/dev/null`. Inherited, whatever the opener or the
/// browser it starts decides to print -- a GTK warning, a sandbox notice --
/// lands in the middle of the alternate screen, over rows the loop has no
/// reason to redraw, and stays there.
///
/// And it is waited for, on a thread of its own, because a child nobody waits
/// for stays in the process table as a zombie until this process exits: one
/// per `o`, for the length of the session. The thread lives exactly as long
/// as the child. The handle is returned so a test can wait for that; `browse`
/// drops it.
fn spawn_apart(cmd: &mut std::process::Command) -> std::io::Result<std::thread::JoinHandle<()>> {
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(std::thread::spawn(move || {
        let _ = child.wait();
    }))
}

/// The tab mark: `gh_tui`, an OSC 1337 user var that wezterm reads.
///
/// `wezterm/wezterm.lua`'s `format-tab-title` puts GitHub's Octicons mark on
/// the tab while a github session is running, and it learns that a session is
/// running from this variable and nothing else. The bash implementation set it
/// in `_gh_tab_var`, which is NOT one of `_ghw_main`'s verbs -- so the parity
/// table, derived from that dispatcher, could not see it. It was found by
/// grepping for every mention of the file about to be deleted.
///
/// Two things make this worth a type rather than two calls. The variable is
/// process-scoped state inside somebody else's program: a mark left set
/// leaves the pane wearing the GitHub glyph for the life of the shell, which
/// is why the bash version hung the clear on a `RETURN` trap rather than
/// putting it at the bottom of the function. `Drop` is that trap -- it runs on
/// the way out of `main` and on an unwinding panic alike.
///
/// It writes to `/dev/tty` rather than stdout, for the same reason
/// `_gh_tab_var` did: the escape is addressed to the terminal, so it must not
/// land in a pipe when the output is redirected.
pub struct TabMark;

/// base64 of `1` and `0`. The var is a string and the Lua compares it to
/// `"1"`, so the value is encoded exactly as `_gh_tab_var` encoded it.
const MARK_ON: &str = "MQ==";
const MARK_OFF: &str = "MA==";

impl TabMark {
    pub fn set() -> Self {
        write_tty(&var_escape(MARK_ON));
        TabMark
    }
}

impl Drop for TabMark {
    fn drop(&mut self) {
        write_tty(&var_escape(MARK_OFF));
    }
}

/// The wire format wezterm parses, split out so a test can pin it.
fn var_escape(value: &str) -> String {
    format!("\u{1b}]1337;SetUserVar=gh_tui={value}\u{7}")
}

/// Best-effort: no tty, or one that cannot be opened for writing, means no
/// mark. There is nothing to report and nobody to report it to.
fn write_tty(s: &str) {
    // Tests run in somebody's terminal.
    if cfg!(test) {
        return;
    }
    use std::io::Write;
    if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = tty.write_all(s.as_bytes());
        let _ = tty.flush();
    }
}

/// Hand `text` to the terminal's clipboard. The terminal's and not the machine's, so it
/// works over ssh.
pub(crate) fn to_clipboard(text: &str) {
    write_tty(&clipboard(text));
}

/// The sequence that does it (OSC 52). Without control characters: the text is a stranger's,
/// and they would be typed into whatever it is pasted in.
fn clipboard(text: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let kept = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
    let text: String = text.chars().filter(kept).collect();
    format!("\x1b]52;c;{}\x07", STANDARD.encode(text))
}

pub use root::Root;
pub use runs::Actions;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_copied_can_type_nothing() {
        // "a\n\tb"
        assert_eq!(clipboard("a\n\x1b\r\tb\x03"), "\x1b]52;c;YQoJYg==\x07");
    }

    /// The wire format, pinned. `wezterm/wezterm.lua` reads it, so a change
    /// here goes dark rather than failing: the config still loads, the tab
    /// still draws, and there is simply no icon with nothing to say why. The
    /// var is still named after the command's old name for that same reason.
    #[test]
    fn the_tab_mark_is_the_escape_wezterm_reads() {
        assert_eq!(
            var_escape(MARK_ON),
            "\u{1b}]1337;SetUserVar=gh_tui=MQ==\u{7}"
        );
        assert_eq!(
            var_escape(MARK_OFF),
            "\u{1b}]1337;SetUserVar=gh_tui=MA==\u{7}"
        );
    }

    /// What the opener inherits, asked of the child itself: each of its three
    /// streams has to be `/dev/null`, or its output is drawn over the screen.
    /// Joining the returned thread is also the proof the child was waited
    /// for -- the file is only complete once it has exited.
    ///
    /// Linux only, because `/proc` is how a process is asked what its
    /// descriptors are. `$$` rather than `self`, since it is the shell's
    /// streams that matter and not `readlink`'s.
    ///
    /// The answers are collected first and written afterwards. Appending each
    /// one with `>> file` passed under bash and failed under dash, which is
    /// `sh` on the CI runner: there the shell itself reported the file as its
    /// stdout while the redirected command ran.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_spawned_opener_shares_no_stream_with_the_terminal() {
        let seen = std::env::temp_dir().join(format!("github-opener-{}", std::process::id()));
        let _ = std::fs::remove_file(&seen);
        let reaper = spawn_apart(
            std::process::Command::new("sh")
                .arg("-c")
                .arg(
                    r#"seen=$(for fd in 0 1 2; do readlink /proc/$$/fd/$fd; done)
                    printf '%s\n' "$seen" > "$0""#,
                )
                .arg(&seen),
        )
        .expect("sh runs");
        reaper.join().expect("the child was waited for");
        let streams = std::fs::read_to_string(&seen).expect("the child wrote what it saw");
        let _ = std::fs::remove_file(&seen);
        assert_eq!(streams, "/dev/null\n/dev/null\n/dev/null\n");
    }

    /// Each screen, and the shot in `shots/golden` that shows it.
    ///
    /// `shots/check` compares those files with what the screens draw now, so
    /// a screen named here cannot change what it says or what it asks `gh`
    /// for without the diff being committed. A screen NOT named here would be
    /// one nothing drives, which is what the test below refuses.
    pub(crate) const SHOWN: &[(&str, &str)] = &[
        ("Root", "01-repos"),
        ("Branches", "02-branches"),
        ("About", "03-about"),
        ("Prs", "04-pull-requests"),
        ("Actions", "05-actions-failed"),
        ("Secrets", "06-secrets"),
        ("Envs", "07-environments"),
        ("Menu", "08-branch-menu"),
        ("OrgList", "11-orgs"),
        ("OrgPane", "12-org-repos"),
        ("Account", "15-account"),
        ("UserSettings", "16-token-scopes"),
        ("Keys", "17-keys"),
        ("Rules", "18-rules"),
        ("Workflows", "59-workflows"),
        ("Start", "60-start-workflow"),
        ("Steps", "21-steps"),
        ("EnvMenu", "22-environment-menu"),
        ("Reviewers", "23-reviewers"),
        ("RepoSettings", "25-repo-settings"),
        ("OrgSettings", "26-org-settings"),
        ("Merge", "27-merge-pr"),
        ("PrForm", "28-pr-form"),
        ("PrMenu", "19-pull-request-menu"),
        ("Viewer", "29-diff-viewer"),
        ("Doc", "56-readme-outline"),
    ];

    /// Read off the source, so a screen cannot be added and left out: every
    /// `impl Screen for X` under `src/` has to be in `SHOWN`, with its shot on
    /// disk. The list was hand-kept once, in a parity table, and what the
    /// table could not see is what got lost.
    #[test]
    fn every_screen_is_in_a_scene() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut screens = Vec::new();
        for file in std::fs::read_dir(root.join("src")).expect("src is there") {
            let text = std::fs::read_to_string(file.expect("a file").path()).unwrap_or_default();
            for line in text.lines() {
                if let Some(name) = line.trim().strip_prefix("impl Screen for ") {
                    let name = name.trim_end_matches(" {").to_string();
                    // Wrapper hosts delegate `name()` to their active tab.
                    if name != "RepoHost" && name != "Told" {
                        screens.push(name);
                    }
                }
            }
        }
        assert!(screens.len() >= SHOWN.len(), "the scan found {screens:?}");
        for screen in &screens {
            let shot = SHOWN
                .iter()
                .find(|(name, _)| name == screen)
                .map(|(_, s)| s);
            let Some(shot) = shot else {
                panic!("{screen} is in no scene: add one under shots/, run shots/check --update, and name the shot in SHOWN");
            };
            let golden = root.join("shots/golden").join(format!("{shot}.txt"));
            assert!(golden.exists(), "{screen}: {} is missing", golden.display());
        }
        for (name, _) in SHOWN {
            assert!(
                screens.iter().any(|s| s == name),
                "{name} is no longer a screen"
            );
        }
    }

    /// A missing opener is reported, not swallowed: the caller shows it.
    #[test]
    fn a_command_that_cannot_start_is_an_error() {
        assert!(spawn_apart(&mut std::process::Command::new("github-tui-no-such-opener")).is_err());
    }
}
